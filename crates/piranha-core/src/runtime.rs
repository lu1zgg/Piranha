//! `CoreEngineRuntime`: Shared thread-safe orchestrator powering both `piranha-server`
//! (Linux cloud daemon) and `piranha-desktop` (embedded local / failover engine).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use piranha_proto::{
    AdminCommand, AdminOverview, AdminResponse, AuditLogEntry, EngineSourceBadge, EngineWorkMode,
    RadarFrame, SealWithdrawAlert, SessionClientInfo, StaticDictStatus, StaticStockDictEntry,
    StockInspectorDetail, StockTickSnapshot, StrategyConfig, TelegraphItem,
};
use tokio::sync::{broadcast, watch};

use crate::aggregator::{IntradayPoolMeta, MarketAggregator};
use crate::calendar::{format_shanghai_date, format_shanghai_time, TradingCalendar};
use crate::dictionary::{normalize_stock_code, StockDictionary};
use crate::gene_memory::{DailyStockHistoryRecord, GeneMemoryEngine, MAX_GENE_MEMORY_DAYS};
use crate::providers::{
    builtin_seed_dictionary, merge_single_pool_meta, sync_and_persist_ths_concepts, ProviderCoordinator,
    ThsConceptSyncOutcome,
};
use crate::ring_buffer::{SealAlertConfig, TickRingBuffer};
use crate::storage::{CoreStorage, StorageError, MAX_STATIC_DICT_IMPORT_STOCKS};

const MAX_RECENT_ALERTS: usize = 64;
const MAX_RECENT_TELEGRAPHS: usize = 64;
const MAX_AUDIT_LOGS: usize = 200;
const FRAME_BROADCAST_CAPACITY: usize = 64;

/// Hard upper bound on tracked `TickRingBuffer` instances for unsolicited symbols outside the
/// approved static stock dictionary, preventing unbounded memory growth from malformed feeds.
pub const MAX_TRACKED_BUFFERS: usize = 6_500;

/// Maximum character length for any sanitized operational or security audit log message.
pub const MAX_AUDIT_MESSAGE_CHARS: usize = 256;

struct EngineState {
    dict: StockDictionary,
    dict_status: StaticDictStatus,
    buffers: HashMap<String, TickRingBuffer>,
    pool_meta: HashMap<String, IntradayPoolMeta>,
    gene_memory: GeneMemoryEngine,
    aggregator: MarketAggregator,
    strategy: StrategyConfig,
    calendar: TradingCalendar,
    ths_cookie: Option<String>,
    work_mode: EngineWorkMode,
    source_badge: EngineSourceBadge,
    recent_alerts: VecDeque<SealWithdrawAlert>,
    recent_telegraphs: VecDeque<TelegraphItem>,
    recent_logs: VecDeque<AuditLogEntry>,
    last_archived_sec: i64,
    last_postmarket_date: String,
    pool_trading_date: String,
}

/// Shared asynchronous quant engine runtime orchestrating providers, ring buffers,
/// 6-dimensional aggregation, Time-Machine archiving, and Admin RPC execution.
#[derive(Clone)]
pub struct CoreEngineRuntime {
    storage: Arc<CoreStorage>,
    coordinator: Arc<ProviderCoordinator>,
    state: Arc<RwLock<EngineState>>,
    frame_tx: broadcast::Sender<RadarFrame>,
    latest_tx: Arc<watch::Sender<Option<RadarFrame>>>,
    latest_rx: watch::Receiver<Option<RadarFrame>>,
    shutdown_tx: Arc<watch::Sender<bool>>,
    started_at: Instant,
    /// Single-flight guard: a full THS concept sync walks every listed stock (minutes), so at most one runs.
    ths_sync_inflight: Arc<AtomicBool>,
}

#[inline]
fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

impl CoreEngineRuntime {
    /// Starts `CoreEngineRuntime` with live upstream providers, performing an immediate
    /// cold-start snapshot + pool sweep before launching the background Tokio polling loop.
    pub async fn start(storage: Arc<CoreStorage>, source_badge: EngineSourceBadge) -> Result<Self, StorageError> {
        Self::start_with_coordinator(storage, Arc::new(ProviderCoordinator::new()), source_badge, true).await
    }

    /// Starts `CoreEngineRuntime` with a custom `ProviderCoordinator` and optional background loop.
    pub async fn start_with_coordinator(
        storage: Arc<CoreStorage>,
        coordinator: Arc<ProviderCoordinator>,
        source_badge: EngineSourceBadge,
        spawn_background: bool,
    ) -> Result<Self, StorageError> {
        let runtime = Self::initialize_from_storage(storage, coordinator, source_badge)?;
        runtime.perform_cold_start_pull().await;
        if spawn_background {
            runtime.spawn_background_loop();
        }
        Ok(runtime)
    }

    /// Initializes `CoreEngineRuntime` synchronously from `CoreStorage` without network I/O.
    pub fn initialize_from_storage(
        storage: Arc<CoreStorage>,
        coordinator: Arc<ProviderCoordinator>,
        source_badge: EngineSourceBadge,
    ) -> Result<Self, StorageError> {
        let strategy = storage.load_strategy_config()?;
        let ths_cookie = storage.load_ths_cookie()?;
        let (mut entries, mut dict_status) = storage.load_static_dict()?;

        let init_ts = now_epoch_ms();
        if entries.is_empty() {
            let seeds = builtin_seed_dictionary();
            dict_status = storage.save_static_dict(&seeds, "seed-builtin", &format_shanghai_time(init_ts))?;
            entries = seeds;
        }

        let mut dict = StockDictionary::with_strategy(&strategy);
        // R2: Enforce global MAX_TRACKED_BUFFERS ceiling across startup dictionary & buffer creation!
        for entry in entries.into_iter().take(MAX_TRACKED_BUFFERS) {
            dict.upsert_static_entry(entry);
        }

        let history_records = storage.load_recent_daily_history(MAX_GENE_MEMORY_DAYS)?;
        let mut gene_memory = GeneMemoryEngine::from_records(history_records);
        let seal_cfg = SealAlertConfig::from_strategy(&strategy);

        let mut buffers: HashMap<String, TickRingBuffer> =
            HashMap::with_capacity(dict.len().min(MAX_TRACKED_BUFFERS));
        for (code, profile) in dict.iter() {
            if buffers.len() >= MAX_TRACKED_BUFFERS {
                break;
            }
            gene_memory.set_stock_board(code, profile.board);
            let mut buf = TickRingBuffer::from_profile(profile);
            buf.update_seal_config(seal_cfg);
            buf.set_prev_was_weak(gene_memory.yesterday_cohort().is_prev_was_weak(code));
            buffers.insert(code.clone(), buf);
        }

        let calendar = TradingCalendar::from_strategy(&strategy);
        let mut recent_logs = VecDeque::with_capacity(MAX_AUDIT_LOGS);
        push_audit_log(
            &mut recent_logs,
            init_ts,
            "INFO",
            format!("引擎初始化完成：静态基因库 {} 只标的，历史记忆 {} 只标的", dict.len(), gene_memory.stock_count()),
        );

        let (frame_tx, _) = broadcast::channel(FRAME_BROADCAST_CAPACITY);
        let (latest_tx, latest_rx) = watch::channel(None);
        let (shutdown_tx, _) = watch::channel(false);

        Ok(Self {
            storage,
            coordinator,
            state: Arc::new(RwLock::new(EngineState {
                dict, dict_status, buffers, pool_meta: HashMap::new(), gene_memory,
                aggregator: MarketAggregator::new(), strategy, calendar, ths_cookie,
                work_mode: EngineWorkMode::Auto, source_badge,
                recent_alerts: VecDeque::with_capacity(MAX_RECENT_ALERTS),
                recent_telegraphs: VecDeque::with_capacity(MAX_RECENT_TELEGRAPHS),
                recent_logs, last_archived_sec: i64::MIN, last_postmarket_date: String::new(),
                pool_trading_date: String::new(),
            })),
            frame_tx,
            latest_tx: Arc::new(latest_tx),
            latest_rx,
            shutdown_tx: Arc::new(shutdown_tx),
            started_at: Instant::now(),
            ths_sync_inflight: Arc::new(AtomicBool::new(false)),
        })
    }

