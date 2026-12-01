//! SQLite WAL persistence (`CoreStorage`), MsgPack + Zstd static gene dictionary
//! bulk import/export, 90-day `DailyStockHistoryRecord` store, and Zstd Time-Machine
//! `RadarFrame` archive (`<= ts_ms` sub-millisecond playback & retention pruning).

use std::collections::HashSet;
use std::io::Read;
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

/// Maximum decompressed payload size for a single stored item (`32 MiB`).
const MAX_SINGLE_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum decompressed payload size for bulk day/dictionary archive imports (`256 MiB`).
const MAX_BULK_DECOMPRESSED_BYTES: usize = 256 * 1024 * 1024;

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
    pub fn save_static_dict(
        &self,
        entries: &[StaticStockDictEntry],
        date: &str,
        time: &str,
    ) -> StorageResult<StaticDictStatus> {
        let mut encoded_rows: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
        let mut industries = HashSet::new();
        let mut concepts = HashSet::new();

        for entry in entries {
            let mut normalized = entry.clone();
            normalized.code = normalize_stock_code(&entry.code).to_string();
            if normalized.code.is_empty() {
                continue;
            }
            if !normalized.industry_l3.trim().is_empty() {
                industries.insert(normalized.industry_l3.trim().to_string());
            }
            for c in &normalized.concepts {
                if !c.trim().is_empty() {
                    concepts.insert(c.trim().to_string());
                }
            }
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
        })
    }

    /// Loads all `StaticStockDictEntry` rows and returns `(entries, StaticDictStatus)`.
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
        drop(stmt);
        drop(conn);

        let mut entries = Vec::with_capacity(blobs.len());
        let mut industries = HashSet::new();
        let mut concepts = HashSet::new();

        for blob in &blobs {
            let entry: StaticStockDictEntry =
                decode_zstd(blob, MAX_SINGLE_DECOMPRESSED_BYTES)?;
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
        };

        Ok((entries, status))
    }

    /// Exports the entire static stock dictionary as a single Zstd-compressed MsgPack blob
    /// for residential-IP desktop sync upload to `piranha-server`.
    pub fn export_static_dict_zstd(&self) -> StorageResult<Vec<u8>> {
        let (entries, _) = self.load_static_dict()?;
        encode_zstd(&entries, DEFAULT_ZSTD_LEVEL)
    }

    /// Imports a Zstd-compressed MsgPack `Vec<StaticStockDictEntry>` blob and updates sync timestamps.
    pub fn import_static_dict_zstd(
        &self,
        zstd_blob: &[u8],
        date: &str,
        time: &str,
    ) -> StorageResult<usize> {
        let entries: Vec<StaticStockDictEntry> =
            decode_zstd(zstd_blob, MAX_BULK_DECOMPRESSED_BYTES)?;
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

    /// Exports an entire trading day's `RadarFrame` sequence (chronological `ts_ms ASC`) as a single Zstd-compressed MsgPack blob.
    pub fn export_replay_day_zstd(&self, trading_date: &str) -> StorageResult<Vec<u8>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT frame_zstd FROM replay_frames
             WHERE trading_date = ?1
             ORDER BY ts_ms ASC;",
        )?;
        let blobs: Vec<Vec<u8>> = stmt
            .query_map(params![trading_date.trim()], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);

        let mut frames: Vec<RadarFrame> = Vec::with_capacity(blobs.len());
        for blob in &blobs {
            frames.push(decode_zstd(blob, MAX_SINGLE_DECOMPRESSED_BYTES)?);
        }
        encode_zstd(&frames, DEFAULT_ZSTD_LEVEL)
    }

    /// Imports an exported trading-day Zstd archive blob back into `replay_frames`, returning frame count.
    pub fn import_replay_day_zstd(&self, zstd_blob: &[u8]) -> StorageResult<usize> {
        let frames: Vec<RadarFrame> = decode_zstd(zstd_blob, MAX_BULK_DECOMPRESSED_BYTES)?;
        let mut encoded = Vec::with_capacity(frames.len());
        for f in &frames {
            encoded.push((
                f.trading_date.trim().to_string(),
                f.ts_ms,
                encode_zstd(f, DEFAULT_ZSTD_LEVEL)?,
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO replay_frames (trading_date, ts_ms, frame_zstd) VALUES (?1, ?2, ?3);",
            )?;
            for (date, ts_ms, blob) in &encoded {
                stmt.execute(params![date, ts_ms, blob])?;
            }
        }
        tx.commit()?;
        Ok(encoded.len())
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

fn encode_zstd<T: Serialize + ?Sized>(val: &T, level: i32) -> StorageResult<Vec<u8>> {
    let msgpack = rmp_serde::to_vec_named(val)?;
    let compressed = zstd::encode_all(msgpack.as_slice(), level)?;
    Ok(compressed)
}

fn decode_zstd<T: DeserializeOwned>(zstd_blob: &[u8], max_bytes: usize) -> StorageResult<T> {
    let decoder = zstd::Decoder::new(zstd_blob)?;
    let limit = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    decoder.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(StorageError::DecompressedSizeExceeded { max_bytes });
    }
    Ok(rmp_serde::from_slice(&buf)?)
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
}
