//! SQLite WAL persistence (`CoreStorage`), MsgPack + Zstd static gene dictionary
//! bulk import/export, 90-day `DailyStockHistoryRecord` store, and Zstd Time-Machine
//! `RadarFrame` archive (`<= ts_ms` sub-millisecond playback & retention pruning).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

use piranha_proto::{RadarFrame, ReplayDaySummary, StaticDictStatus, StaticStockDictEntry, StrategyConfig};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;

use crate::dictionary::normalize_stock_code;
use crate::gene_memory::{DailyStockHistoryRecord, MAX_GENE_MEMORY_DAYS};

/// Default Zstd compression level balancing sub-ms latency and ~6-8x compression ratio.
pub const DEFAULT_ZSTD_LEVEL: i32 = 3;

/// Maximum Zstd decompression window log (`2^21 = 2 MiB`) enforced on all decoders.
const ZSTD_WINDOW_LOG_MAX: u32 = 21;

/// Maximum decompressed payload size for a single stored item (`32 MiB`).
const MAX_SINGLE_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum compressed payload size for a single `frame_zstd` row (`16 MiB`).
const MAX_SINGLE_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// Maximum decompressed envelope size for bulk day/dictionary archive imports (`256 MiB`).
const MAX_BULK_DECOMPRESSED_BYTES: usize = 256 * 1024 * 1024;

/// Maximum number of replay frames allowed in a single day archive import (`20,000`).
pub const MAX_REPLAY_IMPORT_FRAMES: usize = 20_000;

/// Maximum cumulative inflated inner-frame bytes across a single replay day import (`512 MiB`).
pub const MAX_REPLAY_IMPORT_INFLATED_BYTES: usize = 512 * 1024 * 1024;

/// Maximum stock entries allowed in a static dictionary import (`6,500`, matching global `MAX_TRACKED_BUFFERS`).
pub const MAX_STATIC_DICT_IMPORT_STOCKS: usize = 6_500;

/// Maximum decompressed size for static dictionary Zstd blobs (`32 MiB`, `M6`).
const MAX_STATIC_DICT_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum concepts retained per static stock entry (`M6`).
const MAX_STATIC_CONCEPTS_PER_ENTRY: usize = 64;

/// Maximum concept elements inspected per entry during sanitization/deserialization (`F6`).
const MAX_STATIC_CONCEPTS_SCANNED: usize = 256;

/// Maximum characters retained for static string fields (`M6`).
const MAX_STATIC_FIELD_CHARS: usize = 128;

/// Bounded serde wrapper enforcing `<= MAX_STATIC_DICT_IMPORT_STOCKS` and per-entry concept caps
/// DURING MsgPack deserialization (`F6`), before allocating unbounded vectors.
struct BoundedStaticDictVec(Vec<StaticStockDictEntry>);

impl<'de> serde::Deserialize<'de> for BoundedStaticDictVec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct DictSeqVisitor;
        impl<'de> serde::de::Visitor<'de> for DictSeqVisitor {
            type Value = BoundedStaticDictVec;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(
                    f,
                    "a sequence of at most {MAX_STATIC_DICT_IMPORT_STOCKS} StaticStockDictEntry items"
                )
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let hint = seq
                    .size_hint()
                    .unwrap_or(0)
                    .min(MAX_STATIC_DICT_IMPORT_STOCKS);
                if seq.size_hint().is_some_and(|n| n > MAX_STATIC_DICT_IMPORT_STOCKS) {
                    return Err(serde::de::Error::custom(format!(
                        "static dict exceeds max stocks ({MAX_STATIC_DICT_IMPORT_STOCKS})"
                    )));
                }
                let mut items = Vec::with_capacity(hint);
                while let Some(entry) = seq.next_element::<StaticStockDictEntry>()? {
                    if items.len() >= MAX_STATIC_DICT_IMPORT_STOCKS {
                        return Err(serde::de::Error::custom(format!(
                            "static dict exceeds max stocks ({MAX_STATIC_DICT_IMPORT_STOCKS})"
                        )));
                    }
                    if entry.concepts.len() > MAX_STATIC_CONCEPTS_SCANNED {
                        return Err(serde::de::Error::custom(format!(
                            "static stock entry exceeds max concepts ({MAX_STATIC_CONCEPTS_SCANNED})"
                        )));
                    }
                    items.push(entry);
                }
                Ok(BoundedStaticDictVec(items))
            }
        }
        deserializer.deserialize_seq(DictSeqVisitor)
    }
}

/// Maximum compressed output size for `export_replay_day_zstd` (`12 MiB`) so exports fit safely
/// within the `16 MiB` PRNH wire frame ceiling without exhausting VPS RAM.
pub const MAX_REPLAY_EXPORT_BYTES: usize = 12 * 1024 * 1024;

/// Streaming day-archive header magic (`"PRNHSDAY"`) + format version `1`.
const REPLAY_DAY_ARCHIVE_MAGIC: &[u8; 8] = b"PRNHSDAY";
const REPLAY_DAY_ARCHIVE_VERSION: u32 = 1;

const KV_STRATEGY_CONFIG: &str = "strategy_config";
const KV_THS_COOKIE: &str = "ths_cookie";
const KV_LAST_SYNC_DATE: &str = "last_sync_date";
const KV_LAST_SYNC_TIME: &str = "last_sync_time";

