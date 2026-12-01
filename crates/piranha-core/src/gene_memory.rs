//! 90-trading-day self-calibrating stock personality memory (`GeneMemoryEngine`),
//! severe abnormal fluctuation warning detector (Playbook §一.4 & §五.2), and
//! `YesterdayCohort` tracker for overnight premium, promotion rate, `"弱转强"`,
//! and `CutoffDragon` (`卡位龙头`) / `MiniHudSnapshot::retreat_pool` evaluation.

use std::collections::{HashMap, HashSet};

use piranha_proto::{BoardType, RegulatoryMonitorRow, RegulatoryRiskLevel, StockGeneBadges};
use serde::{Deserialize, Serialize};

use crate::dictionary::{calc_limit_prices_cents, classify_board, normalize_stock_code};
use crate::ring_buffer::TickRingBuffer;

/// Rolling trading-day window retained per stock for `StockGeneBadges` calibration.
pub const MAX_GENE_MEMORY_DAYS: usize = 90;

/// Approaching 10-day `+100%` cumulative deviation redline warning threshold (`+90.0%`, SSE/SZSE).
pub const SEVERE_DEV_10D_WARN_PCT: f32 = 90.0;

/// Approaching 30-day `+200%` cumulative deviation redline warning threshold (`+180.0%`, SSE/SZSE).
pub const SEVERE_DEV_30D_WARN_PCT: f32 = 180.0;

/// Approaching 10-day `+150%` cumulative deviation redline warning threshold (`+135.0%`, BSE).
pub const BSE_SEVERE_DEV_10D_WARN_PCT: f32 = 135.0;

/// Approaching 30-day `+300%` cumulative deviation redline warning threshold (`+270.0%`, BSE).
pub const BSE_SEVERE_DEV_30D_WARN_PCT: f32 = 270.0;

/// Statutory A-share ordinary & severe abnormal fluctuation thresholds by exchange board
/// (SSE/SZSE Trading Rules & BSE Trading Rules §5.4.2 / §5.4.3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatutoryRegulatoryThresholds {
    /// Ordinary abnormal fluctuation cumulative deviation threshold in `%` (`20.0`, `30.0`, `40.0`).
    pub ordinary_dev_pct: f64,
    /// Severe abnormal 10-day cumulative deviation threshold in `%` (`100.0`, `150.0`).
    pub severe_10d_pct: f64,
    /// Severe abnormal 30-day cumulative deviation threshold in `%` (`200.0`, `300.0`).
    pub severe_30d_pct: f64,
    /// Severe abnormal 10-day same-direction ordinary abnormal count limit (`4` Main10, `3` ChiNext20/Star20/Bse30).
    pub abnormal_count_limit: u8,
}

impl StatutoryRegulatoryThresholds {
    /// Returns statutory severe abnormal fluctuation thresholds for `board`, or `None` for `UnlimitedNew`.
    #[inline]
    pub fn for_board(board: BoardType) -> Option<Self> {
        match board {
            BoardType::Main10 => Some(Self {
                ordinary_dev_pct: 20.0,
                severe_10d_pct: 100.0,
                severe_30d_pct: 200.0,
                abnormal_count_limit: 4,
            }),
            BoardType::ChiNext20 | BoardType::Star20 => Some(Self {
                ordinary_dev_pct: 30.0,
                severe_10d_pct: 100.0,
                severe_30d_pct: 200.0,
                abnormal_count_limit: 3,
            }),
            BoardType::Bse30 => Some(Self {
                ordinary_dev_pct: 40.0,
                severe_10d_pct: 150.0,
                severe_30d_pct: 300.0,
                abnormal_count_limit: 3,
            }),
            BoardType::UnlimitedNew => None,
        }
    }
}

/// Returns the statutory benchmark `(index_code, index_name_zh)` used for cumulative price deviation.
#[inline]
pub fn benchmark_index_for_stock(code: &str, board: BoardType) -> (&'static str, &'static str) {
    let norm = normalize_stock_code(code);
    match board {
        BoardType::Star20 => ("000688", "科创50"),
        BoardType::ChiNext20 => ("399006", "创业板指"),
        BoardType::Bse30 => ("899050", "北证50"),
        BoardType::Main10 | BoardType::UnlimitedNew => {
            if norm.starts_with("688") || norm.starts_with("689") {
                ("000688", "科创50")
            } else if norm.starts_with("300") || norm.starts_with("301") {
                ("399006", "创业板指")
            } else if norm.starts_with('8') || norm.starts_with("92") || norm.starts_with("43") {
                ("899050", "北证50")
            } else if norm.starts_with('6') {
                ("000001", "上证指数")
            } else {
                ("399001", "深证成指")
            }
        }
    }
}

/// Identifies which statutory rule is the tightest regulatory bottleneck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegulatoryBottleneckKind {
    NoneUnlimited,
    Dev10d,
    Dev30d,
    AbnormalCount10d,
}

impl RegulatoryBottleneckKind {
    /// Formats the concise Chinese label for `RegulatoryMonitorRow::bottleneck_rule`.
    pub fn format_label_zh(
        self,
        board: BoardType,
        abnormal_count_10d: u8,
        abnormal_count_limit: u8,
    ) -> String {
        match self {
            Self::NoneUnlimited => "新股无涨跌幅限制".to_string(),
            Self::Dev10d => {
                if board == BoardType::Bse30 {
                    "10日+150%北证偏离".to_string()
                } else {
                    "10日+100%偏离".to_string()
                }
            }
            Self::Dev30d => {
                if board == BoardType::Bse30 {
                    "30日+300%北证偏离".to_string()
                } else {
                    "30日+200%偏离".to_string()
                }
            }
            Self::AbnormalCount10d => format!(
                "10日第{}次异动({}/{})",
                abnormal_count_limit, abnormal_count_10d, abnormal_count_limit
            ),
        }
    }
}

/// Zero-allocation stack result of regulatory headroom evaluation for high-frequency scanning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegulatoryHeadroomMetrics {
    pub dev_10d_pct: f32,
    pub threshold_10d_pct: f32,
    pub dev_30d_pct: f32,
    pub threshold_30d_pct: f32,
    pub abnormal_count_10d: u8,
    pub abnormal_count_limit: u8,
    pub bottleneck_kind: RegulatoryBottleneckKind,
    pub trigger_price_cents: u32,
    pub headroom_from_last_pct: f32,
    pub headroom_from_prev_close_pct: f32,
    pub triggers_if_limit_up_today: bool,
    pub risk_level: RegulatoryRiskLevel,
}

/// Single trading day archive record for one stock used by `GeneMemoryEngine` and SQLite storage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DailyStockHistoryRecord {
    pub trading_date: String,
    pub code: String,
    pub prev_close_cents: u32,
    pub open_cents: u32,
    pub high_cents: u32,
    pub close_cents: u32,
    pub index_change_pct: f32,
    pub touched_limit_up: bool,
    pub closed_limit_up: bool,
    pub continuous_boards: u8,
    pub first_seal_ts_ms: Option<i64>,
    pub was_sector_first_dragon: bool,
}

impl DailyStockHistoryRecord {
    /// Computes daily close return percentage vs `prev_close_cents`.
    #[inline]
    pub fn close_change_pct(&self) -> f32 {
        if self.prev_close_cents == 0 || self.close_cents == 0 {
            return 0.0;
        }
        ((f64::from(self.close_cents) - f64::from(self.prev_close_cents))
            / f64::from(self.prev_close_cents)
            * 100.0) as f32
    }

    /// Computes daily open return percentage vs `prev_close_cents`.
    #[inline]
    pub fn open_change_pct(&self) -> f32 {
        if self.prev_close_cents == 0 || self.open_cents == 0 {
            return 0.0;
        }
        ((f64::from(self.open_cents) - f64::from(self.prev_close_cents))
            / f64::from(self.prev_close_cents)
            * 100.0) as f32
    }
}

/// Summary of a stock's `T-1` limit-up / broken-board posture in `YesterdayCohort`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct YesterdayStockEntry {
    pub code: String,
    pub close_cents: u32,
    pub touched_limit_up: bool,
    pub closed_limit_up: bool,
    pub continuous_boards: u8,
    pub open_count: u8,
    pub seal_amount_yuan: f64,
    pub first_seal_ts_ms: Option<i64>,
    pub prev_was_weak: bool,
}

impl YesterdayStockEntry {
    /// Derives a `YesterdayStockEntry` from a `DailyStockHistoryRecord`.
    pub fn from_daily_record(rec: &DailyStockHistoryRecord) -> Self {
        let code = normalize_stock_code(&rec.code).to_string();
        let touched = rec.touched_limit_up || rec.closed_limit_up;
        let prev_was_weak = touched && !rec.closed_limit_up;
        Self {
            code,
            close_cents: rec.close_cents,
            touched_limit_up: touched,
            closed_limit_up: rec.closed_limit_up,
            continuous_boards: if rec.closed_limit_up {
                rec.continuous_boards.max(1)
            } else {
                0
            },
            open_count: 0,
            seal_amount_yuan: 0.0,
            first_seal_ts_ms: rec.first_seal_ts_ms,
            prev_was_weak,
        }
    }
}