    fn read_state(&self) -> RwLockReadGuard<'_, EngineState> {
        match self.state.read() { Ok(g) => g, Err(p) => p.into_inner() }
    }
    fn write_state(&self) -> RwLockWriteGuard<'_, EngineState> {
        match self.state.write() { Ok(g) => g, Err(p) => p.into_inner() }
    }

    pub fn shutdown(&self) { let _ = self.shutdown_tx.send(true); }
    pub fn subscribe_frames(&self) -> broadcast::Receiver<RadarFrame> { self.frame_tx.subscribe() }
    pub fn watch_frames(&self) -> watch::Receiver<Option<RadarFrame>> { self.latest_rx.clone() }
    pub fn latest_frame(&self) -> Option<RadarFrame> { self.latest_rx.borrow().clone() }
    pub fn set_source_badge(&self, badge: EngineSourceBadge) { self.write_state().source_badge = badge; }
    pub fn storage(&self) -> &Arc<CoreStorage> { &self.storage }
    pub fn coordinator(&self) -> &Arc<ProviderCoordinator> { &self.coordinator }

    pub fn log_audit(&self, level: &str, message: impl Into<String>) {
        let mut guard = self.write_state();
        push_audit_log(&mut guard.recent_logs, now_epoch_ms(), level, message.into());
    }

    pub fn inspect_stock(&self, code: &str) -> Option<StockInspectorDetail> {
        let g = self.read_state();
        MarketAggregator::build_stock_inspector_detail_with_index(
            code,
            &g.dict,
            &g.buffers,
            &g.pool_meta,
            &g.gene_memory,
            g.aggregator.intraday_index_change_pct(),
        )
    }

    pub fn query_time_machine(&self, trading_date: &str, ts_ms: i64) -> Option<RadarFrame> {
        self.storage.query_replay_frame_at(trading_date, ts_ms).ok().flatten()
    }

    pub fn export_static_dict_zstd(&self) -> Result<Vec<u8>, String> {
        self.storage.export_static_dict_zstd().map_err(|e| e.to_string())
    }

    pub fn import_static_dict_zstd(&self, blob: &[u8]) -> Result<usize, String> {
        let now_ms = now_epoch_ms();
        let count = self.storage
            .import_static_dict_zstd(blob, &format_shanghai_date(now_ms), &format_shanghai_time(now_ms))
            .map_err(|e| e.to_string())?;
        let (entries, status) = self.storage.load_static_dict().map_err(|e| e.to_string())?;
        self.apply_static_entries(&entries, status, now_ms);
        Ok(count)
    }

    /// Imports residential-IP static stock dictionary entries directly into SQLite + live memory.
    pub fn import_static_dict_entries(
        &self,
        sync_date: &str,
        entries: &[StaticStockDictEntry],
    ) -> Result<usize, String> {
        if entries.len() > MAX_STATIC_DICT_IMPORT_STOCKS {
            return Err(format!(
                "上传的静态基因字典超出上限（最多允许 {MAX_STATIC_DICT_IMPORT_STOCKS} 只标的）"
            ));
        }
        let has_valid = entries.iter().any(|e| {
            let norm = normalize_stock_code(&e.code);
            norm.len() == 6 && norm.bytes().all(|b| b.is_ascii_digit())
        });
        if !has_valid {
            return Err("上传的静态基因字典不包含有效股票代码".to_string());
        }
        let now_ms = now_epoch_ms();
        let date_str = if sync_date.trim().is_empty() {
            format_shanghai_date(now_ms)
        } else {
            sync_date.trim().to_string()
        };
        let status = self
            .storage
            .save_static_dict(entries, &date_str, &format_shanghai_time(now_ms))
            .map_err(|e| e.to_string())?;
        let count = status.stock_count as usize;
        let (loaded, fresh_status) = self.storage.load_static_dict().map_err(|e| e.to_string())?;
        self.apply_static_entries(&loaded, fresh_status, now_ms);
        Ok(count)
    }

    /// Deterministic tick/pool/telegraph ingestion step that updates ring buffers, builds a new
    /// `RadarFrame`, broadcasts it to subscribers, and records 1-second Time-Machine snapshots.
    pub fn ingest_market_batch(
        &self,
        ticks: &[StockTickSnapshot],
        float_caps_yi: Option<&HashMap<String, f32>>,
        pool_updates: Option<HashMap<String, IntradayPoolMeta>>,
        telegraph_updates: Option<Vec<TelegraphItem>>,
        now_ts_ms: i64,
    ) -> RadarFrame {
        let (frame, should_archive) = {
            let mut guard = self.write_state();
            let current_date = format_shanghai_date(now_ts_ms);
            if !guard.pool_trading_date.is_empty() && current_date > guard.pool_trading_date {
                let stale_codes: Vec<String> = guard.pool_meta.keys().cloned().collect();
                for c in stale_codes {
                    guard.dict.bind_intraday_reasons_plus(&c, "");
                }
                guard.pool_meta.clear();
            }
            if guard.pool_trading_date.is_empty() || current_date > guard.pool_trading_date {
                guard.pool_trading_date = current_date;
            }

            if let Some(caps) = float_caps_yi {
                for (code, &cap_yi) in caps {
                    if cap_yi.is_finite() && cap_yi > 0.0 && cap_yi < 1e8 {
                        if let Some(prof) = guard.dict.get_mut(code) { prof.float_mkt_cap_yi = cap_yi; }
                        if let Some(buf) = guard.buffers.get_mut(normalize_stock_code(code)) { buf.set_float_mkt_cap_yi(cap_yi); }
                    }
                }
            }
            if let Some(pools) = pool_updates {
                for (raw_code, mut meta) in pools {
                    let norm = normalize_stock_code(&raw_code).to_string();
                    if !norm.is_empty() {
                        meta.code = norm.clone();
                        let merged = if let Some(existing) = guard.pool_meta.remove(&norm) {
                            if meta.reasons.len() > existing.reasons.len() {
                                merge_single_pool_meta(meta, &existing)
                            } else {
                                merge_single_pool_meta(existing, &meta)
                            }
                        } else {
                            meta
                        };
                        if !merged.reasons.is_empty() {
                            guard.dict.bind_intraday_reasons_plus(&norm, &merged.reasons.join("+"));
                        }
                        guard.pool_meta.insert(norm, merged);
                    }
                }
            }
            let seal_cfg = SealAlertConfig::from_strategy(&guard.strategy);
            for tick in ticks {
                let norm = normalize_stock_code(&tick.code).to_string();
                if norm.len() != 6 || !norm.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if tick.prev_close_cents > 0 {
                    let _ = guard.dict.set_prev_close_cents(&norm, tick.prev_close_cents);
                }
                if !guard.buffers.contains_key(&norm) {
                    // R2: Unconditional global buffer ceiling across ALL tick ingestion paths!
                    if guard.buffers.len() >= MAX_TRACKED_BUFFERS {
                        continue;
                    }
                    let mut buf = guard.dict.get(&norm).map_or_else(
                        || {
                            TickRingBuffer::new(
                                norm.clone(),
                                tick.name.clone(),
                                tick.board,
                                tick.is_st,
                                tick.prev_close_cents,
                                0.0,
                            )
                        },
                        TickRingBuffer::from_profile,
                    );
                    buf.update_seal_config(seal_cfg);
                    buf.set_prev_was_weak(guard.gene_memory.yesterday_cohort().is_prev_was_weak(&norm));
                    guard.buffers.insert(norm.clone(), buf);
                }
                if let Some(buf) = guard.buffers.get_mut(&norm) {
                    if let Some(alert) = buf.push_tick(tick) {
                        guard.recent_alerts.push_front(alert);
                        while guard.recent_alerts.len() > MAX_RECENT_ALERTS {
                            guard.recent_alerts.pop_back();
                        }
                    }
                }
            }
            if let Some(items) = telegraph_updates {
                for item in items.into_iter().rev() {
                    if !guard.recent_telegraphs.iter().any(|t| t.id == item.id) { guard.recent_telegraphs.push_front(item); }
                }
                while guard.recent_telegraphs.len() > MAX_RECENT_TELEGRAPHS { guard.recent_telegraphs.pop_back(); }
            }

            let tele_vec: Vec<TelegraphItem> = guard.recent_telegraphs.iter().cloned().collect();
            let alert_vec: Vec<SealWithdrawAlert> = guard.recent_alerts.iter().cloned().collect();
            let (badge, strategy_clone) = (guard.source_badge.clone(), guard.strategy.clone());
            let EngineState { ref dict, ref buffers, ref pool_meta, ref gene_memory, ref mut aggregator, .. } = *guard;
            let built = aggregator.build_frame(dict, buffers, pool_meta, gene_memory, &strategy_clone, &tele_vec, &alert_vec, badge, now_ts_ms);
            let sec = now_ts_ms.div_euclid(1_000);
            let archive_now = !ticks.is_empty() && sec != guard.last_archived_sec;
            if archive_now { guard.last_archived_sec = sec; }
            (built, archive_now)
        };
        if should_archive { let _ = self.storage.append_replay_frame(&frame); }
        let _ = self.frame_tx.send(frame.clone());
        let _ = self.latest_tx.send(Some(frame.clone()));
        frame
    }

    fn apply_static_entries(&self, entries: &[StaticStockDictEntry], status: StaticDictStatus, now_ms: i64) {
        let mut guard = self.write_state();
        let seal_cfg = SealAlertConfig::from_strategy(&guard.strategy);
        // R2: Replace dictionary atomically, enforce global MAX_TRACKED_BUFFERS ceiling, and prune
        // obsolete buffers so repeated disjoint static syncs / uploads can NEVER grow RAM unboundedly.
        let mut fresh_dict = StockDictionary::with_strategy(&guard.strategy);
        let mut fresh_buffers: HashMap<String, TickRingBuffer> =
            HashMap::with_capacity(entries.len().min(MAX_TRACKED_BUFFERS));

        for entry in entries.iter().take(MAX_TRACKED_BUFFERS).cloned() {
            let norm = normalize_stock_code(&entry.code);
            if norm.len() != 6 || !norm.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if fresh_buffers.len() >= MAX_TRACKED_BUFFERS {
                break;
            }
            let prof = fresh_dict.upsert_static_entry(entry).clone();
            guard.gene_memory.set_stock_board(&prof.code, prof.board);
            if let Some(mut existing_buf) = guard.buffers.remove(&prof.code) {
                existing_buf.set_float_mkt_cap_yi(prof.float_mkt_cap_yi);
                existing_buf.update_seal_config(seal_cfg);
                fresh_buffers.insert(prof.code.clone(), existing_buf);
            } else {
                let mut buf = TickRingBuffer::from_profile(&prof);
                buf.update_seal_config(seal_cfg);
                buf.set_prev_was_weak(
                    guard
                        .gene_memory
                        .yesterday_cohort()
                        .is_prev_was_weak(&prof.code),
                );
                fresh_buffers.insert(prof.code.clone(), buf);
            }
        }

        // Re-bind intraday reasons for active pool stocks still present in the replaced dictionary.
        let active_pool_reasons: Vec<(String, String)> = guard
            .pool_meta
            .iter()
            .filter(|(c, m)| fresh_dict.get(c).is_some() && !m.reasons.is_empty())
            .map(|(c, m)| (c.clone(), m.reasons.join("+")))
            .collect();
        for (code, plus_reasons) in active_pool_reasons {
            fresh_dict.bind_intraday_reasons_plus(&code, &plus_reasons);
        }

        guard.dict = fresh_dict;
        guard.buffers = fresh_buffers;
        guard.dict_status = status;
        let dict_len = guard.dict.len();
        push_audit_log(
            &mut guard.recent_logs,
            now_ms,
            "INFO",
            format!("静态基因库已更新（覆盖裁剪），当前共 {dict_len} 只标的"),
        );
    }

    fn snapshot_codes_and_names(&self) -> (Vec<String>, HashMap<String, String>, Option<String>) {
        let guard = self.read_state();
        let mut codes: Vec<String> = guard.dict.iter().map(|(c, _)| c.clone()).collect();
        let names: HashMap<String, String> = guard.dict.iter().map(|(c, p)| (c.clone(), p.name.clone())).collect();
        codes.sort_unstable();
        (codes, names, guard.ths_cookie.clone())
    }

    /// Performs one initial snapshot + pool + telegraph fetch regardless of clock hour.
    pub async fn perform_cold_start_pull(&self) {
        self.perform_cold_start_pull_at(now_epoch_ms()).await;
    }

    /// Performs a snapshot + pool + telegraph fetch stamped at `now_ms`.
    pub async fn perform_cold_start_pull_at(&self, now_ms: i64) {
        let (codes, names, cookie) = self.snapshot_codes_and_names();
        let (quote_res, pool_res, tele_res) = tokio::join!(
            self.coordinator.fetch_quotes(&codes, Some(&names), now_ms),
            self.coordinator.fetch_pools(cookie.as_deref(), now_ms),
            self.coordinator.fetch_telegraphs(now_ms),
        );
        let (ticks, caps) = match quote_res {
            Ok(batch) => (batch.ticks, Some(batch.float_caps_yi)),
            Err(e) => {
                self.log_audit("WARN", format!("冷启动快照拉取降级（离线或休市）: {e}"));
                (Vec::new(), None)
            }
        };
        let _ = self.ingest_market_batch(&ticks, caps.as_ref(), pool_res.ok(), tele_res.ok(), now_ms);
    }

    /// Executes one scheduled background polling step (`500ms` quotes, `2000ms` pools,
    /// `3000ms` telegraphs, `08:50` sync, `15:05` archive), honoring `ForceSleep` before any I/O.
    pub async fn execute_background_tick(&self, tick_counter: u64, now_ms: i64) {
        let (work_mode, active, need_pre, need_post, ths_cookie) = {
            let g = self.read_state();
            (
                g.work_mode,
                g.calendar.is_active_at(now_ms, g.work_mode),
                g.calendar.should_trigger_premarket_sync(now_ms, &g.dict_status.last_sync_date),
                g.calendar.should_trigger_postmarket_archive(now_ms, &g.last_postmarket_date),
                g.ths_cookie.clone(),
            )
        };
        if work_mode == EngineWorkMode::ForceSleep {
            return;
        }
        if need_pre {
            let _ = self.sync_static_dictionary_now(now_ms).await;
        }
        if need_pre || tick_counter == 1 {
            // Non-forced: the storage daily guard makes this a no-op once today's THS sync exists.
            self.spawn_ths_concept_sync(false);
        }
        if need_post {
            self.archive_postmarket_daily_history(now_ms);
        }
        if !active {
            return;
        }

        let (codes, names, _) = self.snapshot_codes_and_names();
        let do_pools = tick_counter % 4 == 0;
        let do_teles = tick_counter % 6 == 0 && self.coordinator.is_telegraph_enabled();

        let quote_fut = self.coordinator.fetch_quotes(&codes, Some(&names), now_ms);
        let pool_fut = async {
            if do_pools {
                self.coordinator.fetch_pools(ths_cookie.as_deref(), now_ms).await.ok()
            } else {
                None
            }
        };
        let tele_fut = async {
            if do_teles {
                self.coordinator.fetch_telegraphs(now_ms).await.ok()
            } else {
                None
            }
        };

        let (quote_res, pool_opt, tele_opt) = tokio::join!(quote_fut, pool_fut, tele_fut);
        if let Ok(batch) = quote_res {
            let _ = self.ingest_market_batch(&batch.ticks, Some(&batch.float_caps_yi), pool_opt, tele_opt, now_ms);
        } else if pool_opt.is_some() || tele_opt.is_some() {
            let _ = self.ingest_market_batch(&[], None, pool_opt, tele_opt, now_ms);
        }
    }

    fn spawn_background_loop(&self) {
        let rt = self.clone();
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut tick_counter: u64 = 0;

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() { break; }
                    }
                    _ = ticker.tick() => {
                        tick_counter = tick_counter.wrapping_add(1);
                        rt.execute_background_tick(tick_counter, now_epoch_ms()).await;
                    }
                }
            }
        });
    }

    /// Spawns a background THS concept sync (single-flight). Used by the embedded desktop engine and the
    /// cloud server alike, so both modes refresh 同花顺 concepts without blocking the 500 ms tick loop.
    pub fn spawn_ths_concept_sync(&self, force: bool) {
        let rt = self.clone();
        tokio::spawn(async move { rt.sync_ths_concepts_now(force).await });
    }

    /// Runs one THS concept sync if none is in flight, then hot-applies the merged dictionary.
    pub async fn sync_ths_concepts_now(&self, force: bool) {
        if self.ths_sync_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        struct Release(Arc<AtomicBool>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _release = Release(Arc::clone(&self.ths_sync_inflight));

        let cookie = self.storage.load_ths_cookie().ok().flatten();
        let now_ms = now_epoch_ms();
        match sync_and_persist_ths_concepts(&self.coordinator, &self.storage, cookie.as_deref(), now_ms, force).await {
            Ok(ThsConceptSyncOutcome::Synced { updated_stocks, sync_date, entries }) => {
                let rt_apply = self.clone();
                match tokio::task::spawn_blocking(move || rt_apply.import_static_dict_entries(&sync_date, &entries)).await {
                    Ok(Ok(_)) => self.log_audit("INFO", format!("同花顺概念基因库同步完成：覆盖 {updated_stocks} 只标的")),
                    Ok(Err(err)) => self.log_audit("WARN", format!("同花顺概念基因库热更新失败: {err}")),
                    Err(_) => self.log_audit("WARN", "同花顺概念基因库导入工作线程异常"),
                }
            }
            Ok(ThsConceptSyncOutcome::AbortedKeepExisting { reason }) => {
                self.log_audit("WARN", format!("同花顺概念同步已中止（保留现有缓存）: {reason}"));
            }
            Ok(
                ThsConceptSyncOutcome::SkippedAlreadySyncedToday
                | ThsConceptSyncOutcome::NoStocks
                | ThsConceptSyncOutcome::EmptyNoChange,
            ) => {}
            Err(err) => self.log_audit("WARN", format!("同花顺概念同步异常: {err}")),
        }
    }

    async fn sync_static_dictionary_now(&self, now_ms: i64) -> Result<usize, String> {
        let cookie = self.read_state().ths_cookie.clone();
        let entries = self.coordinator.fetch_static_dict(cookie.as_deref(), now_ms).await.map_err(|e| e.to_string())?;
        let status = self
            .storage
            .save_static_dict(&entries, &format_shanghai_date(now_ms), &format_shanghai_time(now_ms))
            .map_err(|e| e.to_string())?;
        let count = entries.len();
        self.apply_static_entries(&entries, status, now_ms);
        Ok(count)
    }

    fn archive_postmarket_daily_history(&self, now_ms: i64) {
        let today = format_shanghai_date(now_ms);
        let (records, retention_days) = {
            let mut guard = self.write_state();
            if guard.last_postmarket_date == today { return; }
            guard.last_postmarket_date = today.clone();

            let mut out = Vec::new();
            for (code, buf) in &guard.buffers {
                let Some(slot) = buf.latest_slot() else { continue };
                if slot.last_cents == 0 || buf.prev_close_cents() == 0 { continue; }
                let seal = buf.seal_metrics();
                let meta = guard.pool_meta.get(code);
                out.push(DailyStockHistoryRecord {
                    trading_date: today.clone(), code: code.clone(),
                    prev_close_cents: buf.prev_close_cents(), open_cents: buf.open_cents(),
                    high_cents: buf.intraday_high_cents(), close_cents: slot.last_cents,
                    index_change_pct: 0.0,
                    touched_limit_up: buf.ever_touched_limit_up() || meta.map_or(false, |m| m.ever_touched_limit_up),
                    closed_limit_up: seal.is_sealed,
                    continuous_boards: if seal.is_sealed { meta.map_or(1, |m| m.continuous_boards.max(1)) } else { 0 },
                    first_seal_ts_ms: seal.first_seal_ts_ms, was_sector_first_dragon: false,
                });
            }
            guard.gene_memory.ingest_records(out.clone());
            let written = out.len();
            push_audit_log(&mut guard.recent_logs, now_ms, "INFO", format!("15:05 盘后基因归档完成：共写入 {written} 条记录"));
            (out, guard.strategy.replay_retention_days)
        };
        if !records.is_empty() { let _ = self.storage.save_daily_history_batch(&records); }
        let _ = self.storage.prune_old_replay_days(retention_days);
    }

    /// Executes an administrative RPC command from the Server Admin Console (`F4`) or Tauri IPC.
    pub async fn execute_admin_command(&self, cmd: AdminCommand, sessions: Vec<SessionClientInfo>) -> AdminResponse {
        let now_ms = now_epoch_ms();
        match cmd {
            AdminCommand::GetOverview => {
                let providers = self.coordinator.health_snapshot();
                let telegraph_enabled = self.coordinator.is_telegraph_enabled();
                let replay_days = self.storage.list_replay_days().unwrap_or_default();
                let (cpu_usage_pct, mem_used_mb, mem_total_mb, disk_free_gb) = sample_host_metrics();
                let guard = self.read_state();
                AdminResponse::Overview(AdminOverview {
                    cpu_usage_pct, mem_used_mb, mem_total_mb, disk_free_gb,
                    uptime_secs: self.started_at.elapsed().as_secs(),
                    session_phase: guard.calendar.session_phase(now_ms).label_zh().to_string(),
                    engine_work_mode: guard.work_mode, telegraph_enabled, sessions, providers,
                    dict_status: guard.dict_status.clone(), replay_days,
                    strategy: guard.strategy.clone(),
                    recent_logs: guard.recent_logs.iter().cloned().collect(),
                })
            }
            AdminCommand::SetEngineWorkMode { mode } => {
                self.write_state().work_mode = mode;
                self.log_audit("INFO", format!("切换引擎运行模式为: {}", mode.label_zh()));
                AdminResponse::Ok { message: format!("引擎模式已切换为 {}", mode.label_zh()) }
            }
            AdminCommand::RunProviderSpeedtest => {
                let cookie = self.read_state().ths_cookie.clone();
                let results = self.coordinator.run_speedtest(cookie.as_deref(), now_ms).await;
                let ok_cnt = results.iter().filter(|p| p.healthy).count();
                self.log_audit("INFO", format!("全节点测速完成：{ok_cnt}/{} 个数据源健康", results.len()));
                AdminResponse::Ok { message: format!("测速完成：{ok_cnt}/{} 个节点可用", results.len()) }
            }
            AdminCommand::SwitchPrimaryProvider { category, provider_id } => match self.coordinator.switch_primary(&category, &provider_id) {
                Ok(()) => {
                    self.log_audit("INFO", format!("手动切换 `{category}` 主数据源为 `{provider_id}`"));
                    AdminResponse::Ok { message: format!("已切换 `{category}` 主源至 `{provider_id}`") }
                }
                Err(e) => AdminResponse::Err { message: e.to_string() },
            },
            AdminCommand::SetTelegraphEnabled { enabled } => {
                self.coordinator.set_telegraph_enabled(enabled);
                let label = if enabled { "开启" } else { "关闭" };
                self.log_audit("INFO", format!("7×24 电报流已{label}"));
                AdminResponse::Ok { message: format!("7×24 电报流已{label}") }
            }
            AdminCommand::TriggerStaticSync => match self.sync_static_dictionary_now(now_ms).await {
                Ok(count) => {
                    self.spawn_ths_concept_sync(true);
                    AdminResponse::Ok { message: format!("静态基因库同步成功，共更新 {count} 只标的") }
                }
                Err(err) => {
                    self.log_audit("WARN", format!("手动触发静态同步失败: {err}"));
                    AdminResponse::Err { message: format!("静态基因库同步失败: {err}") }
                }
            },
            AdminCommand::UpdateThsCookie { cookie } => {
                if let Err(e) = self.storage.save_ths_cookie(&cookie) { return AdminResponse::Err { message: e.to_string() }; }
                let configured = !cookie.trim().is_empty();
                let mut guard = self.write_state();
                guard.ths_cookie = configured.then(|| cookie.trim().to_string());
                guard.dict_status.ths_cookie_configured = configured;
                guard.dict_status.ths_cookie_valid = configured;
                push_audit_log(&mut guard.recent_logs, now_ms, "INFO", "已更新同花顺 Cookie 配置".into());
                AdminResponse::Ok { message: "同花顺 Cookie 配置已保存".to_string() }
            }
            AdminCommand::UpdateStrategyConfig(cfg) => {
                if let Err(e) = self.storage.save_strategy_config(&cfg) { return AdminResponse::Err { message: e.to_string() }; }
                let _ = self.storage.prune_old_replay_days(cfg.replay_retention_days);
                {
                    let mut guard = self.write_state();
                    guard.dict.update_stopwords(&cfg.stopwords);
                    guard.calendar.update_holidays(cfg.holiday_dates.iter().cloned());
                    let seal_cfg = SealAlertConfig::from_strategy(&cfg);
                    for buf in guard.buffers.values_mut() { buf.update_seal_config(seal_cfg); }
                    guard.strategy = cfg;
                    push_audit_log(&mut guard.recent_logs, now_ms, "INFO", "已热更新量化阈值、停用词与节假日配置".into());
                }
                let _ = self.ingest_market_batch(&[], None, None, None, now_ms);
                AdminResponse::Ok { message: "量化策略与停用词已热更新生效".to_string() }
            }
            AdminCommand::DeleteReplayDay { trading_date } => match self.storage.delete_replay_day(&trading_date) {
                Ok(deleted) => {
                    self.log_audit("INFO", format!("删除历史回放日 {trading_date}（{deleted} 帧）"));
                    AdminResponse::Ok { message: format!("已删除 {trading_date} 回放归档（{deleted} 帧）") }
                }
                Err(e) => AdminResponse::Err { message: e.to_string() },
            },
            AdminCommand::ExportReplayDay { trading_date } => match self.storage.export_replay_day_zstd(&trading_date) {
                Ok(zstd_blob) => AdminResponse::ReplayExportPayload { trading_date, zstd_blob },
                Err(e) => AdminResponse::Err { message: e.to_string() },
            },
            AdminCommand::SoftRestartEngine => {
                {
                    let mut guard = self.write_state();
                    for buf in guard.buffers.values_mut() { buf.reset_for_trading_day(buf.prev_close_cents(), buf.prev_was_weak()); }
                    guard.pool_meta.clear();
                    guard.pool_trading_date.clear();
                    guard.recent_alerts.clear();
                    guard.aggregator = MarketAggregator::new();
                    push_audit_log(&mut guard.recent_logs, now_ms, "INFO", "已执行引擎软重启并重置内存环形缓冲区".into());
                }
                self.perform_cold_start_pull().await;
                AdminResponse::Ok { message: "引擎已完成软重启并重新拉取全市场快照".to_string() }
            }
            AdminCommand::KickSession { .. } | AdminCommand::ChangePassword { .. } | AdminCommand::ClearBannedIps => {
                AdminResponse::Err { message: "会话与鉴权管理命令需由服务端网关层处理".to_string() }
            }
        }
    }
}