/// Errors returned by `CoreStorage` SQLite / MsgPack / Zstd operations.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("msgpack encode error: {0}")]
    MsgPackEncode(#[from] rmp_serde::encode::Error),
    #[error("msgpack decode error: {0}")]
    MsgPackDecode(#[from] rmp_serde::decode::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io / zstd error: {0}")]
    Io(#[from] std::io::Error),
    #[error("decompressed zstd payload exceeded safety cap ({max_bytes} bytes)")]
    DecompressedSizeExceeded { max_bytes: usize },
    #[error("replay day export exceeded maximum size ({max_bytes} bytes)")]
    ExportSizeExceeded { max_bytes: usize },
    #[error("invalid replay day archive format: {reason}")]
    InvalidArchiveFormat { reason: String },
    #[error("storage mutex poisoned")]
    LockPoisoned,
}

/// Result alias for `CoreStorage` operations.
pub type StorageResult<T> = Result<T, StorageError>;

/// Thread-safe (`Send + Sync`) SQLite WAL + Zstd storage engine for `piranha-core`.
pub struct CoreStorage {
    conn: Mutex<Connection>,
}

impl CoreStorage {
    /// Opens or initializes a SQLite database at `path` (or in-memory if `path == ":memory:"`),
    /// enabling `WAL` journal mode and `NORMAL` durability.
    pub fn open<P: AsRef<Path>>(path: P) -> StorageResult<Self> {
        let p = path.as_ref();
        if p == Path::new(":memory:") {
            return Self::open_in_memory();
        }
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(p)?;
        Self::from_connection(conn)
    }

    /// Opens an isolated in-memory SQLite database for fast deterministic unit tests.
    pub fn open_in_memory() -> StorageResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> StorageResult<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;

            CREATE TABLE IF NOT EXISTS kv_meta (
                key TEXT PRIMARY KEY,
                val TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS static_stocks (
                code TEXT PRIMARY KEY,
                payload_blob BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ths_concepts (
                code TEXT PRIMARY KEY,
                concepts_json TEXT NOT NULL,
                synced_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS daily_stock_history (
                trading_date TEXT NOT NULL,
                code TEXT NOT NULL,
                payload_blob BLOB NOT NULL,
                PRIMARY KEY (trading_date, code)
            );

            CREATE INDEX IF NOT EXISTS idx_daily_stock_history_code
                ON daily_stock_history (code, trading_date);

            CREATE TABLE IF NOT EXISTS replay_frames (
                trading_date TEXT NOT NULL,
                ts_ms INTEGER NOT NULL,
                frame_zstd BLOB NOT NULL,
                PRIMARY KEY (trading_date, ts_ms)
            );
            ",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> StorageResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    /// Queries the active SQLite `journal_mode` (`"wal"` for file-backed stores, `"memory"` for `:memory:`).
    pub fn journal_mode(&self) -> StorageResult<String> {
        let conn = self.lock_conn()?;
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    /// Persists the static stock dictionary in a single atomic transaction and updates sync metadata.
    ///
    /// Enforces global stock cardinality (`<= MAX_STATIC_DICT_IMPORT_STOCKS`), 6-digit ASCII stock
    /// codes, deduplication, and per-entry string/concept budgets before touching SQLite (`R2`/`M6`).
    pub fn save_static_dict(
        &self,
        entries: &[StaticStockDictEntry],
        date: &str,
        time: &str,
    ) -> StorageResult<StaticDictStatus> {
        if entries.len() > MAX_STATIC_DICT_IMPORT_STOCKS {
            return Err(StorageError::InvalidArchiveFormat {
                reason: format!(
                    "static dict exceeded max stocks ({} > {MAX_STATIC_DICT_IMPORT_STOCKS})",
                    entries.len()
                ),
            });
        }

        let mut encoded_rows: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
        let mut seen_codes: HashSet<String> = HashSet::with_capacity(entries.len());
        let mut industries = HashSet::new();
        let mut concepts = HashSet::new();

        for entry in entries {
            let norm_code = normalize_stock_code(&entry.code).to_string();
            if norm_code.len() != 6 || !norm_code.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if !seen_codes.insert(norm_code.clone()) {
                continue;
            }

            // F6: Construct sanitized entry directly from borrowed bounded fields (no deep clone!).
            let sanitize_str = |s: &str, max_chars: usize| -> String {
                s.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(max_chars)
                    .collect()
            };
            let industry_l3 = sanitize_str(&entry.industry_l3, MAX_STATIC_FIELD_CHARS);
            let float_mkt_cap_yi =
                if entry.float_mkt_cap_yi.is_finite() && entry.float_mkt_cap_yi >= 0.0 {
                    entry.float_mkt_cap_yi
                } else {
                    0.0
                };

            let mut clean_concepts = Vec::with_capacity(
                entry.concepts.len().min(MAX_STATIC_CONCEPTS_PER_ENTRY),
            );
            let mut seen_entry_concepts = HashSet::new();
            for raw_c in entry.concepts.iter().take(MAX_STATIC_CONCEPTS_SCANNED) {
                let c = sanitize_str(raw_c, MAX_STATIC_FIELD_CHARS);
                if !c.is_empty() && seen_entry_concepts.insert(c.clone()) {
                    concepts.insert(c.clone());
                    clean_concepts.push(c);
                    if clean_concepts.len() >= MAX_STATIC_CONCEPTS_PER_ENTRY {
                        break;
                    }
                }
            }

            if !industry_l3.is_empty() {
                industries.insert(industry_l3.clone());
            }

            let normalized = StaticStockDictEntry {
                code: norm_code,
                name: sanitize_str(&entry.name, 64),
                board: entry.board,
                is_st: entry.is_st,
                industry_l1: sanitize_str(&entry.industry_l1, MAX_STATIC_FIELD_CHARS),
                industry_l2: sanitize_str(&entry.industry_l2, MAX_STATIC_FIELD_CHARS),
                industry_l3,
                concepts: clean_concepts,
                province: sanitize_str(&entry.province, 64),
                city: sanitize_str(&entry.city, 64),
                float_mkt_cap_yi,
            };
            let blob = encode_zstd(&normalized, DEFAULT_ZSTD_LEVEL)?;
            encoded_rows.push((normalized.code, blob));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM static_stocks;", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO static_stocks (code, payload_blob) VALUES (?1, ?2);",
            )?;
            for (code, blob) in &encoded_rows {
                stmt.execute(params![code, blob])?;
            }
        }
        set_kv_in_tx(&tx, KV_LAST_SYNC_DATE, date.trim())?;
        set_kv_in_tx(&tx, KV_LAST_SYNC_TIME, time.trim())?;
        let cookie_opt = get_kv_conn(&tx, KV_THS_COOKIE)?;
        let (ths_concept_stock_count, ths_concept_last_sync) = query_ths_concepts_status(&tx)?;
        tx.commit()?;

        let cookie_configured = cookie_opt
            .as_deref()
            .map(|c| !c.trim().is_empty())
            .unwrap_or(false);

        Ok(StaticDictStatus {
            last_sync_date: date.trim().to_string(),
            last_sync_time: time.trim().to_string(),
            stock_count: encoded_rows.len() as u32,
            industry_l3_count: industries.len() as u32,
            concept_count: concepts.len() as u32,
            ths_cookie_configured: cookie_configured,
            ths_cookie_valid: cookie_configured,
            ths_concept_stock_count,
            ths_concept_last_sync,
        })
    }

    /// Loads all `StaticStockDictEntry` rows (merging cached THS concepts when present)
    /// and returns `(entries, StaticDictStatus)`.
    pub fn load_static_dict(&self) -> StorageResult<(Vec<StaticStockDictEntry>, StaticDictStatus)> {
        let conn = self.lock_conn()?;
        let mut stmt =
            conn.prepare("SELECT payload_blob FROM static_stocks ORDER BY code ASC;")?;
        let blobs: Vec<Vec<u8>> = stmt
            .query_map([], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<Result<Vec<_>, _>>()?;

        let last_sync_date = get_kv_conn(&conn, KV_LAST_SYNC_DATE)?.unwrap_or_default();
        let last_sync_time = get_kv_conn(&conn, KV_LAST_SYNC_TIME)?.unwrap_or_default();
        let cookie_opt = get_kv_conn(&conn, KV_THS_COOKIE)?;
        let (ths_map, ths_concept_last_sync) = load_ths_concepts_conn(&conn)?;
        drop(stmt);
        drop(conn);

        let mut entries = Vec::with_capacity(blobs.len());
        let mut industries = HashSet::new();
        let mut concepts = HashSet::new();

        for blob in &blobs {
            let mut entry: StaticStockDictEntry =
                decode_zstd(blob, MAX_SINGLE_DECOMPRESSED_BYTES)?;
            if let Some(ths_list) = ths_map.get(&entry.code).filter(|list| !list.is_empty()) {
                entry.concepts = ths_list.clone();
            }
            if !entry.industry_l3.trim().is_empty() {
                industries.insert(entry.industry_l3.trim().to_string());
            }
            for c in &entry.concepts {
                if !c.trim().is_empty() {
                    concepts.insert(c.trim().to_string());
                }
            }
            entries.push(entry);
        }

        let cookie_configured = cookie_opt
            .as_deref()
            .map(|c| !c.trim().is_empty())
            .unwrap_or(false);

        let status = StaticDictStatus {
            last_sync_date,
            last_sync_time,
            stock_count: entries.len() as u32,
            industry_l3_count: industries.len() as u32,
            concept_count: concepts.len() as u32,
            ths_cookie_configured: cookie_configured,
            ths_cookie_valid: cookie_configured,
            ths_concept_stock_count: ths_map.len() as u32,
            ths_concept_last_sync,
        };

        Ok((entries, status))
    }

    /// Persists per-stock THS concepts in `ths_concepts` inside an atomic transaction.
    ///
    /// Codes with empty concept lists are skipped so Eastmoney fallback concepts remain intact.
    pub fn save_ths_concepts(
        &self,
        concepts_by_code: &HashMap<String, Vec<String>>,
        synced_at: &str,
    ) -> StorageResult<usize> {
        let clean_synced_at: String = synced_at
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(32)
            .collect();
        let mut rows: Vec<(String, String)> = Vec::with_capacity(concepts_by_code.len());

        for (raw_code, raw_concepts) in concepts_by_code {
            let norm_code = normalize_stock_code(raw_code).to_string();
            if norm_code.len() != 6 || !norm_code.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let mut clean_concepts = Vec::new();
            let mut seen = HashSet::new();
            for raw_c in raw_concepts {
                if clean_concepts.len() >= 40 {
                    break;
                }
                let c: String = raw_c
                    .trim()
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(MAX_STATIC_FIELD_CHARS)
                    .collect();
                if !c.is_empty() && seen.insert(c.clone()) {
                    clean_concepts.push(c);
                }
            }
            if clean_concepts.is_empty() {
                continue;
            }
            let json = serde_json::to_string(&clean_concepts)?;
            rows.push((norm_code, json));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO ths_concepts (code, concepts_json, synced_at) VALUES (?1, ?2, ?3);",
            )?;
            for (code, json) in &rows {
                stmt.execute(params![code, json, clean_synced_at])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// Loads all cached THS concepts and the latest `synced_at` timestamp (`YYYY-MM-DD HH:MM:SS` or `""`).
    pub fn load_ths_concepts(&self) -> StorageResult<(HashMap<String, Vec<String>>, String)> {
        let conn = self.lock_conn()?;
        load_ths_concepts_conn(&conn)
    }

    /// Returns `(ths_concept_stock_count, ths_concept_last_sync)`.
    pub fn ths_concepts_status(&self) -> StorageResult<(u32, String)> {
        let conn = self.lock_conn()?;
        query_ths_concepts_status(&conn)
    }

    /// Returns `true` if `ths_concepts` has not yet been synced on `today_yyyy_mm_dd` (`YYYY-MM-DD`).
    pub fn should_resync_ths_concepts_today(&self, today_yyyy_mm_dd: &str) -> StorageResult<bool> {
        let today = today_yyyy_mm_dd.trim();
        if today.is_empty() {
            return Ok(false);
        }
        let (count, last_sync) = self.ths_concepts_status()?;
        if count == 0 || last_sync.is_empty() {
            return Ok(true);
        }
        let synced_date = last_sync.get(..10).unwrap_or(last_sync.as_str());
        Ok(synced_date < today)
    }

    /// Exports the entire static stock dictionary as a single Zstd-compressed MsgPack blob
    /// for residential-IP desktop sync upload to `piranha-server`.
    pub fn export_static_dict_zstd(&self) -> StorageResult<Vec<u8>> {
        let (entries, _) = self.load_static_dict()?;
        encode_zstd(&entries, DEFAULT_ZSTD_LEVEL)
    }

    /// Imports a Zstd-compressed MsgPack `Vec<StaticStockDictEntry>` blob (capped at `6,500` stocks
    /// and `32 MiB` inflated payload) and updates sync timestamps (`R2`/`M6`).
    pub fn import_static_dict_zstd(
        &self,
        zstd_blob: &[u8],
        date: &str,
        time: &str,
    ) -> StorageResult<usize> {
        let BoundedStaticDictVec(entries) =
            decode_zstd(zstd_blob, MAX_STATIC_DICT_DECOMPRESSED_BYTES).map_err(|err| match err {
                StorageError::MsgPackDecode(inner)
                    if inner.to_string().contains("exceeds max") =>
                {
                    StorageError::InvalidArchiveFormat {
                        reason: inner.to_string(),
                    }
                }
                other => other,
            })?;
        let status = self.save_static_dict(&entries, date, time)?;
        Ok(status.stock_count as usize)
    }

    /// Persists `StrategyConfig` as JSON in `kv_meta`.
    pub fn save_strategy_config(&self, config: &StrategyConfig) -> StorageResult<()> {
        let json = serde_json::to_string(config)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO kv_meta (key, val) VALUES (?1, ?2);",
            params![KV_STRATEGY_CONFIG, json],
        )?;
        Ok(())
    }

    /// Loads `StrategyConfig` from `kv_meta`, returning `StrategyConfig::default()` if unset.
    pub fn load_strategy_config(&self) -> StorageResult<StrategyConfig> {
        let conn = self.lock_conn()?;
        let Some(raw) = get_kv_conn(&conn, KV_STRATEGY_CONFIG)? else {
            return Ok(StrategyConfig::default());
        };
        if raw.trim().is_empty() {
            return Ok(StrategyConfig::default());
        }
        Ok(serde_json::from_str(&raw)?)
    }

    /// Persists (or clears when empty) the optional THS `v` cookie in `kv_meta`.
    pub fn save_ths_cookie(&self, cookie: &str) -> StorageResult<()> {
        let trimmed = cookie.trim();
        let conn = self.lock_conn()?;
        if trimmed.is_empty() {
            conn.execute("DELETE FROM kv_meta WHERE key = ?1;", params![KV_THS_COOKIE])?;
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO kv_meta (key, val) VALUES (?1, ?2);",
                params![KV_THS_COOKIE, trimmed],
            )?;
        }
        Ok(())
    }

    /// Loads the configured THS cookie from `kv_meta`, if non-empty.
    pub fn load_ths_cookie(&self) -> StorageResult<Option<String>> {
        let conn = self.lock_conn()?;
        let val = get_kv_conn(&conn, KV_THS_COOKIE)?;
        Ok(val.filter(|s| !s.trim().is_empty()))
    }

    /// Appends a Zstd-compressed `RadarFrame` snapshot into `replay_frames`, returning compressed byte length.
    pub fn append_replay_frame(&self, frame: &RadarFrame) -> StorageResult<usize> {
        let frame_zstd = encode_zstd(frame, DEFAULT_ZSTD_LEVEL)?;
        let compressed_len = frame_zstd.len();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO replay_frames (trading_date, ts_ms, frame_zstd) VALUES (?1, ?2, ?3);",
            params![frame.trading_date.trim(), frame.ts_ms, frame_zstd],
        )?;
        Ok(compressed_len)
    }

    /// Queries the latest `RadarFrame` on `trading_date` at or before `ts_ms` (`<= ts_ms`).
    pub fn query_replay_frame_at(
        &self,
        trading_date: &str,
        ts_ms: i64,
    ) -> StorageResult<Option<RadarFrame>> {
        let conn = self.lock_conn()?;
        let blob_opt: Option<Vec<u8>> = conn
            .query_row(
                "SELECT frame_zstd FROM replay_frames
                 WHERE trading_date = ?1 AND ts_ms <= ?2
                 ORDER BY ts_ms DESC
                 LIMIT 1;",
                params![trading_date.trim(), ts_ms],
                |row| row.get(0),
            )
            .optional()?;
        drop(conn);

        match blob_opt {
            Some(blob) => Ok(Some(decode_zstd(&blob, MAX_SINGLE_DECOMPRESSED_BYTES)?)),
            None => Ok(None),
        }
    }

    /// Lists per-day Time-Machine archive statistics ordered newest `trading_date` first.
    pub fn list_replay_days(&self) -> StorageResult<Vec<ReplayDaySummary>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT trading_date, COUNT(*), COALESCE(SUM(LENGTH(frame_zstd)), 0)
             FROM replay_frames
             GROUP BY trading_date
             ORDER BY trading_date DESC;",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let trading_date: String = row.get(0)?;
                let frame_count: i64 = row.get(1)?;
                let compressed_bytes: i64 = row.get(2)?;
                Ok(ReplayDaySummary {
                    trading_date,
                    frame_count: frame_count.max(0) as u32,
                    compressed_bytes: compressed_bytes.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Deletes all archived replay frames for `trading_date`, returning deleted frame count.
    pub fn delete_replay_day(&self, trading_date: &str) -> StorageResult<usize> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute(
            "DELETE FROM replay_frames WHERE trading_date = ?1;",
            params![trading_date.trim()],
        )?;
        Ok(deleted)
    }

    /// Prunes archived replay days older than the newest `keep_days` distinct trading days,
    /// returning the number of deleted frame rows.
    pub fn prune_old_replay_days(&self, keep_days: u16) -> StorageResult<usize> {
        let conn = self.lock_conn()?;
        if keep_days == 0 {
            let deleted = conn.execute("DELETE FROM replay_frames;", [])?;
            return Ok(deleted);
        }
        let deleted = conn.execute(
            "DELETE FROM replay_frames
             WHERE trading_date NOT IN (
                 SELECT DISTINCT trading_date
                 FROM replay_frames
                 ORDER BY trading_date DESC
                 LIMIT ?1
             );",
            params![i64::from(keep_days)],
        )?;
        Ok(deleted)
    }

    /// Streams an entire trading day's already-compressed `(trading_date, ts_ms, frame_zstd)` rows
    /// (chronological `ts_ms ASC`) into a length-prefixed Zstd envelope WITHOUT inflating `RadarFrame`s
    /// in RAM, capping compressed output at `MAX_REPLAY_EXPORT_BYTES` (`12 MiB`) so exports fit safely
    /// within the `16 MiB` PRNH wire limit without exhausting VPS RAM.
    pub fn export_replay_day_zstd(&self, trading_date: &str) -> StorageResult<Vec<u8>> {
        self.export_replay_day_zstd_capped(trading_date, MAX_REPLAY_EXPORT_BYTES)
    }

    fn export_replay_day_zstd_capped(
        &self,
        trading_date: &str,
        max_export_bytes: usize,
    ) -> StorageResult<Vec<u8>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT trading_date, ts_ms, frame_zstd FROM replay_frames
             WHERE trading_date = ?1
             ORDER BY ts_ms ASC;",
        )?;

        let mut encoder = zstd::Encoder::new(BoundedVecWriter::new(max_export_bytes), 1)
            .map_err(|e| map_export_io_error(e, max_export_bytes))?;
        encoder
            .write_all(REPLAY_DAY_ARCHIVE_MAGIC)
            .map_err(|e| map_export_io_error(e, max_export_bytes))?;
        encoder
            .write_all(&REPLAY_DAY_ARCHIVE_VERSION.to_le_bytes())
            .map_err(|e| map_export_io_error(e, max_export_bytes))?;

        let mut rows = stmt.query(params![trading_date.trim()])?;
        while let Some(row) = rows.next()? {
            let row_date: String = row.get(0)?;
            let ts_ms: i64 = row.get(1)?;
            let frame_zstd: Vec<u8> = row.get(2)?;

            let date_bytes = row_date.trim().as_bytes();
            if date_bytes.is_empty() || date_bytes.len() > 32 {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!("invalid trading_date length {}", date_bytes.len()),
                });
            }
            if frame_zstd.is_empty() || frame_zstd.len() > MAX_SINGLE_COMPRESSED_BYTES {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!("invalid frame_zstd byte length {}", frame_zstd.len()),
                });
            }

            encoder
                .write_all(&[1u8])
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
            encoder
                .write_all(&(date_bytes.len() as u16).to_le_bytes())
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
            encoder
                .write_all(date_bytes)
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
            encoder
                .write_all(&ts_ms.to_le_bytes())
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
            encoder
                .write_all(&(frame_zstd.len() as u32).to_le_bytes())
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
            encoder
                .write_all(&frame_zstd)
                .map_err(|e| map_export_io_error(e, max_export_bytes))?;
        }

        // Write end-of-stream sentinel
        encoder
            .write_all(&[0u8])
            .map_err(|e| map_export_io_error(e, max_export_bytes))?;
        let bounded = encoder
            .finish()
            .map_err(|e| map_export_io_error(e, max_export_bytes))?;
        Ok(bounded.into_inner())
    }

    /// Streams an exported trading-day archive back into `replay_frames`, validating each individual
    /// `frame_zstd` one-by-one (`<= 32 MiB`, `window_log_max(21)`), enforcing `<= 20,000` frames,
    /// `<= 512 MiB` cumulative inflated inner-frame bytes, and clean outer Zstd `EOF` after the
    /// `0u8` sentinel before committing atomically.
    pub fn import_replay_day_zstd(&self, zstd_blob: &[u8]) -> StorageResult<usize> {
        let mut outer_decoder = zstd::Decoder::new(zstd_blob)?;
        outer_decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
        let mut reader = outer_decoder.take((MAX_BULK_DECOMPRESSED_BYTES as u64).saturating_add(1));

        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic != REPLAY_DAY_ARCHIVE_MAGIC {
            return Err(StorageError::InvalidArchiveFormat {
                reason: "bad archive magic header".to_string(),
            });
        }

        let mut ver_buf = [0u8; 4];
        reader.read_exact(&mut ver_buf)?;
        let version = u32::from_le_bytes(ver_buf);
        if version != REPLAY_DAY_ARCHIVE_VERSION {
            return Err(StorageError::InvalidArchiveFormat {
                reason: format!("unsupported archive version {version}"),
            });
        }

        // M6: Stage & validate all decoded frames and verify outer Zstd EOF/checksum OUTSIDE
        // the live SQLite connection mutex so concurrent market/auth operations never block.
        let mut staged_rows: Vec<(String, i64, Vec<u8>)> = Vec::new();
        let mut total_inner_inflated_bytes = 0usize;

        loop {
            if reader.limit() == 0 {
                return Err(StorageError::DecompressedSizeExceeded {
                    max_bytes: MAX_BULK_DECOMPRESSED_BYTES,
                });
            }

            let mut tag = [0u8; 1];
            reader.read_exact(&mut tag)?;
            if tag[0] == 0 {
                break;
            }
            if tag[0] != 1 {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!("unexpected record tag {}", tag[0]),
                });
            }
            if staged_rows.len() >= MAX_REPLAY_IMPORT_FRAMES {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!(
                        "replay archive exceeded max frames ({MAX_REPLAY_IMPORT_FRAMES})"
                    ),
                });
            }

            let mut date_len_buf = [0u8; 2];
            reader.read_exact(&mut date_len_buf)?;
            let date_len = usize::from(u16::from_le_bytes(date_len_buf));
            if date_len == 0 || date_len > 32 {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!("invalid trading_date length {date_len}"),
                });
            }
            let mut date_bytes = vec![0u8; date_len];
            reader.read_exact(&mut date_bytes)?;
            let trading_date = std::str::from_utf8(&date_bytes)
                .map_err(|_| StorageError::InvalidArchiveFormat {
                    reason: "non-utf8 trading_date".to_string(),
                })?
                .trim()
                .to_string();

            let mut ts_buf = [0u8; 8];
            reader.read_exact(&mut ts_buf)?;
            let ts_ms = i64::from_le_bytes(ts_buf);

            let mut blob_len_buf = [0u8; 4];
            reader.read_exact(&mut blob_len_buf)?;
            let blob_len = u32::from_le_bytes(blob_len_buf) as usize;
            if blob_len == 0 || blob_len > MAX_SINGLE_COMPRESSED_BYTES {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: format!("invalid frame_zstd length {blob_len}"),
                });
            }
            if (blob_len as u64) > reader.limit() {
                return Err(StorageError::DecompressedSizeExceeded {
                    max_bytes: MAX_BULK_DECOMPRESSED_BYTES,
                });
            }

            let mut frame_zstd = vec![0u8; blob_len];
            reader.read_exact(&mut frame_zstd)?;

            // Enforce both per-frame cap (`32 MiB`) and cumulative inner-frame inflated cap (`512 MiB`)
            let remaining_inner =
                MAX_REPLAY_IMPORT_INFLATED_BYTES.saturating_sub(total_inner_inflated_bytes);
            let per_frame_cap = MAX_SINGLE_DECOMPRESSED_BYTES.min(remaining_inner);
            let (validated, inflated_len): (RadarFrame, usize) =
                decode_zstd_with_len(&frame_zstd, per_frame_cap).map_err(|err| match err {
                    StorageError::DecompressedSizeExceeded { .. }
                        if remaining_inner < MAX_SINGLE_DECOMPRESSED_BYTES =>
                    {
                        StorageError::DecompressedSizeExceeded {
                            max_bytes: MAX_REPLAY_IMPORT_INFLATED_BYTES,
                        }
                    }
                    other => other,
                })?;
            total_inner_inflated_bytes = total_inner_inflated_bytes.saturating_add(inflated_len);
            if total_inner_inflated_bytes > MAX_REPLAY_IMPORT_INFLATED_BYTES {
                return Err(StorageError::DecompressedSizeExceeded {
                    max_bytes: MAX_REPLAY_IMPORT_INFLATED_BYTES,
                });
            }

            if validated.trading_date.trim() != trading_date || validated.ts_ms != ts_ms {
                return Err(StorageError::InvalidArchiveFormat {
                    reason: "frame header metadata mismatch".to_string(),
                });
            }
            drop(validated);

            staged_rows.push((trading_date, ts_ms, frame_zstd));
        }

        // L4: Verify the outer Zstd stream reaches clean EOF with zero trailing bytes and valid checksum
        // BEFORE acquiring the SQLite connection lock.
        let mut outer_decoder = reader.into_inner();
        let mut trailing = [0u8; 1];
        let extra = outer_decoder.read(&mut trailing)?;
        if extra != 0 {
            return Err(StorageError::InvalidArchiveFormat {
                reason: "trailing garbage bytes after replay archive end sentinel".to_string(),
            });
        }

        let imported_count = staged_rows.len();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO replay_frames (trading_date, ts_ms, frame_zstd) VALUES (?1, ?2, ?3);",
            )?;
            for (trading_date, ts_ms, frame_zstd) in &staged_rows {
                stmt.execute(params![trading_date, ts_ms, frame_zstd])?;
            }
        }
        tx.commit()?;
        Ok(imported_count)
    }

    /// Batch-inserts daily stock history records and trims dates beyond `MAX_GENE_MEMORY_DAYS` (`90`),
    /// returning the number of upserted records.
    pub fn save_daily_history_batch(
        &self,
        records: &[DailyStockHistoryRecord],
    ) -> StorageResult<usize> {
        let mut rows: Vec<(String, String, Vec<u8>)> = Vec::with_capacity(records.len());
        for rec in records {
            let mut normalized = rec.clone();
            normalized.code = normalize_stock_code(&rec.code).to_string();
            normalized.trading_date = rec.trading_date.trim().to_string();
            if normalized.code.is_empty() || normalized.trading_date.is_empty() {
                continue;
            }
            let blob = encode_zstd(&normalized, DEFAULT_ZSTD_LEVEL)?;
            rows.push((normalized.trading_date, normalized.code, blob));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO daily_stock_history (trading_date, code, payload_blob)
                 VALUES (?1, ?2, ?3);",
            )?;
            for (date, code, blob) in &rows {
                stmt.execute(params![date, code, blob])?;
            }
        }
        tx.execute(
            "DELETE FROM daily_stock_history
             WHERE trading_date NOT IN (
                 SELECT DISTINCT trading_date
                 FROM daily_stock_history
                 ORDER BY trading_date DESC
                 LIMIT ?1
             );",
            params![MAX_GENE_MEMORY_DAYS as i64],
        )?;
        tx.commit()?;
        Ok(rows.len())
    }

    /// Loads `DailyStockHistoryRecord`s across the most recent `max_days` distinct trading days,
    /// ordered by `trading_date ASC, code ASC`.
    pub fn load_recent_daily_history(
        &self,
        max_days: usize,
    ) -> StorageResult<Vec<DailyStockHistoryRecord>> {
        if max_days == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT payload_blob
             FROM daily_stock_history
             WHERE trading_date IN (
                 SELECT DISTINCT trading_date
                 FROM daily_stock_history
                 ORDER BY trading_date DESC
                 LIMIT ?1
             )
             ORDER BY trading_date ASC, code ASC;",
        )?;
        let blobs: Vec<Vec<u8>> = stmt
            .query_map(params![max_days as i64], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);

        let mut out = Vec::with_capacity(blobs.len());
        for blob in &blobs {
            out.push(decode_zstd(blob, MAX_SINGLE_DECOMPRESSED_BYTES)?);
        }
        Ok(out)
    }

    /// Reads a generic string metadata value from `kv_meta` by `key`.
    pub fn get_kv(&self, key: &str) -> StorageResult<Option<String>> {
        let conn = self.lock_conn()?;
        get_kv_conn(&conn, key)
    }

    /// Upserts a generic string metadata value into `kv_meta`.
    pub fn set_kv(&self, key: &str, val: &str) -> StorageResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO kv_meta (key, val) VALUES (?1, ?2);",
            params![key, val],
        )?;
        Ok(())
    }

    /// Atomically upserts multiple `(key, val)` pairs into `kv_meta` inside a single SQLite transaction.
    pub fn set_kvs(&self, pairs: &[(&str, &str)]) -> StorageResult<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        for &(key, val) in pairs {
            set_kv_in_tx(&tx, key, val)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a generic metadata entry from `kv_meta` by `key`.
    pub fn delete_kv(&self, key: &str) -> StorageResult<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM kv_meta WHERE key = ?1;", params![key])?;
        Ok(())
    }

    /// Atomically deletes multiple keys from `kv_meta` inside a single SQLite transaction.
    pub fn delete_kvs(&self, keys: &[&str]) -> StorageResult<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        for &key in keys {
            tx.execute("DELETE FROM kv_meta WHERE key = ?1;", params![key])?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn get_kv_conn(conn: &Connection, key: &str) -> StorageResult<Option<String>> {
    let val = conn
        .query_row(
            "SELECT val FROM kv_meta WHERE key = ?1;",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(val)
}

fn set_kv_in_tx(tx: &rusqlite::Transaction<'_>, key: &str, val: &str) -> StorageResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO kv_meta (key, val) VALUES (?1, ?2);",
        params![key, val],
    )?;
    Ok(())
}

fn query_ths_concepts_status(conn: &Connection) -> StorageResult<(u32, String)> {
    let (count, last_sync): (i64, String) = conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(synced_at), '') FROM ths_concepts;",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((count.max(0) as u32, last_sync))
}