/// Cohort of `T-1` limit-up and broken-board stocks used during `T` real-time aggregation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct YesterdayCohort {
    pub trading_date: String,
    entries: HashMap<String, YesterdayStockEntry>,
}

impl YesterdayCohort {
    /// Creates an empty `YesterdayCohort` for `trading_date`.
    pub fn new(trading_date: impl Into<String>) -> Self {
        Self {
            trading_date: trading_date.into(),
            entries: HashMap::new(),
        }
    }

    /// Inserts or replaces a `YesterdayStockEntry`.
    pub fn upsert_entry(&mut self, mut entry: YesterdayStockEntry) {
        let norm = normalize_stock_code(&entry.code).to_string();
        entry.code = norm.clone();
        entry.prev_was_weak = entry.prev_was_weak
            || (entry.touched_limit_up && !entry.closed_limit_up)
            || (entry.closed_limit_up && entry.open_count >= 2);
        self.entries.insert(norm, entry);
    }

    /// Enriches `T-1` `open_count` and closing `seal_amount_yuan` for `"弱转强"` (`open_count >= 2`)
    /// and `CutoffDragon` (`卡位龙头`) comparisons.
    pub fn enrich_seal_meta(&mut self, code: &str, open_count: u8, seal_amount_yuan: f64) {
        let norm = normalize_stock_code(code);
        if let Some(entry) = self.entries.get_mut(norm) {
            entry.open_count = open_count;
            entry.seal_amount_yuan = seal_amount_yuan;
            if (entry.touched_limit_up && !entry.closed_limit_up)
                || (entry.closed_limit_up && entry.open_count >= 2)
            {
                entry.prev_was_weak = true;
            }
        }
    }

    /// Looks up `code` in `YesterdayCohort`.
    #[inline]
    pub fn get(&self, code: &str) -> Option<&YesterdayStockEntry> {
        self.entries.get(normalize_stock_code(code))
    }

    /// Returns `true` if `code` broke board yesterday or closed limit-up with `open_count >= 2`.
    #[inline]
    pub fn is_prev_was_weak(&self, code: &str) -> bool {
        self.get(code).map_or(false, |e| e.prev_was_weak)
    }

    /// Iterates over all `(code, entry)` pairs in `YesterdayCohort`.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &YesterdayStockEntry)> {
        self.entries.iter()
    }

    /// Iterates over all entries that closed sealed at limit-up yesterday (`T-1`).
    pub fn limit_up_entries(&self) -> impl Iterator<Item = &YesterdayStockEntry> {
        self.entries.values().filter(|e| e.closed_limit_up)
    }

    /// Iterates over all entries that held `continuous_boards >= 2` at close yesterday (`T-1`).
    pub fn continuous_entries(&self) -> impl Iterator<Item = &YesterdayStockEntry> {
        self.entries
            .values()
            .filter(|e| e.closed_limit_up && e.continuous_boards >= 2)
    }

    /// Counts how many stocks closed at exact `board_height` (`1板`, `2板`, ...) yesterday.
    pub fn count_at_board_height(&self, board_height: u8) -> usize {
        if board_height == 0 {
            return 0;
        }
        self.entries
            .values()
            .filter(|e| e.closed_limit_up && e.continuous_boards == board_height)
            .count()
    }

    /// Number of tracked stocks in `YesterdayCohort`.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if `YesterdayCohort` is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, Copy)]
struct DailyReturnSample {
    /// Exact daily price multiplier `close_cents / prev_close_cents` (`1.0 + r_s`).
    stock_mult: f64,
    /// Exact daily benchmark index multiplier `1.0 + index_change_pct / 100.0`.
    index_mult: f64,
}

/// Clamps untrusted daily benchmark index % change to a finite plausible range `[-50%, +50%]` (`N4`).
#[inline]
fn sanitize_index_change_pct(pct: f32) -> f64 {
    if pct.is_finite() {
        f64::from(pct).clamp(-50.0, 50.0)
    } else {
        0.0
    }
}

/// Clamps daily stock/index multiplicative ratios to finite plausible range `[0.01, 20.0]` (`N4`).
#[inline]
fn sanitize_daily_mult(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.clamp(0.01, 20.0)
    } else {
        1.0
    }
}

/// Converts an `f64` percentage into a strictly finite clamped `f32` (`[-100_000.0, 100_000.0]`)
/// so JSON/IPC never serializes `null` for `NaN`/`Infinity` (`N4`).
#[inline]
fn clamp_finite_pct_f32(val: f64) -> f32 {
    if val.is_finite() {
        val.clamp(-100_000.0, 100_000.0) as f32
    } else if val.is_sign_positive() {
        100_000.0
    } else if val.is_sign_negative() {
        -100_000.0
    } else {
        0.0
    }
}

impl DailyReturnSample {
    #[inline]
    fn from_record(rec: &DailyStockHistoryRecord) -> Self {
        let stock_mult = if rec.prev_close_cents > 0 && rec.close_cents > 0 {
            sanitize_daily_mult(f64::from(rec.close_cents) / f64::from(rec.prev_close_cents))
        } else {
            1.0
        };
        let index_mult = sanitize_daily_mult(1.0 + sanitize_index_change_pct(rec.index_change_pct) / 100.0);
        Self {
            stock_mult,
            index_mult,
        }
    }

    #[inline]
    fn from_pct(stock_pct: f32, index_pct: f32) -> Self {
        let safe_stock = if stock_pct.is_finite() {
            f64::from(stock_pct).clamp(-99.0, 1_900.0)
        } else {
            0.0
        };
        Self {
            stock_mult: sanitize_daily_mult(1.0 + safe_stock / 100.0),
            index_mult: sanitize_daily_mult(1.0 + sanitize_index_change_pct(index_pct) / 100.0),
        }
    }
}

#[derive(Debug, Clone)]
struct PerStockGeneState {
    board: BoardType,
    records: Vec<DailyStockHistoryRecord>,
    recent_30d_returns: Vec<DailyReturnSample>,
    base_badges: StockGeneBadges,
}

/// 90-day stock gene calibration engine & severe abnormal deviation evaluator.
#[derive(Debug, Clone, Default)]
pub struct GeneMemoryEngine {
    stocks: HashMap<String, PerStockGeneState>,
    yesterday: YesterdayCohort,
}

impl GeneMemoryEngine {
    /// Creates an empty `GeneMemoryEngine`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a `GeneMemoryEngine` from an iterator of historical daily records.
    pub fn from_records<I>(records: I) -> Self
    where
        I: IntoIterator<Item = DailyStockHistoryRecord>,
    {
        let mut engine = Self::new();
        engine.ingest_records(records);
        engine
    }

    /// Ingests historical `DailyStockHistoryRecord`s, trims each stock to the latest 90 trading days,
    /// recomputes `StockGeneBadges`, and refreshes `YesterdayCohort` from the newest `trading_date`.
    pub fn ingest_records<I>(&mut self, records: I)
    where
        I: IntoIterator<Item = DailyStockHistoryRecord>,
    {
        let mut touched_codes: HashSet<String> = HashSet::new();
        for mut rec in records {
            let norm = normalize_stock_code(&rec.code).to_string();
            if norm.is_empty() || rec.trading_date.trim().is_empty() {
                continue;
            }
            rec.code = norm.clone();
            rec.trading_date = rec.trading_date.trim().to_string();

            let state = self.stocks.entry(norm.clone()).or_insert_with(|| {
                let (board, _) = classify_board(&norm, "", false);
                PerStockGeneState {
                    board,
                    records: Vec::new(),
                    recent_30d_returns: Vec::new(),
                    base_badges: default_clean_badges(),
                }
            });

            if let Some(existing) = state
                .records
                .iter_mut()
                .find(|r| r.trading_date == rec.trading_date)
            {
                *existing = rec;
            } else {
                state.records.push(rec);
            }

            touched_codes.insert(norm);
        }

        for code in touched_codes {
            if let Some(state) = self.stocks.get_mut(&code) {
                recompute_stock_gene_state(state);
            }
        }

        self.rebuild_yesterday_cohort_from_latest_date();
    }

    /// Overrides the `BoardType` for `code` (e.g. from `StockDictionary`) and refreshes `severe_abnormal_warning`.
    pub fn set_stock_board(&mut self, code: &str, board: BoardType) {
        let norm = normalize_stock_code(code);
        if let Some(state) = self.stocks.get_mut(norm) {
            if state.board != board {
                state.board = board;
                state.base_badges.severe_abnormal_warning =
                    evaluate_severe_abnormal(&state.recent_30d_returns, board, None);
            }
        }
    }

