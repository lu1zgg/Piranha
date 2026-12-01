//! 90-trading-day self-calibrating stock personality memory (`GeneMemoryEngine`),
//! severe abnormal fluctuation warning detector (Playbook §一.4 & §五.2), and
//! `YesterdayCohort` tracker for overnight premium, promotion rate, `"弱转强"`,
//! and `CutoffDragon` (`卡位龙头`) / `MiniHudSnapshot::retreat_pool` evaluation.

use std::collections::{HashMap, HashSet};

use piranha_proto::{BoardType, StockGeneBadges};
use serde::{Deserialize, Serialize};

use crate::dictionary::{classify_board, normalize_stock_code};
use crate::ring_buffer::TickRingBuffer;

/// Rolling trading-day window retained per stock for `StockGeneBadges` calibration.
pub const MAX_GENE_MEMORY_DAYS: usize = 90;

/// Approaching 10-day `+100%` cumulative deviation redline warning threshold (`+90.0%`).
pub const SEVERE_DEV_10D_WARN_PCT: f32 = 90.0;

/// Approaching 30-day `+200%` cumulative deviation redline warning threshold (`+180.0%`).
pub const SEVERE_DEV_30D_WARN_PCT: f32 = 180.0;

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
    stock_pct: f32,
    index_pct: f32,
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
                b.severe_abnormal_warning =
                    evaluate_severe_abnormal(&[], board, Some(DailyReturnSample { stock_pct: chg, index_pct: idx }));
            }
            return b;
        };

        let mut badges = state.base_badges.clone();
        let board = board_override.unwrap_or(state.board);
        if intraday_change_pct.is_some() || board != state.board {
            let live_sample = intraday_change_pct.map(|chg| DailyReturnSample {
                stock_pct: chg,
                index_pct: intraday_index_change_pct.unwrap_or(0.0),
            });
            badges.severe_abnormal_warning =
                evaluate_severe_abnormal(&state.recent_30d_returns, board, live_sample);
        }
        badges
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
        state.recent_30d_returns.push(DailyReturnSample {
            stock_pct: rec.close_change_pct(),
            index_pct: rec.index_change_pct,
        });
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

/// Evaluates Playbook §一.4 severe abnormal fluctuation warning over recent 10 / 30 trading days:
/// 1. 10-day cumulative deviation >= `+90.0%` (approaching `+100%` redline), OR
/// 2. 30-day cumulative deviation >= `+180.0%` (approaching `+200%` redline), OR
/// 3. Same-direction ordinary abnormal fluctuation trigger count in recent 10 trading days
///    nearing/reaching exchange limit (`Main10`: `>= 3` toward `4x`; `ChiNext20`/`Star20`: `>= 2` toward `3x`).
fn evaluate_severe_abnormal(
    recent_returns: &[DailyReturnSample],
    board: BoardType,
    intraday: Option<DailyReturnSample>,
) -> bool {
    if board == BoardType::UnlimitedNew {
        return false;
    }

    let mut samples = [DailyReturnSample {
        stock_pct: 0.0,
        index_pct: 0.0,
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

    // Check trailing 1..=10 and 1..=30 day cumulative upward deviation ending at the latest session
    let mut stock_factor = 1.0_f64;
    let mut index_factor = 1.0_f64;
    let mut additive_dev = 0.0_f64;

    for back in 0..len {
        let sample = window[len - 1 - back];
        stock_factor *= 1.0 + f64::from(sample.stock_pct) / 100.0;
        index_factor *= 1.0 + f64::from(sample.index_pct) / 100.0;
        additive_dev += f64::from(sample.stock_pct - sample.index_pct);

        let compound_dev = ((stock_factor - 1.0) - (index_factor - 1.0)) * 100.0;
        let effective_dev = compound_dev.max(additive_dev) as f32;
        let span_days = back + 1;

        if span_days <= 10 && effective_dev >= SEVERE_DEV_10D_WARN_PCT {
            return true;
        }
        if span_days <= 30 && effective_dev >= SEVERE_DEV_30D_WARN_PCT {
            return true;
        }
    }

    // Check 10-day ordinary abnormal fluctuation trigger count nearing SSE/SZSE redline
    let (ordinary_threshold_pct, warn_trigger_count): (f32, u8) = match board {
        BoardType::Main10 => (20.0, 3), // 3 triggers in 10d = 1 trigger away from 4x severe redline
        BoardType::ChiNext20 | BoardType::Star20 => (30.0, 2), // 2 triggers in 10d = 1 away from 3x redline
        BoardType::Bse30 | BoardType::UnlimitedNew => return false,
    };

    let start_10 = len.saturating_sub(10);
    let win_10 = &window[start_10..];
    let upward_triggers = count_upward_ordinary_abnormal_triggers(win_10, ordinary_threshold_pct);
    upward_triggers >= warn_trigger_count
}

/// Counts non-overlapping 1..=3 trading-day upward ordinary abnormal triggers (`>= threshold_pct`)
/// within a 10-day window per SSE/SZSE exchange abnormal fluctuation reset rules.
fn count_upward_ordinary_abnormal_triggers(
    win_10: &[DailyReturnSample],
    threshold_pct: f32,
) -> u8 {
    let mut triggers: u8 = 0;
    let mut seg_start = 0usize;

    for i in 0..win_10.len() {
        let min_j = seg_start.max(i.saturating_sub(2));
        let mut triggered_today = false;
        let mut stock_f = 1.0_f64;
        let mut idx_f = 1.0_f64;
        let mut add_dev = 0.0_f64;

        for j in (min_j..=i).rev() {
            let s = win_10[j];
            stock_f *= 1.0 + f64::from(s.stock_pct) / 100.0;
            idx_f *= 1.0 + f64::from(s.index_pct) / 100.0;
            add_dev += f64::from(s.stock_pct - s.index_pct);
            let comp_dev = ((stock_f - 1.0) - (idx_f - 1.0)) * 100.0;
            if (comp_dev.max(add_dev) as f32) >= threshold_pct {
                triggered_today = true;
                break;
            }
        }

        if triggered_today {
            triggers = triggers.saturating_add(1);
            seg_start = i + 1;
        }
    }

    triggers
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
}