fn load_ths_concepts_conn(conn: &Connection) -> StorageResult<(HashMap<String, Vec<String>>, String)> {
    let mut stmt = conn.prepare(
        "SELECT code, concepts_json, synced_at FROM ths_concepts ORDER BY code ASC;",
    )?;
    let mut rows = stmt.query([])?;
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let mut max_sync = String::new();

    while let Some(row) = rows.next()? {
        let code: String = row.get(0)?;
        let json: String = row.get(1)?;
        let synced_at: String = row.get(2)?;
        if synced_at > max_sync {
            max_sync = synced_at;
        }
        let concepts: Vec<String> = serde_json::from_str(&json)?;
        if !concepts.is_empty() {
            map.insert(code, concepts);
        }
    }
    Ok((map, max_sync))
}

const EXPORT_LIMIT_MARKER: &str = "piranha_export_size_exceeded";

struct BoundedVecWriter {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl BoundedVecWriter {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }

    fn into_inner(self) -> Vec<u8> {
        self.buf
    }
}

impl Write for BoundedVecWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                EXPORT_LIMIT_MARKER,
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn map_export_io_error(err: std::io::Error, max_bytes: usize) -> StorageError {
    if err.kind() == std::io::ErrorKind::InvalidData
        && err.to_string().contains(EXPORT_LIMIT_MARKER)
    {
        StorageError::ExportSizeExceeded { max_bytes }
    } else {
        StorageError::Io(err)
    }
}