    /// Rebuilds `YesterdayCohort` automatically from the maximum `trading_date` across stored history.
    pub fn rebuild_yesterday_cohort_from_latest_date(&mut self) {
        let latest_date = self
            .stocks
            .values()
            .filter_map(|s| s.records.last().map(|r| r.trading_date.as_str()))
            .max()
            .map(str::to_string);

        let Some(target_date) = latest_date else {
            return;
        };

        let mut cohort = YesterdayCohort::new(target_date.clone());
        for state in self.stocks.values() {
            if let Some(rec) = state.records.last() {
                if rec.trading_date == target_date && (rec.touched_limit_up || rec.closed_limit_up)
                {
                    cohort.upsert_entry(YesterdayStockEntry::from_daily_record(rec));
                }
            }
        }
        self.yesterday = cohort;
    }

    /// Replaces `YesterdayCohort` explicitly.
    pub fn set_yesterday_cohort(&mut self, cohort: YesterdayCohort) {
        self.yesterday = cohort;
    }

    /// Shared reference to `YesterdayCohort`.
    pub fn yesterday_cohort(&self) -> &YesterdayCohort {
        &self.yesterday
    }

    /// Mutable reference to `YesterdayCohort` (for enriching `open_count` / `seal_amount_yuan`).
    pub fn yesterday_cohort_mut(&mut self) -> &mut YesterdayCohort {
        &mut self.yesterday
    }

    /// Synchronizes `prev_was_weak` flags from `YesterdayCohort` onto active `TickRingBuffer`s.
    pub fn sync_prev_was_weak_flags(&self, buffers: &mut HashMap<String, TickRingBuffer>) {
        for (code, buf) in buffers.iter_mut() {
            buf.set_prev_was_weak(self.yesterday.is_prev_was_weak(code));
        }
    }

    /// Returns cached 90-day `StockGeneBadges` without intraday override.
    pub fn badges(&self, code: &str) -> StockGeneBadges {
        let norm = normalize_stock_code(code);
        self.stocks
            .get(norm)
            .map(|s| s.base_badges.clone())
            .unwrap_or_else(default_clean_badges)
    }

    /// Computes `StockGeneBadges` incorporating optional live intraday stock & index change `%`
    /// for real-time 10-day / 30-day `severe_abnormal_warning` detection.
    pub fn badges_with_intraday(
        &self,
        code: &str,
        board_override: Option<BoardType>,
        intraday_change_pct: Option<f32>,
        intraday_index_change_pct: Option<f32>,
    ) -> StockGeneBadges {
        let norm = normalize_stock_code(code);
        let Some(state) = self.stocks.get(norm) else {
            let mut b = default_clean_badges();
            if let Some(chg) = intraday_change_pct {
                let board = board_override.unwrap_or_else(|| classify_board(norm, "", false).0);
                let idx = intraday_index_change_pct.unwrap_or(0.0);
                b.severe_abnormal_warning = evaluate_severe_abnormal(
                    &[],
                    board,
                    Some(DailyReturnSample::from_pct(chg, idx)),
                );
            }
            return b;
        };

        let mut badges = state.base_badges.clone();
        let board = board_override.unwrap_or(state.board);
        if intraday_change_pct.is_some() || board != state.board {
            let live_sample = intraday_change_pct
                .map(|chg| DailyReturnSample::from_pct(chg, intraday_index_change_pct.unwrap_or(0.0)));
            badges.severe_abnormal_warning =
                evaluate_severe_abnormal(&state.recent_30d_returns, board, live_sample);
        }
        badges
    }

    /// Zero-allocation stack evaluation of statutory severe abnormal fluctuation deviation,
    /// tightest trigger-price bottleneck, headroom %, and `RegulatoryRiskLevel`.
    pub fn evaluate_regulatory_metrics(
        &self,
        code: &str,
        board: BoardType,
        prev_close_cents: u32,
        last_cents: u32,
        intraday_index_change_pct: f32,
    ) -> RegulatoryHeadroomMetrics {
        let norm = normalize_stock_code(code);
        let hist = self
            .stocks
            .get(norm)
            .map(|s| s.recent_30d_returns.as_slice())
            .unwrap_or(&[]);
        evaluate_regulatory_metrics_from_history(
            hist,
            board,
            prev_close_cents,
            last_cents,
            intraday_index_change_pct,
        )
    }

    /// Evaluates real-time statutory severe abnormal fluctuation threshold countdown and
    /// exact trigger-price headroom (`RegulatoryMonitorRow`) for `code`.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_regulatory_headroom(
        &self,
        code: &str,
        name: &str,
        board: BoardType,
        is_st: bool,
        prev_close_cents: u32,
        last_cents: u32,
        change_pct: f32,
        continuous_boards: u8,
        intraday_index_change_pct: f32,
        industry_l3: String,
        reasons: Vec<String>,
    ) -> RegulatoryMonitorRow {
        let norm = normalize_stock_code(code);
        let metrics = self.evaluate_regulatory_metrics(
            norm,
            board,
            prev_close_cents,
            last_cents,
            intraday_index_change_pct,
        );
        metrics.into_monitor_row(
            norm.to_string(),
            name.to_string(),
            board,
            is_st,
            last_cents,
            change_pct,
            continuous_boards,
            industry_l3,
            reasons,
        )
    }

    /// Returns the stored rolling 90-day history slice for `code`.
    pub fn history_for(&self, code: &str) -> &[DailyStockHistoryRecord] {
        let norm = normalize_stock_code(code);
        self.stocks
            .get(norm)
            .map(|s| s.records.as_slice())
            .unwrap_or(&[])
    }

    /// Number of stocks with historical records loaded.
    pub fn stock_count(&self) -> usize {
        self.stocks.len()
    }
}

#[inline]
fn default_clean_badges() -> StockGeneBadges {
    StockGeneBadges {
        dragon_lead_count_90d: 0,
        seal_win_rate_pct: 100.0,
        next_day_premium_avg_pct: 0.0,
        is_frequent_breaker: false,
        is_negative_premium_trap: false,
        severe_abnormal_warning: false,
    }
}

fn recompute_stock_gene_state(state: &mut PerStockGeneState) {
    state
        .records
        .sort_by(|a, b| a.trading_date.cmp(&b.trading_date));
    if state.records.len() > MAX_GENE_MEMORY_DAYS {
        let drain_count = state.records.len() - MAX_GENE_MEMORY_DAYS;
        state.records.drain(0..drain_count);
    }

    let mut dragon_lead_count: u16 = 0;
    let mut touched_count: u32 = 0;
    let mut closed_count: u32 = 0;
    let mut zt_with_next_day_count: u32 = 0;
    let mut next_day_premium_sum: f64 = 0.0;

    for (idx, rec) in state.records.iter().enumerate() {
        if rec.was_sector_first_dragon {
            dragon_lead_count = dragon_lead_count.saturating_add(1);
        }
        let touched = rec.touched_limit_up || rec.closed_limit_up;
        if touched {
            touched_count += 1;
        }
        if rec.closed_limit_up {
            closed_count += 1;
            if let Some(next_rec) = state.records.get(idx + 1) {
                // Verify `next_rec` is a genuine T+1 session (prev_close matches rec.close within 5% ex-rights tolerance)
                let is_adjacent_session = next_rec.prev_close_cents == 0
                    || rec.close_cents == 0
                    || (i64::from(next_rec.prev_close_cents) - i64::from(rec.close_cents))
                        .unsigned_abs()
                        * 20
                        <= u64::from(rec.close_cents);
                if is_adjacent_session {
                    let base_cents = if next_rec.prev_close_cents > 0 {
                        next_rec.prev_close_cents
                    } else {
                        rec.close_cents
                    };
                    let target_cents = if next_rec.open_cents > 0 {
                        next_rec.open_cents
                    } else {
                        next_rec.close_cents
                    };
                    if base_cents > 0 && target_cents > 0 {
                        let ret_pct = (f64::from(target_cents) - f64::from(base_cents))
                            / f64::from(base_cents)
                            * 100.0;
                        next_day_premium_sum += ret_pct;
                        zt_with_next_day_count += 1;
                    }
                }
            }
        }
    }

    let seal_win_rate_pct = if touched_count > 0 {
        (closed_count as f32 / touched_count as f32) * 100.0
    } else {
        100.0
    };
    let is_frequent_breaker = touched_count >= 3 && seal_win_rate_pct < 45.0;

    let next_day_premium_avg_pct = if zt_with_next_day_count > 0 {
        (next_day_premium_sum / f64::from(zt_with_next_day_count)) as f32
    } else {
        0.0
    };
    let is_negative_premium_trap =
        zt_with_next_day_count >= 2 && next_day_premium_avg_pct <= -2.5;

    let start_30 = state.records.len().saturating_sub(30);
    state.recent_30d_returns.clear();
    for rec in &state.records[start_30..] {
        state
            .recent_30d_returns
            .push(DailyReturnSample::from_record(rec));
    }

    let severe_abnormal_warning =
        evaluate_severe_abnormal(&state.recent_30d_returns, state.board, None);

    state.base_badges = StockGeneBadges {
        dragon_lead_count_90d: dragon_lead_count,
        seal_win_rate_pct,
        next_day_premium_avg_pct,
        is_frequent_breaker,
        is_negative_premium_trap,
        severe_abnormal_warning,
    };
}