/// Strips control characters (including CR/LF/NUL/ANSI escapes) and caps length at
/// `MAX_AUDIT_MESSAGE_CHARS` (`256`) to prevent log injection and unbounded audit-log bloat.
pub fn sanitize_audit_message(msg: &str) -> String {
    msg.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_AUDIT_MESSAGE_CHARS)
        .collect()
}

fn push_audit_log(logs: &mut VecDeque<AuditLogEntry>, ts_ms: i64, level: &str, message: String) {
    let clean_level: String = level
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(16)
        .collect();
    let clean_msg = sanitize_audit_message(&message);
    logs.push_front(AuditLogEntry {
        ts_ms,
        time_str: format_shanghai_time(ts_ms),
        level: if clean_level.is_empty() {
            "INFO".to_string()
        } else {
            clean_level
        },
        message: clean_msg,
    });
    while logs.len() > MAX_AUDIT_LOGS {
        logs.pop_back();
    }
}

fn sample_host_metrics() -> (f32, u64, u64, f32) {
    let (mut cpu_pct, mut mem_used_mb, mut mem_total_mb) = (3.5_f32, 96_u64, 4_096_u64);
    if let Ok(loadavg) = std::fs::read_to_string("/proc/loadavg") {
        if let Some(load1) = loadavg.split_whitespace().next().and_then(|s| s.parse::<f32>().ok()) {
            let cores = std::thread::available_parallelism().map_or(4.0, |n| n.get() as f32);
            cpu_pct = ((load1 / cores) * 100.0).clamp(0.5, 100.0);
        }
    }
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        let (mut total_kb, mut avail_kb) = (None, None);
        for line in meminfo.lines() {
            if let Some(r) = line.strip_prefix("MemTotal:") {
                total_kb = r.split_whitespace().next().and_then(|s| s.parse::<u64>().ok());
            } else if let Some(r) = line.strip_prefix("MemAvailable:") {
                avail_kb = r.split_whitespace().next().and_then(|s| s.parse::<u64>().ok());
            }
        }
        if let (Some(tot), Some(avail)) = (total_kb, avail_kb) {
            mem_total_mb = (tot / 1024).max(1);
            mem_used_mb = tot.saturating_sub(avail) / 1024;
        }
    }
    (cpu_pct, mem_used_mb, mem_total_mb, 32.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::shanghai_ts_ms;
    use crate::providers::{BoxFuture, ProviderBackend, ProviderError, QuoteBatchResult};
    use piranha_proto::{BoardType, FiveLevelBook};

    struct OfflineMockBackend;

    impl ProviderBackend for OfflineMockBackend {
        fn probe_tdx_node<'a>(&'a self, _a: &'a str, _t: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> { Box::pin(async { Ok(10) }) }
        fn probe_provider<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> { Box::pin(async { Ok(18) }) }
        fn fetch_static_dict<'a>(&'a self, _c: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> { Box::pin(async { Ok(builtin_seed_dictionary()) }) }
        fn fetch_quotes<'a>(&'a self, pid: &'a str, _a: &'a str, _c: &'a [String], _n: Option<&'a HashMap<String, String>>, ts_ms: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
            Box::pin(async move {
                let mut book = FiveLevelBook::default();
                book.bid_prices_cents[0] = 1910;
                book.bid_vols_lots[0] = 58_000;
                let snap = StockTickSnapshot {
                    code: "002189".into(), name: "中光学".into(), board: BoardType::Main10, is_st: false,
                    ts_ms, prev_close_cents: 1736, open_cents: 1780, high_cents: 1910, low_cents: 1775,
                    last_cents: 1910, volume_lots: 120_000, turnover_yuan: 225_000_000.0, vwap_cents: 1875, book,
                };
                Ok(QuoteBatchResult { provider_id: pid.into(), ticks: vec![snap], float_caps_yi: HashMap::new() })
            })
        }
        fn fetch_pools<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
            Box::pin(async {
                Ok(HashMap::from([("002189".into(), IntradayPoolMeta {
                    code: "002189".into(), continuous_boards: 2, first_seal_time: "09:30:08".into(),
                    last_seal_time: "09:30:08".into(), open_count: 0,
                    reasons: vec!["兵装重组".into(), "汽车光电".into()], reason_detail: String::new(), ever_touched_limit_up: true,
                })]))
            })
        }
        fn fetch_telegraphs<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
            Box::pin(async {
                Ok(vec![TelegraphItem {
                    id: "cls:99".into(), ts_ms: 1_732_930_500_000, time_str: "09:35:00".into(),
                    title: "兵装重组推进".into(), content: "地面兵装与汽车光电协同发展".into(),
                    is_red_alert: true, source: "财联社".into(), matched_themes: Vec::new(), matched_dragons: Vec::new(),
                }])
            })
        }
    }

    #[tokio::test]
    async fn runtime_in_memory_startup_tick_injection_inspector_replay_and_admin_commands() {
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let coord = Arc::new(ProviderCoordinator::with_backend(Arc::new(OfflineMockBackend), Duration::from_millis(500)));
        let runtime = CoreEngineRuntime::initialize_from_storage(storage, coord, EngineSourceBadge::LocalStandalone).unwrap();
        let mut sub_rx = runtime.subscribe_frames();

        let ts_0935 = shanghai_ts_ms(2026, 11, 30, 9, 35, 0, 0).unwrap();
        runtime.perform_cold_start_pull_at(ts_0935).await;
        assert_eq!(sub_rx.recv().await.unwrap().limit_up_cards[0].code, "002189");

        let ts_1005 = shanghai_ts_ms(2026, 11, 30, 10, 5, 0, 0).unwrap();
        let mut book = FiveLevelBook::default();
        book.bid_prices_cents[0] = 1910;
        book.bid_vols_lots[0] = 62_000;
        let tick = StockTickSnapshot {
            code: "002189".into(), name: "中光学".into(), board: BoardType::Main10, is_st: false,
            ts_ms: ts_1005, prev_close_cents: 1736, open_cents: 1780, high_cents: 1910, low_cents: 1775,
            last_cents: 1910, volume_lots: 130_000, turnover_yuan: 242_000_000.0, vwap_cents: 1862, book,
        };
        let frame = runtime.ingest_market_batch(&[tick], None, None, None, ts_1005);
        assert_eq!(frame.trading_date, "2026-11-30");
        assert!(!frame.telegraphs[0].matched_themes.is_empty());

        let detail = runtime.inspect_stock("002189").unwrap();
        assert_eq!((detail.name.as_str(), detail.book.bid_vols_lots[0]), ("中光学", 62_000));
        assert!(detail.reasons.contains(&"兵装重组".to_string()));
        assert_eq!(detail.points.len(), 2);
        assert!(detail.regulatory_headroom.is_some());
        assert_eq!(detail.regulatory_headroom.as_ref().unwrap().threshold_10d_pct, 100.0);
        assert_eq!(runtime.query_time_machine("2026-11-30", ts_1005 + 500).unwrap().ts_ms, ts_1005);

        let dict_blob = runtime.export_static_dict_zstd().unwrap();
        assert!(runtime.import_static_dict_zstd(&dict_blob).unwrap() >= 40);

        let mut custom_cfg = StrategyConfig::default();
        custom_cfg.velocity_window_secs = 30;
        for cmd in [
            AdminCommand::SetEngineWorkMode { mode: EngineWorkMode::ForceWake },
            AdminCommand::SetTelegraphEnabled { enabled: false },
            AdminCommand::RunProviderSpeedtest,
            AdminCommand::SwitchPrimaryProvider { category: "quote".into(), provider_id: "tencent_http".into() },
            AdminCommand::UpdateThsCookie { cookie: "v=demo_ths".into() },
            AdminCommand::TriggerStaticSync,
            AdminCommand::UpdateStrategyConfig(custom_cfg),
        ] {
            assert!(matches!(runtime.execute_admin_command(cmd, vec![]).await, AdminResponse::Ok { .. }));
        }
        assert!(matches!(
            runtime.execute_admin_command(AdminCommand::ExportReplayDay { trading_date: "2026-11-30".into() }, vec![]).await,
            AdminResponse::ReplayExportPayload { zstd_blob, .. } if !zstd_blob.is_empty()
        ));

        match runtime.execute_admin_command(AdminCommand::GetOverview, vec![]).await {
            AdminResponse::Overview(ov) => {
                assert_eq!((ov.engine_work_mode, ov.telegraph_enabled, ov.strategy.velocity_window_secs), (EngineWorkMode::ForceWake, false, 30));
                assert!(ov.dict_status.stock_count >= 40 && ov.dict_status.ths_cookie_configured);
                assert!(!ov.replay_days.is_empty());
            }
            other => panic!("expected Overview, got {other:?}"),
        }
        assert!(matches!(runtime.execute_admin_command(AdminCommand::DeleteReplayDay { trading_date: "2026-11-30".into() }, vec![]).await, AdminResponse::Ok { .. }));
        assert!(matches!(runtime.execute_admin_command(AdminCommand::SoftRestartEngine, vec![]).await, AdminResponse::Ok { .. }));
    }

    #[tokio::test]
    async fn pool_plus_reasons_survive_eastmoney_failover_and_force_sleep_blocks_premarket_sync() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingBackend {
            static_calls: AtomicUsize,
            quote_calls: AtomicUsize,
        }
        impl ProviderBackend for CountingBackend {
            fn probe_tdx_node<'a>(&'a self, _a: &'a str, _t: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> { Box::pin(async { Ok(10) }) }
            fn probe_provider<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> { Box::pin(async { Ok(15) }) }
            fn fetch_static_dict<'a>(&'a self, _c: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
                self.static_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(builtin_seed_dictionary()) })
            }
            fn fetch_quotes<'a>(&'a self, pid: &'a str, _a: &'a str, _c: &'a [String], _n: Option<&'a HashMap<String, String>>, ts_ms: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
                self.quote_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let mut book = FiveLevelBook::default();
                    book.bid_prices_cents[0] = 1910;
                    book.bid_vols_lots[0] = 50_000;
                    Ok(QuoteBatchResult {
                        provider_id: pid.into(),
                        ticks: vec![StockTickSnapshot {
                            code: "002189".into(), name: "中光学".into(), board: BoardType::Main10, is_st: false,
                            ts_ms, prev_close_cents: 1736, open_cents: 1780, high_cents: 1910, low_cents: 1775,
                            last_cents: 1910, volume_lots: 90_000, turnover_yuan: 170_000_000.0, vwap_cents: 1888, book,
                        }],
                        float_caps_yi: HashMap::new(),
                    })
                })
            }
            fn fetch_pools<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
                Box::pin(async { Ok(HashMap::new()) })
            }
            fn fetch_telegraphs<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }

        let backend = Arc::new(CountingBackend {
            static_calls: AtomicUsize::new(0),
            quote_calls: AtomicUsize::new(0),
        });
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let coord = Arc::new(ProviderCoordinator::with_backend(backend.clone(), Duration::from_millis(500)));
        let runtime = CoreEngineRuntime::initialize_from_storage(storage, coord, EngineSourceBadge::LocalStandalone).unwrap();

        // 1. ForceSleep suppresses 08:50 static sync AND live 10:00 quote polling
        runtime
            .execute_admin_command(AdminCommand::SetEngineWorkMode { mode: EngineWorkMode::ForceSleep }, vec![])
            .await;
        let ts_0855 = shanghai_ts_ms(2026, 11, 30, 8, 55, 0, 0).unwrap();
        let ts_1000 = shanghai_ts_ms(2026, 11, 30, 10, 0, 0, 0).unwrap();
        runtime.execute_background_tick(12, ts_0855).await;
        runtime.execute_background_tick(12, ts_1000).await;
        assert_eq!(backend.static_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.quote_calls.load(Ordering::SeqCst), 0);

        // 2. Switching back to Auto triggers catch-up static sync + quote sweep concurrently
        runtime
            .execute_admin_command(AdminCommand::SetEngineWorkMode { mode: EngineWorkMode::Auto }, vec![])
            .await;
        runtime.execute_background_tick(12, ts_1000).await;
        assert_eq!(backend.static_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.quote_calls.load(Ordering::SeqCst), 1);

        // 3. THS `+` dark-theme sub-reasons survive subsequent Eastmoney coarse `hybk` update on same day
        let ths_pool = HashMap::from([(
            "002189".into(),
            IntradayPoolMeta {
                code: "002189".into(),
                continuous_boards: 2,
                first_seal_time: "09:30:08".into(),
                last_seal_time: "09:30:08".into(),
                open_count: 0,
                reasons: vec!["兵装重组".into(), "汽车光电".into(), "智能眼镜".into(), "央企".into()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        )]);
        let _ = runtime.ingest_market_batch(&[], None, Some(ths_pool), None, ts_1000 + 1_000);

        let em_failover_pool = HashMap::from([(
            "002189".into(),
            IntradayPoolMeta {
                code: "002189".into(),
                continuous_boards: 2,
                first_seal_time: "09:30:08".into(),
                last_seal_time: "10:02:15".into(),
                open_count: 1,
                reasons: vec!["光学光电子".into()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        )]);
        let frame_after = runtime.ingest_market_batch(&[], None, Some(em_failover_pool), None, ts_1000 + 3_000);
        let card = frame_after.limit_up_cards.iter().find(|c| c.code == "002189").unwrap();
        assert_eq!(card.reasons[0], "兵装重组");
        assert!(card.reasons.contains(&"汽车光电".to_string()));
        assert!(card.reasons.contains(&"智能眼镜".to_string()));
        assert!(card.reasons.contains(&"光学光电子".to_string()));
        assert_eq!((card.open_count, card.last_seal_time.as_str()), (1, "10:02:15"));

        // 4. Next trading day rollover clears yesterday's intraday pool_meta cleanly
        let ts_next_day = shanghai_ts_ms(2026, 12, 1, 9, 31, 0, 0).unwrap();
        let _ = runtime.ingest_market_batch(&[], None, None, None, ts_next_day);
        let detail_next = runtime.inspect_stock("002189").unwrap();
        assert!(!detail_next.reasons.contains(&"光学光电子".to_string()));
    }

    #[test]
    fn runtime_caps_unsolicited_symbol_buffers_and_sanitizes_audit_messages() {
        // L3: sanitize_audit_message strips CR/LF/ESC/NUL and caps at 256 chars
        let raw = format!("ALERT\r\n\x1b[31mFAKE_LOG\0 {}", "X".repeat(400));
        let sanitized = sanitize_audit_message(&raw);
        assert!(!sanitized.chars().any(|c| c.is_control()));
        assert_eq!(sanitized.chars().count(), MAX_AUDIT_MESSAGE_CHARS);

        // H4: Invalid non-6-digit symbol is ignored, and unsolicited symbols cannot exceed MAX_TRACKED_BUFFERS
        let storage = Arc::new(CoreStorage::open_in_memory().unwrap());
        let coord = Arc::new(ProviderCoordinator::with_backend(
            Arc::new(OfflineMockBackend),
            Duration::from_millis(500),
        ));
        let runtime =
            CoreEngineRuntime::initialize_from_storage(storage, coord, EngineSourceBadge::LocalStandalone)
                .unwrap();

        let ts = shanghai_ts_ms(2026, 11, 30, 10, 0, 0, 0).unwrap();
        let bad_tick = StockTickSnapshot {
            code: "BAD_CODE".into(),
            name: "恶意代码".into(),
            board: BoardType::Main10,
            is_st: false,
            ts_ms: ts,
            prev_close_cents: 1000,
            open_cents: 1000,
            high_cents: 1000,
            low_cents: 1000,
            last_cents: 1000,
            volume_lots: 10,
            turnover_yuan: 10_000.0,
            vwap_cents: 1000,
            book: FiveLevelBook::default(),
        };
        let _ = runtime.ingest_market_batch(&[bad_tick], None, None, None, ts);
        assert!(runtime.inspect_stock("BAD_CODE").is_none());

        // Flood 7,000 synthetic unsolicited 6-digit codes -> tracked buffers MUST stay <= MAX_TRACKED_BUFFERS (6,500)
        let flood_ticks: Vec<StockTickSnapshot> = (900_000..907_000)
            .map(|n| StockTickSnapshot {
                code: format!("{n:06}"),
                name: format!("洪水{n}"),
                board: BoardType::Main10,
                is_st: false,
                ts_ms: ts,
                prev_close_cents: 1000,
                open_cents: 1000,
                high_cents: 1000,
                low_cents: 1000,
                last_cents: 1000,
                volume_lots: 1,
                turnover_yuan: 1_000.0,
                vwap_cents: 1000,
                book: FiveLevelBook::default(),
            })
            .collect();
        let _ = runtime.ingest_market_batch(&flood_ticks, None, None, None, ts + 1_000);
        let tracked = runtime.read_state().buffers.len();
        assert!(
            tracked <= MAX_TRACKED_BUFFERS,
            "tracked buffers ({tracked}) must not exceed MAX_TRACKED_BUFFERS ({MAX_TRACKED_BUFFERS})"
        );
        assert_eq!(tracked, MAX_TRACKED_BUFFERS);
    }
}