fn encode_zstd<T: Serialize + ?Sized>(val: &T, level: i32) -> StorageResult<Vec<u8>> {
    let msgpack = rmp_serde::to_vec_named(val)?;
    let compressed = zstd::encode_all(msgpack.as_slice(), level)?;
    Ok(compressed)
}

fn decode_zstd_with_len<T: DeserializeOwned>(
    zstd_blob: &[u8],
    max_bytes: usize,
) -> StorageResult<(T, usize)> {
    let mut decoder = zstd::Decoder::new(zstd_blob)?;
    decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
    let limit = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    decoder.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(StorageError::DecompressedSizeExceeded { max_bytes });
    }
    let decoded = rmp_serde::from_slice(&buf)?;
    Ok((decoded, buf.len()))
}

fn decode_zstd<T: DeserializeOwned>(zstd_blob: &[u8], max_bytes: usize) -> StorageResult<T> {
    decode_zstd_with_len(zstd_blob, max_bytes).map(|(v, _)| v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use piranha_proto::{
        BoardType, ColumnClusters, EngineSourceBadge, MarketCyclePhase, MarketSentimentSummary,
        MiniHudSnapshot,
    };

    fn sample_radar_frame(trading_date: &str, ts_ms: i64, seq: u64, time_str: &str) -> RadarFrame {
        RadarFrame {
            seq,
            ts_ms,
            trading_date: trading_date.to_string(),
            time_str: time_str.to_string(),
            session_phase: "上午连续竞价".to_string(),
            source_badge: EngineSourceBadge::LocalStandalone,
            sentiment: MarketSentimentSummary {
                cycle_phase: MarketCyclePhase::Fermentation,
                est_turnover_diff_pct: 12.5,
                limit_up_count: 58,
                broken_board_count: 10,
                broken_rate_pct: 14.7,
                limit_down_count: 2,
                prev_zt_premium_pct: 3.2,
                prev_continuous_premium_pct: 4.8,
                promotion_rate_pct: 32.0,
                max_space_height: 5,
                space_dragon_name: "长城军工".to_string(),
                defensive_seesaw_warning: false,
            },
            alerts: Vec::new(),
            velocity_col: ColumnClusters::default(),
            velocity_stocks: Vec::new(),
            seal_col: ColumnClusters::default(),
            seal_stocks: Vec::new(),
            limit_up_col: ColumnClusters::default(),
            limit_up_cards: Vec::new(),
            elastic_pairs: Vec::new(),
            auction_rows: Vec::new(),
            board_ladder: Vec::new(),
            mini_hud: MiniHudSnapshot::default(),
            telegraphs: Vec::new(),
            regulatory_watch: Vec::new(),
        }
    }

    #[test]
    fn sqlite_wal_zstd_time_machine_dict_roundtrip_and_pruning() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "piranha_storage_test_{}_{}",
            std::process::id(),
            1_764_568_200_000_i64
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let db_path = tmp_dir.join("piranha_core.sqlite3");

        let store = CoreStorage::open(&db_path).expect("open file-backed WAL database");
        assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");

        // 1. StrategyConfig & THS cookie round-trip
        let mut cfg = StrategyConfig::default();
        cfg.velocity_window_secs = 30;
        cfg.replay_retention_days = 2;
        store.save_strategy_config(&cfg).unwrap();
        assert_eq!(store.load_strategy_config().unwrap(), cfg);

        assert_eq!(store.load_ths_cookie().unwrap(), None);
        store.save_ths_cookie("v=A1B2C3_THS_COOKIE").unwrap();
        assert_eq!(
            store.load_ths_cookie().unwrap().as_deref(),
            Some("v=A1B2C3_THS_COOKIE")
        );

        // 2. Static Stock Dictionary save + Zstd bulk export/import round-trip into fresh DB
        let dict_entries = vec![
            StaticStockDictEntry {
                code: "002189".to_string(),
                name: "中光学".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "电子".to_string(),
                industry_l2: "光学光电子".to_string(),
                industry_l3: "光学元件".to_string(),
                concepts: vec!["兵装重组".to_string(), "智能眼镜".to_string()],
                province: "河南".to_string(),
                city: "南阳".to_string(),
                float_mkt_cap_yi: 50.1,
            },
            StaticStockDictEntry {
                code: "300414".to_string(),
                name: "中光防雷".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "军工电子Ⅱ".to_string(),
                industry_l3: "军工电子Ⅲ".to_string(),
                concepts: vec!["兵装重组".to_string(), "电磁防护".to_string()],
                province: "四川".to_string(),
                city: "成都".to_string(),
                float_mkt_cap_yi: 35.8,
            },
        ];

        let status = store
            .save_static_dict(&dict_entries, "2026-12-01", "08:50:02")
            .unwrap();
        assert_eq!(status.stock_count, 2);
        assert_eq!(status.industry_l3_count, 2);
        assert_eq!(status.concept_count, 3);
        assert!(status.ths_cookie_configured);

        let zstd_dict_blob = store.export_static_dict_zstd().unwrap();
        let mem_store = CoreStorage::open_in_memory().unwrap();
        let imported_count = mem_store
            .import_static_dict_zstd(&zstd_dict_blob, "2026-12-01", "08:51:00")
            .unwrap();
        assert_eq!(imported_count, 2);
        let (loaded_entries, loaded_status) = mem_store.load_static_dict().unwrap();
        assert_eq!(loaded_entries, dict_entries);
        assert_eq!(loaded_status.last_sync_date, "2026-12-01");

        // 3. Zstd Time-Machine frame recording, <= ts_ms lookup, export/import, and retention pruning
        let f1 = sample_radar_frame("2026-11-27", 1_000, 1, "09:30:00");
        let f2 = sample_radar_frame("2026-11-30", 2_000, 2, "09:30:00");
        let f3 = sample_radar_frame("2026-12-01", 10_000, 10, "09:30:00");
        let f4 = sample_radar_frame("2026-12-01", 10_500, 11, "09:30:00");
        let f5 = sample_radar_frame("2026-12-01", 12_000, 12, "09:30:02");

        for f in [&f1, &f2, &f3, &f4, &f5] {
            let compressed_len = store.append_replay_frame(f).unwrap();
            assert!(compressed_len > 0);
        }

        // Exact & between-tick <= ts_ms lookup accuracy
        assert!(store.query_replay_frame_at("2026-12-01", 9_999).unwrap().is_none());
        assert_eq!(
            store.query_replay_frame_at("2026-12-01", 10_000).unwrap(),
            Some(f3.clone())
        );
        assert_eq!(
            store.query_replay_frame_at("2026-12-01", 11_250).unwrap(),
            Some(f4.clone())
        );
        assert_eq!(
            store.query_replay_frame_at("2026-12-01", 99_999).unwrap(),
            Some(f5.clone())
        );

        let days = store.list_replay_days().unwrap();
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].trading_date, "2026-12-01");
        assert_eq!(days[0].frame_count, 3);

        // Export & re-import a trading day's replay archive
        let day_export = store.export_replay_day_zstd("2026-12-01").unwrap();
        assert_eq!(mem_store.import_replay_day_zstd(&day_export).unwrap(), 3);
        assert_eq!(
            mem_store.query_replay_frame_at("2026-12-01", 11_000).unwrap(),
            Some(f4)
        );

        // Prune keeping newest 2 days -> drops "2026-11-27"
        let pruned = store.prune_old_replay_days(2).unwrap();
        assert_eq!(pruned, 1);
        let days_after_prune = store.list_replay_days().unwrap();
        assert_eq!(days_after_prune.len(), 2);
        assert_eq!(days_after_prune[0].trading_date, "2026-12-01");
        assert_eq!(days_after_prune[1].trading_date, "2026-11-30");

        // Delete single replay day
        assert_eq!(store.delete_replay_day("2026-11-30").unwrap(), 1);
        assert_eq!(store.list_replay_days().unwrap().len(), 1);

        // 4. DailyStockHistoryRecord batch save & load_recent_daily_history
        let hist = vec![
            DailyStockHistoryRecord {
                trading_date: "2026-11-28".to_string(),
                code: "002189".to_string(),
                prev_close_cents: 1578,
                open_cents: 1600,
                high_cents: 1736,
                close_cents: 1736,
                index_change_pct: 0.4,
                touched_limit_up: true,
                closed_limit_up: true,
                continuous_boards: 1,
                first_seal_ts_ms: Some(1_764_293_700_000),
                was_sector_first_dragon: true,
            },
            DailyStockHistoryRecord {
                trading_date: "2026-11-30".to_string(),
                code: "002189".to_string(),
                prev_close_cents: 1736,
                open_cents: 1780,
                high_cents: 1910,
                close_cents: 1910,
                index_change_pct: 0.8,
                touched_limit_up: true,
                closed_limit_up: true,
                continuous_boards: 2,
                first_seal_ts_ms: Some(1_764_466_500_000),
                was_sector_first_dragon: false,
            },
        ];
        assert_eq!(store.save_daily_history_batch(&hist).unwrap(), 2);
        assert_eq!(store.load_recent_daily_history(90).unwrap(), hist);
        assert_eq!(store.load_recent_daily_history(1).unwrap(), vec![hist[1].clone()]);

        drop(store);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn streaming_multi_frame_day_export_import_and_corrupted_rollback() {
        let src = CoreStorage::open_in_memory().unwrap();
        let frame_total = 320usize;
        let base_ts = 1_764_552_600_000_i64;

        for i in 0..frame_total {
            let mut f = sample_radar_frame(
                "2026-12-02",
                base_ts + (i as i64) * 500,
                (i + 1) as u64,
                "09:30:00",
            );
            f.sentiment.limit_up_count = (20 + (i % 70)) as u32;
            src.append_replay_frame(&f).unwrap();
        }

        let archive_blob = src.export_replay_day_zstd("2026-12-02").unwrap();
        // Verify Zstd outer magic bytes (0xFD2FB528 LE)
        assert_eq!(&archive_blob[0..4], &[0x28, 0xB5, 0x2F, 0xFD]);

        let dst = CoreStorage::open_in_memory().unwrap();
        let imported = dst.import_replay_day_zstd(&archive_blob).unwrap();
        assert_eq!(imported, frame_total);
        assert_eq!(dst.list_replay_days().unwrap()[0].frame_count, frame_total as u32);

        // Verify exact frame lookup across beginning, middle, and end
        let mid_frame = dst
            .query_replay_frame_at("2026-12-02", base_ts + 155 * 500 + 200)
            .unwrap()
            .unwrap();
        assert_eq!(mid_frame.seq, 156);
        assert_eq!(mid_frame.sentiment.limit_up_count, (20 + (155 % 70)) as u32);

        // Verify corrupted / mismatched archive rejects and rolls back atomically
        let clean_dst = CoreStorage::open_in_memory().unwrap();
        let mut bad_stream = zstd::Encoder::new(Vec::new(), 1).unwrap();
        bad_stream.write_all(REPLAY_DAY_ARCHIVE_MAGIC).unwrap();
        bad_stream
            .write_all(&REPLAY_DAY_ARCHIVE_VERSION.to_le_bytes())
            .unwrap();
        // Record 1: valid frame
        let valid_f = sample_radar_frame("2026-12-02", base_ts, 1, "09:30:00");
        let valid_zstd = encode_zstd(&valid_f, DEFAULT_ZSTD_LEVEL).unwrap();
        bad_stream.write_all(&[1u8]).unwrap();
        bad_stream.write_all(&(10u16).to_le_bytes()).unwrap();
        bad_stream.write_all(b"2026-12-02").unwrap();
        bad_stream.write_all(&base_ts.to_le_bytes()).unwrap();
        bad_stream
            .write_all(&(valid_zstd.len() as u32).to_le_bytes())
            .unwrap();
        bad_stream.write_all(&valid_zstd).unwrap();
        // Record 2: invalid inner zstd bytes -> must trigger error AND roll back Record 1!
        bad_stream.write_all(&[1u8]).unwrap();
        bad_stream.write_all(&(10u16).to_le_bytes()).unwrap();
        bad_stream.write_all(b"2026-12-02").unwrap();
        bad_stream.write_all(&(base_ts + 500).to_le_bytes()).unwrap();
        bad_stream.write_all(&(6u32).to_le_bytes()).unwrap();
        bad_stream.write_all(b"BADZST").unwrap();
        bad_stream.write_all(&[0u8]).unwrap();
        let bad_blob = bad_stream.finish().unwrap();

        assert!(clean_dst.import_replay_day_zstd(&bad_blob).is_err());
        assert!(
            clean_dst.list_replay_days().unwrap().is_empty(),
            "failed import must roll back partial inserts atomically"
        );
    }

    #[test]
    fn replay_import_rejects_trailing_garbage_after_sentinel_and_export_enforces_cap() {
        let base_ts = 1_764_639_000_000_i64;
        let valid_f = sample_radar_frame("2026-12-02", base_ts, 1, "09:30:00");
        let valid_zstd = encode_zstd(&valid_f, DEFAULT_ZSTD_LEVEL).unwrap();

        // 1. L4: Trailing bytes INSIDE Zstd stream after 0u8 sentinel must be rejected & rolled back!
        let mut inner_trailing = zstd::Encoder::new(Vec::new(), 1).unwrap();
        inner_trailing.write_all(REPLAY_DAY_ARCHIVE_MAGIC).unwrap();
        inner_trailing
            .write_all(&REPLAY_DAY_ARCHIVE_VERSION.to_le_bytes())
            .unwrap();
        inner_trailing.write_all(&[1u8]).unwrap();
        inner_trailing.write_all(&(10u16).to_le_bytes()).unwrap();
        inner_trailing.write_all(b"2026-12-02").unwrap();
        inner_trailing.write_all(&base_ts.to_le_bytes()).unwrap();
        inner_trailing
            .write_all(&(valid_zstd.len() as u32).to_le_bytes())
            .unwrap();
        inner_trailing.write_all(&valid_zstd).unwrap();
        inner_trailing.write_all(&[0u8]).unwrap();
        inner_trailing.write_all(b"GARBAGE_AFTER_SENTINEL").unwrap();
        let inner_trailing_blob = inner_trailing.finish().unwrap();

        let dst1 = CoreStorage::open_in_memory().unwrap();
        let err1 = dst1.import_replay_day_zstd(&inner_trailing_blob).unwrap_err();
        assert!(matches!(err1, StorageError::InvalidArchiveFormat { .. }));
        assert!(dst1.list_replay_days().unwrap().is_empty());

        // 2. L4: Trailing raw bytes appended AFTER outer Zstd frame must also be rejected!
        let src = CoreStorage::open_in_memory().unwrap();
        src.append_replay_frame(&valid_f).unwrap();
        let mut outer_trailing_blob = src.export_replay_day_zstd("2026-12-02").unwrap();
        outer_trailing_blob.extend_from_slice(b"\xDE\xAD\xBE\xEF");

        let dst2 = CoreStorage::open_in_memory().unwrap();
        assert!(dst2.import_replay_day_zstd(&outer_trailing_blob).is_err());
        assert!(dst2.list_replay_days().unwrap().is_empty());

        // 3. M7: Export exceeding cap fails cleanly with ExportSizeExceeded
        let cap_err = src
            .export_replay_day_zstd_capped("2026-12-02", 32)
            .unwrap_err();
        assert!(matches!(
            cap_err,
            StorageError::ExportSizeExceeded { max_bytes: 32 }
        ));

        // 4. M6: Static dict Zstd import exceeding 10,000 stocks is rejected
        let oversized_entries: Vec<StaticStockDictEntry> = (0..=MAX_STATIC_DICT_IMPORT_STOCKS)
            .map(|i| StaticStockDictEntry {
                code: format!("{:06}", i % 999_999),
                name: "测试".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: String::new(),
                industry_l2: String::new(),
                industry_l3: String::new(),
                concepts: Vec::new(),
                province: String::new(),
                city: String::new(),
                float_mkt_cap_yi: 10.0,
            })
            .collect();
        let oversized_blob = encode_zstd(&oversized_entries, 1).unwrap();
        let err_dict = dst2
            .import_static_dict_zstd(&oversized_blob, "2026-12-02", "08:50:00")
            .unwrap_err();
        assert!(matches!(err_dict, StorageError::InvalidArchiveFormat { .. }));
    }

    #[test]
    fn ths_concepts_table_roundtrip_merges_over_eastmoney_and_tracks_daily_resync() {
        let store = CoreStorage::open_in_memory().unwrap();
        assert!(store.should_resync_ths_concepts_today("2026-12-02").unwrap());

        let base_entries = vec![
            StaticStockDictEntry {
                code: "000158".to_string(),
                name: "常山北明".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "计算机".to_string(),
                industry_l2: "IT服务".to_string(),
                industry_l3: "IT服务Ⅱ".to_string(),
                concepts: vec!["东财旧概念".to_string()],
                province: "河北".to_string(),
                city: "石家庄".to_string(),
                float_mkt_cap_yi: 310.0,
            },
            StaticStockDictEntry {
                code: "300750".to_string(),
                name: "宁德时代".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "电力设备".to_string(),
                industry_l2: "电池".to_string(),
                industry_l3: "锂电池".to_string(),
                concepts: vec!["固态电池".to_string(), "储能".to_string()],
                province: "福建".to_string(),
                city: "宁德".to_string(),
                float_mkt_cap_yi: 9600.0,
            },
        ];

        let initial_status = store
            .save_static_dict(&base_entries, "2026-12-02", "08:50:00")
            .unwrap();
        assert_eq!(initial_status.ths_concept_stock_count, 0);
        assert_eq!(initial_status.ths_concept_last_sync, "");

        let ths_map = HashMap::from([
            (
                "000158".to_string(),
                vec!["华为昇腾".to_string(), "开源鸿蒙".to_string(), "融资融券".to_string()],
            ),
            ("600519".to_string(), vec![]), // empty list should not overwrite/insert
        ]);
        let saved = store
            .save_ths_concepts(&ths_map, "2026-12-02 08:51:30")
            .unwrap();
        assert_eq!(saved, 1);

        let (loaded_ths, last_sync) = store.load_ths_concepts().unwrap();
        assert_eq!(last_sync, "2026-12-02 08:51:30");
        assert_eq!(
            loaded_ths.get("000158").unwrap(),
            &vec![
                "华为昇腾".to_string(),
                "开源鸿蒙".to_string(),
                "融资融券".to_string(),
            ]
        );
        assert!(!loaded_ths.contains_key("600519"));

        assert!(!store.should_resync_ths_concepts_today("2026-12-02").unwrap());
        assert!(store.should_resync_ths_concepts_today("2026-12-03").unwrap());

        let (merged_entries, status) = store.load_static_dict().unwrap();
        assert_eq!(status.ths_concept_stock_count, 1);
        assert_eq!(status.ths_concept_last_sync, "2026-12-02 08:51:30");
        assert_eq!(status.concept_count, 5); // 3 from THS on 000158 + 2 from EM on 300750

        let csbm = merged_entries.iter().find(|e| e.code == "000158").unwrap();
        assert_eq!(
            csbm.concepts,
            vec!["华为昇腾".to_string(), "开源鸿蒙".to_string(), "融资融券".to_string()]
        );
        let catl = merged_entries.iter().find(|e| e.code == "300750").unwrap();
        assert_eq!(catl.concepts, vec!["固态电池".to_string(), "储能".to_string()]);
    }

    #[test]
    fn kv_set_get_delete_roundtrip() {
        let store = CoreStorage::open_in_memory().unwrap();
        store.set_kvs(&[("k1", "v1"), ("k2", "v2"), ("k3", "v3")]).unwrap();
        assert_eq!(store.get_kv("k1").unwrap().as_deref(), Some("v1"));
        store.delete_kv("k1").unwrap();
        assert_eq!(store.get_kv("k1").unwrap(), None);
        assert_eq!(store.get_kv("k2").unwrap().as_deref(), Some("v2"));
        store.delete_kvs(&["k2", "k3"]).unwrap();
        assert_eq!(store.get_kv("k2").unwrap(), None);
        assert_eq!(store.get_kv("k3").unwrap(), None);
    }
}