impl RegulatoryHeadroomMetrics {
    /// Materializes a full wire-ready `RegulatoryMonitorRow` from these stack metrics.
    #[allow(clippy::too_many_arguments)]
    pub fn into_monitor_row(
        self,
        code: String,
        name: String,
        board: BoardType,
        is_st: bool,
        last_cents: u32,
        change_pct: f32,
        continuous_boards: u8,
        industry_l3: String,
        reasons: Vec<String>,
    ) -> RegulatoryMonitorRow {
        let bottleneck_rule = self.bottleneck_kind.format_label_zh(
            board,
            self.abnormal_count_10d,
            self.abnormal_count_limit,
        );
        RegulatoryMonitorRow {
            code,
            name,
            board,
            is_st,
            last_cents,
            change_pct,
            continuous_boards,
            dev_10d_pct: self.dev_10d_pct,
            threshold_10d_pct: self.threshold_10d_pct,
            dev_30d_pct: self.dev_30d_pct,
            threshold_30d_pct: self.threshold_30d_pct,
            abnormal_count_10d: self.abnormal_count_10d,
            abnormal_count_limit: self.abnormal_count_limit,
            bottleneck_rule,
            trigger_price_cents: self.trigger_price_cents,
            headroom_from_last_pct: self.headroom_from_last_pct,
            headroom_from_prev_close_pct: self.headroom_from_prev_close_pct,
            triggers_if_limit_up_today: self.triggers_if_limit_up_today,
            risk_level: self.risk_level,
            industry_l3,
            reasons,
        }
    }
}

#[inline]
fn ceil_price_cents(raw_cents: f64) -> u32 {
    // N4: Never map `+Infinity` or `NaN` to `1` cent! Treat unreachable/out-of-range trigger
    // prices as `u32::MAX`, and only map finite `<= 1.0` (or `-Infinity`) to `1` cent.
    if raw_cents.is_nan() || (raw_cents.is_infinite() && raw_cents.is_sign_positive()) {
        return u32::MAX;
    }
    if raw_cents <= 1.0 {
        return 1;
    }
    // Subtract 1e-9 before ceiling to suppress IEEE-754 representation noise on exact integers
    // (e.g., 2000.0000000000002 -> 2000) while strictly ceiling genuine fractional cents.
    let ceiled = (raw_cents - 1e-9).ceil();
    if !ceiled.is_finite() || ceiled >= f64::from(u32::MAX) {
        u32::MAX
    } else if ceiled <= 1.0 {
        1
    } else {
        ceiled as u32
    }
}

/// Scans all valid cumulative spans `1..=min(hist.len() + 1, max_window_days)` ending today
/// using `dev(N) = ((P_T / P_0) - 1)*100% - ((I_T / I_0) - 1)*100%`.
///
/// Returns `(max_dev_pct, tightest_p_trigger_float, tightest_trigger_price_cents)`.
fn eval_cumulative_window(
    hist: &[DailyReturnSample],
    max_window_days: usize,
    threshold_pct: f64,
    prev_close_cents: u32,
    last_cents: u32,
    today_index_mult: f64,
) -> (f64, f64, u32) {
    let prev_f = f64::from(prev_close_cents);
    let today_stock_mult = sanitize_daily_mult(f64::from(last_cents) / prev_f);
    let max_hist_days = hist.len().min(max_window_days.saturating_sub(1));

    let mut stock_mult_hist = 1.0_f64;
    let mut idx_mult_hist = 1.0_f64;

    let mut worst_dev_pct = f64::NEG_INFINITY;
    let mut best_p_trigger = f64::INFINITY;

    for k in 0..=max_hist_days {
        if k > 0 {
            let s = hist[hist.len() - k];
            let next_stock = stock_mult_hist * sanitize_daily_mult(s.stock_mult);
            let next_idx = idx_mult_hist * sanitize_daily_mult(s.index_mult);
            stock_mult_hist = if next_stock.is_finite() {
                next_stock.clamp(1e-9, 1e12)
            } else {
                1e12
            };
            idx_mult_hist = if next_idx.is_finite() {
                next_idx.clamp(1e-9, 1e12)
            } else {
                1e12
            };
        }
        let idx_cum_with_today = idx_mult_hist * today_index_mult - 1.0;
        let dev_pct =
            (stock_mult_hist * today_stock_mult - 1.0) * 100.0 - idx_cum_with_today * 100.0;
        if dev_pct.is_finite() && dev_pct > worst_dev_pct {
            worst_dev_pct = dev_pct;
        }

        if stock_mult_hist > 1e-9 {
            let numerator = 1.0 + threshold_pct / 100.0 + idx_cum_with_today;
            let p_trigger = if !numerator.is_finite() {
                f64::INFINITY
            } else if numerator <= 0.0 {
                1.0
            } else {
                prev_f * numerator / stock_mult_hist
            };
            if p_trigger.is_finite() && p_trigger < best_p_trigger {
                best_p_trigger = p_trigger;
            }
        }
    }

    let safe_worst_dev = if worst_dev_pct.is_finite() {
        worst_dev_pct.clamp(-100_000.0, 100_000.0)
    } else {
        0.0
    };
    let trigger_cents = ceil_price_cents(best_p_trigger);
    (safe_worst_dev, best_p_trigger, trigger_cents)
}

fn evaluate_regulatory_metrics_from_history(
    recent_returns: &[DailyReturnSample],
    board: BoardType,
    prev_close_cents: u32,
    last_cents: u32,
    intraday_index_change_pct: f32,
) -> RegulatoryHeadroomMetrics {
    let Some(thresholds) = StatutoryRegulatoryThresholds::for_board(board) else {
        return RegulatoryHeadroomMetrics {
            dev_10d_pct: 0.0,
            threshold_10d_pct: 0.0,
            dev_30d_pct: 0.0,
            threshold_30d_pct: 0.0,
            abnormal_count_10d: 0,
            abnormal_count_limit: 0,
            bottleneck_kind: RegulatoryBottleneckKind::NoneUnlimited,
            trigger_price_cents: 0,
            headroom_from_last_pct: 0.0,
            headroom_from_prev_close_pct: 0.0,
            triggers_if_limit_up_today: false,
            risk_level: RegulatoryRiskLevel::Safe,
        };
    };

    if prev_close_cents == 0 || last_cents == 0 {
        return RegulatoryHeadroomMetrics {
            dev_10d_pct: 0.0,
            threshold_10d_pct: thresholds.severe_10d_pct as f32,
            dev_30d_pct: 0.0,
            threshold_30d_pct: thresholds.severe_30d_pct as f32,
            abnormal_count_10d: 0,
            abnormal_count_limit: thresholds.abnormal_count_limit,
            bottleneck_kind: RegulatoryBottleneckKind::Dev10d,
            trigger_price_cents: 0,
            headroom_from_last_pct: 0.0,
            headroom_from_prev_close_pct: 0.0,
            triggers_if_limit_up_today: false,
            risk_level: RegulatoryRiskLevel::Safe,
        };
    }

    let today_index_mult =
        sanitize_daily_mult(1.0 + sanitize_index_change_pct(intraday_index_change_pct) / 100.0);
    let hist_29_start = recent_returns.len().saturating_sub(29);
    let hist_29 = &recent_returns[hist_29_start..];

    // Rule B: 10-day cumulative deviation (+100% SSE/SZSE, +150% BSE)
    let (dev_10d_pct, p10_float, trigger_10d_cents) = eval_cumulative_window(
        hist_29,
        10,
        thresholds.severe_10d_pct,
        prev_close_cents,
        last_cents,
        today_index_mult,
    );

    // Rule C: 30-day cumulative deviation (+200% SSE/SZSE, +300% BSE)
    let (dev_30d_pct, p30_float, trigger_30d_cents) = eval_cumulative_window(
        hist_29,
        30,
        thresholds.severe_30d_pct,
        prev_close_cents,
        last_cents,
        today_index_mult,
    );

    // Rule A: 10-day same-direction ordinary abnormal fluctuation count (resetting after each trigger)
    let hist_9_start = hist_29.len().saturating_sub(9);
    let hist_9 = &hist_29[hist_9_start..];
    let (completed_9d, seg_start) =
        scan_ordinary_abnormal_triggers(hist_9, thresholds.ordinary_dev_pct);

    let unreset_slice = &hist_9[seg_start..];
    let (ord_dev_today, ord_p_trigger_float, ord_trigger_cents) = eval_cumulative_window(
        unreset_slice,
        3,
        thresholds.ordinary_dev_pct,
        prev_close_cents,
        last_cents,
        today_index_mult,
    );
    let today_triggers_ordinary =
        ord_dev_today >= thresholds.ordinary_dev_pct - 1e-6 || last_cents >= ord_trigger_cents;
    let live_abnormal_count_10d = completed_9d.saturating_add(u8::from(today_triggers_ordinary));

    let rule_a_candidate = if completed_9d >= thresholds.abnormal_count_limit {
        Some((f64::from(last_cents), last_cents))
    } else if completed_9d.saturating_add(1) == thresholds.abnormal_count_limit {
        Some((ord_p_trigger_float, ord_trigger_cents))
    } else {
        None
    };

    // Pick tightest bottleneck (minimum trigger_price_cents; tie-break on exact unrounded float)
    let mut bottleneck_p_float = p10_float;
    let mut trigger_price_cents = trigger_10d_cents;
    let mut bottleneck_kind = RegulatoryBottleneckKind::Dev10d;

    if trigger_30d_cents < trigger_price_cents
        || (trigger_30d_cents == trigger_price_cents && p30_float < bottleneck_p_float)
    {
        bottleneck_p_float = p30_float;
        trigger_price_cents = trigger_30d_cents;
        bottleneck_kind = RegulatoryBottleneckKind::Dev30d;
    }

    if let Some((pa_float, trigger_a_cents)) = rule_a_candidate {
        if trigger_a_cents < trigger_price_cents
            || (trigger_a_cents == trigger_price_cents && pa_float <= bottleneck_p_float)
        {
            trigger_price_cents = trigger_a_cents;
            bottleneck_kind = RegulatoryBottleneckKind::AbnormalCount10d;
        }
    }

    let headroom_from_last_pct =
        ((f64::from(trigger_price_cents) / f64::from(last_cents)) - 1.0) * 100.0;
    let headroom_from_prev_close_pct =
        ((f64::from(trigger_price_cents) / f64::from(prev_close_cents)) - 1.0) * 100.0;

    let limit_up_cents = calc_limit_prices_cents(prev_close_cents, board).map(|(up, _)| up);
    let triggers_if_limit_up_today = limit_up_cents.map_or(false, |lu| lu >= trigger_price_cents);

    let is_triggered = dev_10d_pct >= thresholds.severe_10d_pct - 1e-6
        || dev_30d_pct >= thresholds.severe_30d_pct - 1e-6
        || live_abnormal_count_10d >= thresholds.abnormal_count_limit
        || headroom_from_last_pct <= 0.0;

    let risk_level = if is_triggered {
        RegulatoryRiskLevel::Triggered
    } else if triggers_if_limit_up_today {
        RegulatoryRiskLevel::LimitUpTriggers
    } else if headroom_from_last_pct <= 25.0
        || dev_10d_pct >= thresholds.severe_10d_pct * 0.70
        || dev_30d_pct >= thresholds.severe_30d_pct * 0.75
        || live_abnormal_count_10d.saturating_add(1) >= thresholds.abnormal_count_limit
    {
        RegulatoryRiskLevel::Approaching
    } else {
        RegulatoryRiskLevel::Safe
    };

    RegulatoryHeadroomMetrics {
        dev_10d_pct: clamp_finite_pct_f32(dev_10d_pct),
        threshold_10d_pct: thresholds.severe_10d_pct as f32,
        dev_30d_pct: clamp_finite_pct_f32(dev_30d_pct),
        threshold_30d_pct: thresholds.severe_30d_pct as f32,
        abnormal_count_10d: live_abnormal_count_10d,
        abnormal_count_limit: thresholds.abnormal_count_limit,
        bottleneck_kind,
        trigger_price_cents,
        headroom_from_last_pct: clamp_finite_pct_f32(headroom_from_last_pct),
        headroom_from_prev_close_pct: clamp_finite_pct_f32(headroom_from_prev_close_pct),
        triggers_if_limit_up_today,
        risk_level,
    }
}

/// Evaluates Playbook §一.4 severe abnormal fluctuation warning over recent 10 / 30 trading days
/// using unified board-aware thresholds (`Main10` 100%/200%/4x, `ChiNext20`/`Star20` 100%/200%/3x,
/// `Bse30` 150%/300%/3x):
/// 1. 10-day cumulative deviation >= `90%` of statutory 10d limit (`+90%` SSE/SZSE, `+135%` BSE), OR
/// 2. 30-day cumulative deviation >= `90%` of statutory 30d limit (`+180%` SSE/SZSE, `+270%` BSE), OR
/// 3. Same-direction ordinary abnormal trigger count in recent 10 trading days within 1 trigger of limit
///    (`Main10`: `>= 3` toward `4x`; `ChiNext20`/`Star20`/`Bse30`: `>= 2` toward `3x`).
fn evaluate_severe_abnormal(
    recent_returns: &[DailyReturnSample],
    board: BoardType,
    intraday: Option<DailyReturnSample>,
) -> bool {
    let Some(thresholds) = StatutoryRegulatoryThresholds::for_board(board) else {
        return false;
    };

    let mut samples = [DailyReturnSample {
        stock_mult: 1.0,
        index_mult: 1.0,
    }; 30];
    let mut len = 0usize;

    if let Some(live) = intraday {
        let hist_take = recent_returns.len().min(29);
        let hist_slice = &recent_returns[recent_returns.len() - hist_take..];
        for &s in hist_slice {
            samples[len] = s;
            len += 1;
        }
        samples[len] = live;
        len += 1;
    } else {
        let hist_take = recent_returns.len().min(30);
        let hist_slice = &recent_returns[recent_returns.len() - hist_take..];
        for &s in hist_slice {
            samples[len] = s;
            len += 1;
        }
    }

    if len == 0 {
        return false;
    }

    let window = &samples[..len];
    let warn_10d = thresholds.severe_10d_pct * 0.90;
    let warn_30d = thresholds.severe_30d_pct * 0.90;

    // Check trailing 1..=10 and 1..=30 day cumulative upward deviation ending at the latest session
    let mut stock_factor = 1.0_f64;
    let mut index_factor = 1.0_f64;

    for back in 0..len {
        let sample = window[len - 1 - back];
        stock_factor *= sample.stock_mult;
        index_factor *= sample.index_mult;

        let compound_dev = ((stock_factor - 1.0) - (index_factor - 1.0)) * 100.0;
        let span_days = back + 1;

        if span_days <= 10 && compound_dev >= warn_10d - 1e-6 {
            return true;
        }
        if span_days <= 30 && compound_dev >= warn_30d - 1e-6 {
            return true;
        }
    }

    // Check 10-day ordinary abnormal fluctuation trigger count nearing SSE/SZSE/BSE redline
    let start_10 = len.saturating_sub(10);
    let win_10 = &window[start_10..];
    let (upward_triggers, _) =
        scan_ordinary_abnormal_triggers(win_10, thresholds.ordinary_dev_pct);
    upward_triggers.saturating_add(1) >= thresholds.abnormal_count_limit
}

/// Scans non-overlapping 1..=3 trading-day upward ordinary abnormal triggers (`>= threshold_pct`)
/// within a window per SSE/SZSE/BSE abnormal fluctuation reset rules.
///
/// Returns `(trigger_count, next_segment_start_index)`.
fn scan_ordinary_abnormal_triggers(
    win: &[DailyReturnSample],
    threshold_pct: f64,
) -> (u8, usize) {
    let mut triggers: u8 = 0;
    let mut seg_start = 0usize;

    for i in 0..win.len() {
        let min_j = seg_start.max(i.saturating_sub(2));
        let mut triggered_today = false;
        let mut stock_f = 1.0_f64;
        let mut idx_f = 1.0_f64;

        for j in (min_j..=i).rev() {
            let s = win[j];
            stock_f *= s.stock_mult;
            idx_f *= s.index_mult;
            let comp_dev = ((stock_f - 1.0) - (idx_f - 1.0)) * 100.0;
            if comp_dev >= threshold_pct - 1e-6 {
                triggered_today = true;
                break;
            }
        }

        if triggered_today {
            triggers = triggers.saturating_add(1);
            seg_start = i + 1;
        }
    }

    (triggers, seg_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rec(
        date: &str,
        code: &str,
        prev_close_cents: u32,
        open_cents: u32,
        close_cents: u32,
        index_change_pct: f32,
        touched_limit_up: bool,
        closed_limit_up: bool,
        continuous_boards: u8,
        was_sector_first_dragon: bool,
    ) -> DailyStockHistoryRecord {
        DailyStockHistoryRecord {
            trading_date: date.to_string(),
            code: code.to_string(),
            prev_close_cents,
            open_cents,
            high_cents: close_cents.max(open_cents),
            close_cents,
            index_change_pct,
            touched_limit_up,
            closed_limit_up,
            continuous_boards,
            first_seal_ts_ms: closed_limit_up.then_some(1_764_552_600_000),
            was_sector_first_dragon,
        }
    }

    #[test]
    fn gene_memory_90d_computes_dragon_leads_breaker_trap_and_severe_abnormal_warning() {
        let mut records = Vec::new();

        // 1. Historical popular dragon ("002265" 建设工业): 3 sector-first dragon leads, 4/4 seal win rate, +4.5% next-day premium
        records.push(make_rec("2026-11-02", "002265", 1000, 1020, 1100, 0.2, true, true, 1, true));
        records.push(make_rec("2026-11-03", "002265", 1100, 1155, 1210, 0.1, true, true, 2, true)); // +5.0% next-day open
        records.push(make_rec("2026-11-04", "002265", 1210, 1258, 1240, -0.3, false, false, 0, false)); // +3.97% next-day open
        records.push(make_rec("2026-11-10", "002265", 1200, 1210, 1320, 0.0, true, true, 1, true));
        records.push(make_rec("2026-11-11", "002265", 1320, 1380, 1360, 0.1, false, false, 0, false)); // +4.55% next-day open

        // 2. Frequent breaker ("600111"): touched limit-up 5 times, sealed only 2 times (40.0% < 45.0%) -> is_frequent_breaker = true
        records.push(make_rec("2026-11-02", "600111", 1000, 1010, 1100, 0.0, true, true, 1, false));
        records.push(make_rec("2026-11-03", "600111", 1100, 1120, 1130, 0.0, true, false, 0, false));
        records.push(make_rec("2026-11-04", "600111", 1130, 1130, 1160, 0.0, true, false, 0, false));
        records.push(make_rec("2026-11-05", "600111", 1160, 1170, 1276, 0.0, true, true, 1, false));
        records.push(make_rec("2026-11-11", "600111", 1276, 1290, 1300, 0.0, true, false, 0, false));

        // 3. Negative premium one-day-wonder trap ("002999"): 3 limit-ups followed by -4.0%, -3.5%, -3.0% next-day open (<= -2.5%)
        records.push(make_rec("2026-11-02", "002999", 1000, 1010, 1100, 0.0, true, true, 1, false));
        records.push(make_rec("2026-11-03", "002999", 1100, 1056, 1040, 0.0, false, false, 0, false)); // -4.0%
        records.push(make_rec("2026-11-05", "002999", 1000, 1000, 1100, 0.0, true, true, 1, false));
        records.push(make_rec("2026-11-06", "002999", 1100, 1061, 1050, 0.0, false, false, 0, false)); // -3.55%
        records.push(make_rec("2026-11-10", "002999", 1000, 1020, 1100, 0.0, true, true, 1, false));
        records.push(make_rec("2026-11-11", "002999", 1100, 1067, 1060, 0.0, false, false, 0, false)); // -3.0%

        // 4. Space dragon approaching +100% 10-day deviation ("600888"): 8 consecutive Main10 +10% boards (~114.4% compound, >100% redline)
        let mut prev = 1000u32;
        for day in 2..=9u32 {
            let close = (prev * 110 + 50) / 100;
            records.push(make_rec(
                &format!("2026-11-{day:02}"),
                "600888",
                prev,
                close,
                close,
                0.0,
                true,
                true,
                (day - 1) as u8,
                true,
            ));
            prev = close;
        }
        // Keep 600888 on latest date 2026-11-11 as 9-board space dragon
        let close_9 = (prev * 110 + 50) / 100;
        records.push(make_rec(
            "2026-11-11",
            "600888",
            prev,
            close_9,
            close_9,
            0.0,
            true,
            true,
            9,
            true,
        ));

        let engine = GeneMemoryEngine::from_records(records);

        let b_dragon = engine.badges("002265");
        assert_eq!(b_dragon.dragon_lead_count_90d, 3);
        assert!((b_dragon.seal_win_rate_pct - 100.0).abs() < 0.01);
        assert!(!b_dragon.is_frequent_breaker);
        assert!(b_dragon.next_day_premium_avg_pct > 4.0);
        assert!(!b_dragon.is_negative_premium_trap);
        assert!(!b_dragon.severe_abnormal_warning);

        let b_breaker = engine.badges("600111");
        assert!((b_breaker.seal_win_rate_pct - 40.0).abs() < 0.01);
        assert!(b_breaker.is_frequent_breaker);

        let b_trap = engine.badges("002999");
        assert!(b_trap.next_day_premium_avg_pct <= -2.5);
        assert!(b_trap.is_negative_premium_trap);

        let b_severe = engine.badges("600888");
        assert!(b_severe.severe_abnormal_warning);

        // Verify YesterdayCohort auto-populated for latest date 2026-11-11:
        // - 600111 touched & broke on 2026-11-11 -> prev_was_weak == true
        // - 600888 closed 9-board limit-up on 2026-11-11 -> closed_limit_up == true, continuous_boards == 9
        let cohort = engine.yesterday_cohort();
        assert_eq!(cohort.trading_date, "2026-11-11");
        assert!(cohort.is_prev_was_weak("600111"));
        assert_eq!(cohort.get("600888").unwrap().continuous_boards, 9);
    }

    #[test]
    fn rolling_90_day_cap_and_intraday_severe_deviation_projection_work() {
        let mut records = Vec::new();
        // Push 105 trading days for "300414"; earliest 15 days had was_sector_first_dragon = true
        // and must roll off past the 90-day window!
        for idx in 0..105u32 {
            let month = 1 + (idx / 28);
            let day = 1 + (idx % 28);
            let date = format!("2026-{month:02}-{day:02}");
            let is_old_dragon = idx < 15;
            records.push(make_rec(
                &date,
                "300414",
                1000,
                1000,
                1005,
                0.5,
                false,
                false,
                0,
                is_old_dragon,
            ));
        }

        let mut engine = GeneMemoryEngine::from_records(records);
        assert_eq!(engine.history_for("300414").len(), MAX_GENE_MEMORY_DAYS);
        assert_eq!(engine.badges("300414").dragon_lead_count_90d, 0);

        // Now add 4 days of +20% ChiNext20 surges (+107.36% compound over 4 days) via 3 history days + 1 live intraday +19.5%
        engine.ingest_records([
            make_rec("2026-06-01", "300414", 1000, 1050, 1200, 0.0, true, true, 1, true),
            make_rec("2026-06-02", "300414", 1200, 1250, 1440, 0.0, true, true, 2, true),
            make_rec("2026-06-03", "300414", 1440, 1500, 1728, 0.0, true, true, 3, true),
        ]);
        // Historical 3-day compound is +72.8% (< 90%) and only 1x 30% trigger -> not yet severe
        assert!(!engine.badges("300414").severe_abnormal_warning);

        // Intraday +18.0% today pushes 4-day compound to 1.728 * 1.18 - 1 = +103.9% (>= 90%) -> warns in real time!
        let live_badges =
            engine.badges_with_intraday("300414", Some(BoardType::ChiNext20), Some(18.0), Some(0.2));
        assert!(live_badges.severe_abnormal_warning);
    }

    #[test]
    fn severe_abnormal_30d_180pct_and_10d_trigger_count_redlines_and_open_count_weak_flag() {
        let mut records = Vec::new();

        // 1. 30-day slow-trend stock ("600519"): +4.5% daily for 25 days (no 10d >= 90%, no 3d >= 20%, but 25d compound ~200.5% >= 180%)
        let mut prev = 10_000u32;
        for idx in 1..=25u32 {
            let close = (prev * 1045 + 5) / 1000;
            records.push(make_rec(
                &format!("2026-09-{idx:02}"),
                "600519",
                prev,
                prev,
                close,
                0.0,
                false,
                false,
                0,
                false,
            ));
            prev = close;
        }

        // 2. Main10 stock ("002100") with 3x upward +20% abnormal waves interspersed with pullbacks in 9 days (net 9d < 90%, triggers == 3)
        let waves_main = [
            ("2026-09-15", 1000, 1100),
            ("2026-09-16", 1100, 1210), // Trigger #1 (+21%)
            ("2026-09-17", 1210, 1100), // pullback -9.1%
            ("2026-09-18", 1100, 1210),
            ("2026-09-21", 1210, 1331), // Trigger #2 (+21%)
            ("2026-09-22", 1331, 1210), // pullback -9.1%
            ("2026-09-23", 1210, 1331),
            ("2026-09-25", 1331, 1464), // Trigger #3 (+21%), net 1000 -> 1464 = +46.4% < 90%
        ];
        for (d, p, c) in waves_main {
            records.push(make_rec(d, "002100", p, p, c, 0.0, c > p, c > p, 1, false));
        }

        let mut engine = GeneMemoryEngine::from_records(records);
        assert!(
            engine.badges("600519").severe_abnormal_warning,
            "30-day >= +180% cumulative deviation must warn"
        );
        assert!(
            engine.badges("002100").severe_abnormal_warning,
            "3x upward ordinary abnormal triggers in 10d on Main10 must warn before 4th trigger"
        );

        // Enrich yesterday's closed_limit_up stock with open_count = 3 (>= 2) -> prev_was_weak becomes true
        assert!(!engine.yesterday_cohort().is_prev_was_weak("002100"));
        engine
            .yesterday_cohort_mut()
            .enrich_seal_meta("002100", 3, 50_000_000.0);
        assert!(engine.yesterday_cohort().is_prev_was_weak("002100"));

        // 3. Non-sticky intraday rollover: when d-10 surge rolls out of the 10-day window and today drops -10%,
        //    `badges_with_intraday` must clear `severe_abnormal_warning` to false rather than sticking to yesterday's flag!
        let mut roll_recs = Vec::new();
        // Days 1..=4: four ChiNext20 +20% boards (+107.4% -> triggers severe warning when within 10d),
        // followed by Days 5..=10: six flat 0% consolidation days (10d total still +107.4% at Day 10 close).
        let mut p = 1000u32;
        for d in 1..=10u32 {
            let c = if d <= 4 { (p * 120 + 50) / 100 } else { p };
            roll_recs.push(make_rec(
                &format!("2026-10-{d:02}"),
                "300777",
                p,
                p,
                c,
                0.0,
                d <= 4,
                d <= 4,
                if d <= 4 { d as u8 } else { 0 },
                false,
            ));
            p = c;
        }
        let roll_engine = GeneMemoryEngine::from_records(roll_recs);
        assert!(
            roll_engine.badges("300777").severe_abnormal_warning,
            "at Day 10 close, 10d cumulative deviation is +107.4% >= +90%"
        );
        // On Day 11 intraday (-12.0%), Day 1 (+20%) rolls out of the 10d window [Day 2..=Day 11]:
        // Days 2..=4 (+72.8%) * 0.88 = +52.1% (< 90%) and only 1x 30% trigger (< 2) -> warning clears!
        let d11_live = roll_engine.badges_with_intraday(
            "300777",
            Some(BoardType::ChiNext20),
            Some(-12.0),
            Some(0.0),
        );
        assert!(
            !d11_live.severe_abnormal_warning,
            "intraday rollover out of 10d window must clear severe_abnormal_warning without sticky OR"
        );
    }

    #[test]
    fn regulatory_headroom_main10_85pct_limit_up_triggers_exact_cent_math() {
        // Main10 stock rallies from P_0 = 10.00 (1000 cents) to P_{T-1} = 18.50 (1850 cents)
        // over 7 completed trading days (+85.0% cumulative with flat 0% index).
        let closes = [1100u32, 1210, 1331, 1464, 1550, 1690, 1850];
        let mut records = Vec::new();
        let mut prev = 1000u32;
        for (idx, &close) in closes.iter().enumerate() {
            records.push(make_rec(
                &format!("2026-11-{:02}", idx + 2),
                "601606",
                prev,
                prev,
                close,
                0.0,
                true,
                true,
                (idx + 1) as u8,
                true,
            ));
            prev = close;
        }
        let engine = GeneMemoryEngine::from_records(records);

        // Live intraday P_{T-1} = 18.50 (1850), P_curr = 19.20 (1920, +3.78%), index = 0.0%
        // dev_10d = (1.85 * 1920/1850 - 1)*100 = +92.0%; P_trigger = ceil(1850 * 2.0 / 1.85) = 2000 (20.00元)
        // Main10 limit_up = (1850 * 110 + 50) / 100 = 2035 >= 2000 -> LimitUpTriggers!
        let row = engine.evaluate_regulatory_headroom(
            "601606",
            "长城军工",
            BoardType::Main10,
            false,
            1850,
            1920,
            3.78,
            6,
            0.0,
            "地面兵装".to_string(),
            vec!["兵装重组".to_string()],
        );
        assert_eq!(row.trigger_price_cents, 2000);
        assert_eq!(row.threshold_10d_pct, 100.0);
        assert_eq!(row.threshold_30d_pct, 200.0);
        assert_eq!(row.abnormal_count_limit, 4);
        assert!((row.dev_10d_pct - 92.0).abs() < 0.05, "got {}", row.dev_10d_pct);
        let expected_headroom_last = (2000.0_f32 / 1920.0 - 1.0) * 100.0;
        let expected_headroom_prev = (2000.0_f32 / 1850.0 - 1.0) * 100.0;
        assert!(
            (row.headroom_from_last_pct - expected_headroom_last).abs() < 0.02,
            "expected {expected_headroom_last}, got {}",
            row.headroom_from_last_pct
        );
        assert!(
            (row.headroom_from_prev_close_pct - expected_headroom_prev).abs() < 0.02,
            "expected {expected_headroom_prev}, got {}",
            row.headroom_from_prev_close_pct
        );
        assert!(row.triggers_if_limit_up_today);
        assert_eq!(row.risk_level, RegulatoryRiskLevel::LimitUpTriggers);
        assert_eq!(row.bottleneck_rule, "10日+100%偏离");

        // When live price crosses 20.00 (2000 cents) -> Triggered with headroom <= 0.0%
        let breached = engine.evaluate_regulatory_headroom(
            "601606",
            "长城军工",
            BoardType::Main10,
            false,
            1850,
            2010,
            8.65,
            6,
            0.0,
            "地面兵装".to_string(),
            vec![],
        );
        assert_eq!(breached.trigger_price_cents, 2000);
        assert!(breached.headroom_from_last_pct < 0.0);
        assert_eq!(breached.risk_level, RegulatoryRiskLevel::Triggered);
    }

    #[test]
    fn regulatory_headroom_chinext20_rule_a_two_of_three_beats_10d_100pct() {
        // ChiNext20 stock with 2 ordinary (+30%) triggers in last 7 completed days + pullbacks:
        // Day 1-2: 1000 -> 1200 -> 1440 (+44% >= 30% -> Trigger #1, reset)
        // Day 3:   1440 -> 1152 (-20% pullback)
        // Day 4-5: 1152 -> 1382 -> 1658 (+43.9% >= 30% -> Trigger #2, reset)
        // Day 6:   1658 -> 1326 (-20% pullback)
        // Day 7:   1326 -> 1565 (+18.02%, 1 day since reset)
        let days = [
            ("2026-11-02", 1000u32, 1200u32),
            ("2026-11-03", 1200, 1440),
            ("2026-11-04", 1440, 1152),
            ("2026-11-05", 1152, 1382),
            ("2026-11-06", 1382, 1658),
            ("2026-11-09", 1658, 1326),
            ("2026-11-10", 1326, 1565),
        ];
        let records = days.iter().map(|&(d, p, c)| {
            make_rec(d, "300414", p, p, c, 0.0, c > p, c > p, 0, false)
        });
        let engine = GeneMemoryEngine::from_records(records);

        // Today live: P_{T-1} = 1565, P_curr = 1650 (+5.43%), index = 0.0%
        // 10d +100% needs P_trigger = ceil(1565 * 2.0 / 1.565) = 2000.
        // Rule A (3rd ordinary +30% since Day 7 base 1326) needs ceil(1326 * 1.30) = 1724 (< 2000)!
        // ChiNext20 limit-up = (1565 * 120 + 50) / 100 = 1878 >= 1724 -> LimitUpTriggers!
        let row = engine.evaluate_regulatory_headroom(
            "300414",
            "中光防雷",
            BoardType::ChiNext20,
            false,
            1565,
            1650,
            5.43,
            0,
            0.0,
            "军工电子".to_string(),
            vec!["20cm弹性龙头".to_string()],
        );
        assert_eq!(row.abnormal_count_10d, 2);
        assert_eq!(row.abnormal_count_limit, 3);
        assert_eq!(row.trigger_price_cents, 1724);
        assert_eq!(row.bottleneck_rule, "10日第3次异动(2/3)");
        assert!(row.headroom_from_last_pct > 4.0 && row.headroom_from_last_pct < 5.0);
        assert!(row.triggers_if_limit_up_today);
        assert_eq!(row.risk_level, RegulatoryRiskLevel::LimitUpTriggers);

        // Crossing 1724 (e.g. 1730) breaches Rule A (3/3) -> Triggered!
        let breached = engine.evaluate_regulatory_headroom(
            "300414",
            "中光防雷",
            BoardType::ChiNext20,
            false,
            1565,
            1730,
            10.54,
            0,
            0.0,
            "军工电子".to_string(),
            vec![],
        );
        assert_eq!(breached.abnormal_count_10d, 3);
        assert_eq!(breached.trigger_price_cents, 1724);
        assert_eq!(breached.bottleneck_rule, "10日第3次异动(3/3)");
        assert!(breached.headroom_from_last_pct < 0.0);
        assert_eq!(breached.risk_level, RegulatoryRiskLevel::Triggered);
    }

    #[test]
    fn regulatory_headroom_bse30_uses_150_300_thresholds_and_does_not_falsely_trigger_at_135pct() {
        // BSE30 stock rises steadily over 9 days from 1000 to 2350 (+135.0% total, each 3-day span < +40% so 0 ordinary triggers!)
        // 1.0996^9 ≈ 2.350 -> 3-day compound ≈ +32.9% < +40%
        let closes = [1100u32, 1210, 1331, 1464, 1610, 1771, 1948, 2143, 2350];
        let mut records = Vec::new();
        let mut prev = 1000u32;
        for (idx, &close) in closes.iter().enumerate() {
            records.push(make_rec(
                &format!("2026-11-{:02}", idx + 2),
                "835185",
                prev,
                prev,
                close,
                0.0,
                false,
                false,
                0,
                false,
            ));
            prev = close;
        }
        let engine = GeneMemoryEngine::from_records(records);

        // Live today: P_{T-1} = 2350, P_curr = 2350 (0.0%), index = 0.0%
        // dev_10d = +135.0% (< 150.0% BSE statutory limit — MUST NOT falsely trigger as 100%!)
        // P_trigger = ceil(2350 * 2.50 / 2.35) = 2500 (25.00元), headroom = +6.38%
        // BSE30 limit_up = (2350 * 130 + 50) / 100 = 3055 >= 2500 -> LimitUpTriggers!
        let row = engine.evaluate_regulatory_headroom(
            "835185",
            "贝特瑞",
            BoardType::Bse30,
            false,
            2350,
            2350,
            0.0,
            0,
            0.0,
            "电池".to_string(),
            vec![],
        );
        assert_eq!(row.threshold_10d_pct, 150.0);
        assert_eq!(row.threshold_30d_pct, 300.0);
        assert_eq!(row.abnormal_count_limit, 3);
        assert!((row.dev_10d_pct - 135.0).abs() < 0.05, "got {}", row.dev_10d_pct);
        assert_eq!(row.trigger_price_cents, 2500);
        assert!(row.headroom_from_last_pct > 6.0 && row.headroom_from_last_pct < 6.8);
        assert!(row.triggers_if_limit_up_today);
        assert_eq!(row.risk_level, RegulatoryRiskLevel::LimitUpTriggers);
        assert_eq!(row.bottleneck_rule, "10日+150%北证偏离");

        // Verify unified BSE-aware severe_abnormal_warning:
        // At +110% (well below BSE 135% = 90% of 150%), severe_abnormal_warning MUST be false!
        let mut bse_110_recs = Vec::new();
        let mut p = 1000u32;
        for (idx, &c) in [1100u32, 1210, 1331, 1464, 1610, 1771, 1948, 2100]
            .iter()
            .enumerate()
        {
            bse_110_recs.push(make_rec(
                &format!("2026-11-{:02}", idx + 2),
                "830799",
                p,
                p,
                c,
                0.0,
                false,
                false,
                0,
                false,
            ));
            p = c;
        }
        let bse_110_engine = GeneMemoryEngine::from_records(bse_110_recs);
        assert!(
            !bse_110_engine.badges("830799").severe_abnormal_warning,
            "BSE30 at +110% must not trigger 100%-board warning"
        );
        // At +135% (90% of BSE 150%), severe_abnormal_warning activates
        assert!(engine.badges("835185").severe_abnormal_warning);
    }

    #[test]
    fn regulatory_headroom_unlimited_new_30d_bottleneck_and_benchmark_mapping() {
        // Benchmark index mapping across all 5 exchange segments
        assert_eq!(benchmark_index_for_stock("601606", BoardType::Main10), ("000001", "上证指数"));
        assert_eq!(benchmark_index_for_stock("688981", BoardType::Star20), ("000688", "科创50"));
        assert_eq!(benchmark_index_for_stock("002189", BoardType::Main10), ("399001", "深证成指"));
        assert_eq!(benchmark_index_for_stock("300414", BoardType::ChiNext20), ("399006", "创业板指"));
        assert_eq!(benchmark_index_for_stock("835185", BoardType::Bse30), ("899050", "北证50"));
        assert_eq!(benchmark_index_for_stock("920001", BoardType::Bse30), ("899050", "北证50"));

        // UnlimitedNew always returns Safe
        let empty = GeneMemoryEngine::new();
        let ipo = empty.evaluate_regulatory_headroom(
            "301999",
            "N测试新股",
            BoardType::UnlimitedNew,
            false,
            1000,
            2500,
            150.0,
            0,
            0.0,
            "半导体".to_string(),
            vec![],
        );
        assert_eq!(ipo.risk_level, RegulatoryRiskLevel::Safe);
        assert!(!ipo.triggers_if_limit_up_today);

        // 30-day slow-trend stock (+185% over 24 days, 10d only ~+55%) -> 30d +200% is tightest bottleneck!
        let mut records = Vec::new();
        let mut prev = 1000u32;
        for idx in 1..=24u32 {
            let close = if idx == 24 {
                2850
            } else {
                ((f64::from(prev) * 1.0445).round() as u32).max(prev + 1)
            };
            records.push(make_rec(
                &format!("2026-09-{idx:02}"),
                "600519",
                prev,
                prev,
                close,
                0.0,
                false,
                false,
                0,
                false,
            ));
            prev = close;
        }
        let engine = GeneMemoryEngine::from_records(records);
        let row = engine.evaluate_regulatory_headroom(
            "600519",
            "贵州茅台",
            BoardType::Main10,
            false,
            2850,
            2900,
            1.75,
            0,
            0.0,
            "白酒".to_string(),
            vec![],
        );
        assert_eq!(row.trigger_price_cents, 3000);
        assert_eq!(row.bottleneck_rule, "30日+200%偏离");
        assert!(row.triggers_if_limit_up_today); // 2850 * 1.10 = 3135 >= 3000
        assert_eq!(row.risk_level, RegulatoryRiskLevel::LimitUpTriggers);
    }

    #[test]
    fn regulatory_headroom_boundary_inputs_always_produce_finite_outputs() {
        // N4: NaN, +/-Infinity, zero, and u32::MAX prices across all statutory boards must NEVER
        // leak non-finite f32 values or map +Infinity trigger prices to 1 cent!
        assert_eq!(ceil_price_cents(f64::INFINITY), u32::MAX);
        assert_eq!(ceil_price_cents(f64::NAN), u32::MAX);
        assert_eq!(ceil_price_cents(f64::NEG_INFINITY), 1);
        assert_eq!(ceil_price_cents(0.5), 1);

        let mut extreme_records = Vec::new();
        for idx in 1..=12u32 {
            let idx_pct = if idx % 3 == 0 {
                f32::NAN
            } else if idx % 3 == 1 {
                f32::INFINITY
            } else {
                f32::NEG_INFINITY
            };
            extreme_records.push(make_rec(
                &format!("2026-10-{idx:02}"),
                "300999",
                1,
                1,
                u32::MAX,
                idx_pct,
                true,
                true,
                idx as u8,
                false,
            ));
        }
        let engine = GeneMemoryEngine::from_records(extreme_records);
        for board in [
            BoardType::Main10,
            BoardType::ChiNext20,
            BoardType::Star20,
            BoardType::Bse30,
        ] {
            for (prev, last, idx_pct) in [
                (0, 100, 0.0),
                (100, 0, 0.0),
                (1, u32::MAX, f32::NAN),
                (u32::MAX, u32::MAX, f32::INFINITY),
                (1000, 1100, f32::NEG_INFINITY),
            ] {
                let row = engine.evaluate_regulatory_headroom(
                    "300999",
                    "极端测试",
                    board,
                    false,
                    prev,
                    last,
                    0.0,
                    1,
                    idx_pct,
                    "测试".to_string(),
                    vec![],
                );
                assert!(row.dev_10d_pct.is_finite());
                assert!(row.dev_30d_pct.is_finite());
                assert!(row.headroom_from_last_pct.is_finite());
                assert!(row.headroom_from_prev_close_pct.is_finite());
            }
        }
    }
}
