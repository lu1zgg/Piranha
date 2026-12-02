//! Fixed 360-slot zero-allocation `TickRingBuffer`, lunch-seamless multi-window
//! velocity calculator (`10s`/`30s`/`60s`/`180s`), `09:15`–`09:25` call auction
//! retention/signal tracker, and 3-second seal-withdrawal alert FSM + `S/A/B/C` grading.

use piranha_proto::{
    BoardType, CallAuctionRow, FiveLevelBook, SealQualityGrade, SealWithdrawAlert,
    StockTickSnapshot, StrategyConfig,
};

use crate::calendar::{
    effective_trading_ms, format_shanghai_time, shanghai_datetime, shanghai_ms_of_day,
    AFTERNOON_OPEN_MS, CALL_AUCTION_LOCK_MS, CALL_AUCTION_MATCH_MS, CALL_AUCTION_OPEN_MS,
    MORNING_DURATION_MS, MORNING_OPEN_MS, TOTAL_TRADING_DURATION_MS,
};
use chrono::Datelike;
use crate::dictionary::{calc_limit_prices_cents, StockStaticProfile};

/// Fixed ring-buffer slot count per stock (`360 * 500ms = 180s = 3 minutes`).
pub const RING_BUFFER_CAPACITY: usize = 360;

/// Minimum peak seal yuan in the current seal episode required to arm withdrawal alerts (`3000万`).
pub const SEAL_EPISODE_PEAK_MIN_YUAN: f64 = 30_000_000.0;

/// Per-stock debounce cooldown between consecutive seal-withdrawal alerts (`60s`).
pub const SEAL_ALERT_COOLDOWN_MS: i64 = 60_000;

/// Compact `Copy` 500ms tick slot stored inline in `TickRingBuffer` with zero heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CompactTickSlot {
    pub ts_ms: i64,
    pub eff_trading_ms: Option<i64>,
    pub clamped_eff_ms: i32,
    pub last_cents: u32,
    pub high_cents: u32,
    pub low_cents: u32,
    pub vwap_cents: u32,
    pub volume_lots: u64,
    pub turnover_yuan: f64,
    pub bid1_cents: u32,
    pub bid1_lots: u64,
    pub ask1_cents: u32,
    pub ask1_lots: u64,
    pub bid2_lots: u64,
    pub ask2_lots: u64,
}

/// Optional explicit call-auction matched/unmatched volumes when provided directly by upstream feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExplicitAuctionMetrics {
    pub match_price_cents: u32,
    pub matched_lots: u64,
    pub unmatched_bid_lots: u64,
    pub unmatched_ask_lots: u64,
}

/// Inline state tracker for `09:15:00`–`09:25:00` call auction order retention and signals.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CallAuctionTracker {
    pub has_observation: bool,
    pub last_ts_ms: i64,
    pub last_ms_of_day: i64,
    pub match_price_cents: u32,
    pub matched_yuan: f64,
    pub unmatched_bid_yuan: f64,
    pub unmatched_ask_yuan: f64,
    pub pre_0920_peak_unmatched_bid_yuan: f64,
    pub pre_0920_last_unmatched_bid_yuan: f64,
    pub post_0920_first_unmatched_bid_yuan: Option<f64>,
    pub retention_after_0920_pct: f32,
}

/// Real-time seal metrics snapshot computed from the latest `CompactTickSlot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SealMetricsSnapshot {
    pub is_sealed: bool,
    pub seal_amount_yuan: f64,
    pub seal_float_ratio_pct: f32,
    pub seal_turnover_ratio: f32,
    pub withdraw_3s_pct: f32,
    pub grade: SealQualityGrade,
    pub open_count: u8,
    pub first_seal_ts_ms: Option<i64>,
    pub last_seal_ts_ms: Option<i64>,
}

/// Configurable thresholds for `SealAlertFsm`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SealAlertConfig {
    /// Drop threshold: accepts either ratio (`0.40` from `StrategyConfig`) or percentage (`40.0`).
    pub seal_drop_ratio_threshold: f32,
    /// Minimum safe bid1 seal floor in RMB yuan (default `20_000_000.0`).
    pub seal_min_safe_yuan: f64,
}

impl Default for SealAlertConfig {
    fn default() -> Self {
        Self {
            seal_drop_ratio_threshold: 0.40,
            seal_min_safe_yuan: 20_000_000.0,
        }
    }
}

impl SealAlertConfig {
    /// Extracts seal alert thresholds from `StrategyConfig`.
    pub fn from_strategy(cfg: &StrategyConfig) -> Self {
        Self {
            seal_drop_ratio_threshold: cfg.seal_drop_ratio_threshold,
            seal_min_safe_yuan: cfg.seal_min_safe_yuan,
        }
    }

    #[inline]
    fn normalized_drop_pct(&self) -> f32 {
        let raw = self.seal_drop_ratio_threshold.abs();
        if raw <= 1.0 {
            raw * 100.0
        } else {
            raw
        }
    }
}

/// Per-stock finite state machine tracking limit-up seal episodes, open counts, and 3s withdrawal alerts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SealAlertFsm {
    pub in_seal_episode: bool,
    pub episode_peak_seal_yuan: f64,
    pub floor_alert_fired: bool,
    pub last_alert_ts_ms: Option<i64>,
    pub broke_since_last_alert: bool,
    pub first_seal_ts_ms: Option<i64>,
    pub last_seal_ts_ms: Option<i64>,
    pub open_count: u8,
    pub alert_seq: u64,
}

/// Fixed 360-slot per-stock tick buffer with velocity, call-auction, and seal-withdrawal engines.
#[derive(Debug, Clone)]
pub struct TickRingBuffer {
    code: String,
    name: String,
    board: BoardType,
    is_st: bool,
    prev_close_cents: u32,
    open_cents: u32,
    earliest_morning_cents: u32,
    intraday_high_cents: u32,
    intraday_low_cents: u32,
    ever_touched_limit_up: bool,
    limit_up_cents: Option<u32>,
    limit_down_cents: Option<u32>,
    float_mkt_cap_yi: f32,
    prev_was_weak: bool,
    trading_day_key: Option<i32>,
    seal_cfg: SealAlertConfig,
    latest_book: FiveLevelBook,
    slots: [CompactTickSlot; RING_BUFFER_CAPACITY],
    head: usize,
    len: usize,
    auction_tracker: CallAuctionTracker,
    seal_fsm: SealAlertFsm,
}

impl TickRingBuffer {
    /// Creates an empty 360-slot ring buffer for a single stock.
    pub fn new(
        code: impl Into<String>,
        name: impl Into<String>,
        board: BoardType,
        is_st: bool,
        prev_close_cents: u32,
        float_mkt_cap_yi: f32,
    ) -> Self {
        let limits = calc_limit_prices_cents(prev_close_cents, board);
        Self {
            code: code.into(),
            name: name.into(),
            board,
            is_st,
            prev_close_cents,
            open_cents: 0,
            earliest_morning_cents: 0,
            intraday_high_cents: 0,
            intraday_low_cents: 0,
            ever_touched_limit_up: false,
            limit_up_cents: limits.map(|x| x.0),
            limit_down_cents: limits.map(|x| x.1),
            float_mkt_cap_yi,
            prev_was_weak: false,
            trading_day_key: None,
            seal_cfg: SealAlertConfig::default(),
            latest_book: FiveLevelBook::default(),
            slots: [CompactTickSlot::default(); RING_BUFFER_CAPACITY],
            head: 0,
            len: 0,
            auction_tracker: CallAuctionTracker::default(),
            seal_fsm: SealAlertFsm::default(),
        }
    }

    /// Constructs a `TickRingBuffer` directly from a `StockStaticProfile`.
    pub fn from_profile(profile: &StockStaticProfile) -> Self {
        Self::new(
            profile.code.clone(),
            profile.name.clone(),
            profile.board,
            profile.is_st,
            profile.prev_close_cents,
            profile.float_mkt_cap_yi,
        )
    }

    /// Resets intraday ring slots, call auction state, and seal FSM for a new trading day without reallocating.
    pub fn reset_for_trading_day(&mut self, prev_close_cents: u32, prev_was_weak: bool) {
        self.prev_close_cents = prev_close_cents;
        let limits = calc_limit_prices_cents(prev_close_cents, self.board);
        self.limit_up_cents = limits.map(|x| x.0);
        self.limit_down_cents = limits.map(|x| x.1);
        self.open_cents = 0;
        self.earliest_morning_cents = 0;
        self.intraday_high_cents = 0;
        self.intraday_low_cents = 0;
        self.ever_touched_limit_up = false;
        self.prev_was_weak = prev_was_weak;
        self.trading_day_key = None;
        self.latest_book = FiveLevelBook::default();
        self.head = 0;
        self.len = 0;
        self.auction_tracker = CallAuctionTracker::default();
        self.seal_fsm = SealAlertFsm::default();
    }

    /// Marks whether this stock exhibited broken-board or weak high-turnover divergence on `T-1` (for `"弱转强"`).
    pub fn set_prev_was_weak(&mut self, prev_was_weak: bool) {
        self.prev_was_weak = prev_was_weak;
    }

    /// Updates free-float market cap (`亿元`) when static dictionary refreshes.
    pub fn set_float_mkt_cap_yi(&mut self, float_mkt_cap_yi: f32) {
        self.float_mkt_cap_yi = float_mkt_cap_yi;
    }

    /// Hot-reloads `SealAlertConfig` thresholds.
    pub fn update_seal_config(&mut self, cfg: SealAlertConfig) {
        self.seal_cfg = cfg;
    }

    /// Returns the stock code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Returns the stock name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the board classification.
    pub fn board(&self) -> BoardType {
        self.board
    }

    /// Returns `true` if the stock carries an exchange `ST`/`*ST` risk flag.
    pub fn is_st(&self) -> bool {
        self.is_st
    }

    /// Returns previous trading day close in integer cents.
    pub fn prev_close_cents(&self) -> u32 {
        self.prev_close_cents
    }

    /// Returns today's opening price in integer cents (`0` if not yet opened).
    pub fn open_cents(&self) -> u32 {
        self.open_cents
    }

    /// Returns free-float market cap in `亿元`.
    pub fn float_mkt_cap_yi(&self) -> f32 {
        self.float_mkt_cap_yi
    }

    /// Returns `true` if yesterday's cohort flagged weak/broken divergence (`"弱转强"` candidate).
    pub fn prev_was_weak(&self) -> bool {
        self.prev_was_weak
    }

    /// Returns monotonic intraday high price in integer cents observed since `09:25`.
    pub fn intraday_high_cents(&self) -> u32 {
        self.intraday_high_cents
    }

    /// Returns monotonic intraday low price in integer cents observed since `09:25`.
    pub fn intraday_low_cents(&self) -> u32 {
        self.intraday_low_cents
    }

    /// Returns `true` if the stock touched or sealed at its statutory limit-up price today.
    pub fn ever_touched_limit_up(&self) -> bool {
        self.ever_touched_limit_up
    }

    /// Returns the latest five-level bid/ask orderbook snapshot.
    pub fn latest_book(&self) -> &FiveLevelBook {
        &self.latest_book
    }

    /// Returns `(limit_up_cents, limit_down_cents)`.
    pub fn limit_prices_cents(&self) -> (Option<u32>, Option<u32>) {
        (self.limit_up_cents, self.limit_down_cents)
    }

    /// Returns the active `CallAuctionTracker` state.
    pub fn auction_tracker(&self) -> &CallAuctionTracker {
        &self.auction_tracker
    }

    /// Returns the active `SealAlertFsm` state.
    pub fn seal_fsm(&self) -> &SealAlertFsm {
        &self.seal_fsm
    }

    /// Appends a 500ms `StockTickSnapshot` in-place (zero heap allocations unless a `SealWithdrawAlert` fires).
    pub fn push_tick(&mut self, tick: &StockTickSnapshot) -> Option<SealWithdrawAlert> {
        self.push_tick_with_auction(tick, None)
    }

    /// Appends a `StockTickSnapshot` with optional explicit call-auction unmatched volume overrides.
    pub fn push_tick_with_auction(
        &mut self,
        tick: &StockTickSnapshot,
        explicit_auction: Option<ExplicitAuctionMetrics>,
    ) -> Option<SealWithdrawAlert> {
        if let Some(dt) = shanghai_datetime(tick.ts_ms) {
            let day_key = dt.year() * 10_000 + (dt.month() as i32) * 100 + (dt.day() as i32);
            if let Some(prev_day_key) = self.trading_day_key {
                if day_key > prev_day_key {
                    self.open_cents = 0;
                    self.earliest_morning_cents = 0;
                    self.intraday_high_cents = 0;
                    self.intraday_low_cents = 0;
                    self.ever_touched_limit_up = false;
                    self.latest_book = FiveLevelBook::default();
                    self.head = 0;
                    self.len = 0;
                    self.auction_tracker = CallAuctionTracker::default();
                    self.seal_fsm = SealAlertFsm::default();
                    self.trading_day_key = Some(day_key);
                } else if day_key < prev_day_key {
                    return None;
                }
            } else {
                self.trading_day_key = Some(day_key);
            }
        }

        if tick.prev_close_cents > 0 && tick.prev_close_cents != self.prev_close_cents {
            self.prev_close_cents = tick.prev_close_cents;
            let limits = calc_limit_prices_cents(self.prev_close_cents, self.board);
            self.limit_up_cents = limits.map(|x| x.0);
            self.limit_down_cents = limits.map(|x| x.1);
        }
        if tick.open_cents > 0 {
            self.open_cents = tick.open_cents;
        }

        let ms_of_day = shanghai_ms_of_day(tick.ts_ms);
        let eff_trading_ms = effective_trading_ms(tick.ts_ms);
        let clamped_eff_ms = compute_clamped_eff_ms(ms_of_day, eff_trading_ms);
        if eff_trading_ms.is_some() && self.earliest_morning_cents == 0 && tick.last_cents > 0 {
            self.earliest_morning_cents = tick.last_cents;
        }

        let vwap_cents = if tick.vwap_cents > 0 {
            tick.vwap_cents
        } else if tick.volume_lots > 0 && tick.turnover_yuan > 0.0 {
            (tick.turnover_yuan / (tick.volume_lots as f64)).round() as u32
        } else {
            tick.last_cents
        };

        let slot = CompactTickSlot {
            ts_ms: tick.ts_ms,
            eff_trading_ms,
            clamped_eff_ms,
            last_cents: tick.last_cents,
            high_cents: tick.high_cents,
            low_cents: tick.low_cents,
            vwap_cents,
            volume_lots: tick.volume_lots,
            turnover_yuan: tick.turnover_yuan,
            bid1_cents: tick.book.bid_prices_cents[0],
            bid1_lots: tick.book.bid_vols_lots[0],
            ask1_cents: tick.book.ask_prices_cents[0],
            ask1_lots: tick.book.ask_vols_lots[0],
            bid2_lots: tick.book.bid_vols_lots[1],
            ask2_lots: tick.book.ask_vols_lots[1],
        };

        // Insert into fixed 360-slot ring buffer without heap allocation
        if self.len > 0 {
            let latest_idx = (self.head + RING_BUFFER_CAPACITY - 1) % RING_BUFFER_CAPACITY;
            let prev_ts = self.slots[latest_idx].ts_ms;
            if slot.ts_ms < prev_ts {
                return None;
            } else if slot.ts_ms == prev_ts {
                self.slots[latest_idx] = slot;
            } else {
                self.slots[self.head] = slot;
                self.head = (self.head + 1) % RING_BUFFER_CAPACITY;
                if self.len < RING_BUFFER_CAPACITY {
                    self.len += 1;
                }
            }
        } else {
            self.slots[0] = slot;
            self.head = 1;
            self.len = 1;
        }
        self.latest_book.bid_prices_cents = tick.book.bid_prices_cents;
        self.latest_book.bid_vols_lots = tick.book.bid_vols_lots;
        self.latest_book.ask_prices_cents = tick.book.ask_prices_cents;
        self.latest_book.ask_vols_lots = tick.book.ask_vols_lots;

        let in_pre_match_auction = ms_of_day
            .map(|m| (CALL_AUCTION_OPEN_MS..CALL_AUCTION_MATCH_MS).contains(&m))
            .unwrap_or(false);
        let in_match_pause = ms_of_day
            .map(|m| (CALL_AUCTION_MATCH_MS..MORNING_OPEN_MS).contains(&m))
            .unwrap_or(false);
        let is_virtual_crossed_frame = slot.bid1_cents == slot.ask1_cents && slot.bid1_cents > 0;

        if explicit_auction.is_some()
            || in_pre_match_auction
            || (in_match_pause && is_virtual_crossed_frame)
        {
            self.update_call_auction(&slot, ms_of_day.unwrap_or(0), explicit_auction);
        } else if in_match_pause {
            self.update_post_match_pause_auction(&slot, ms_of_day.unwrap_or(CALL_AUCTION_MATCH_MS));
        }

        if in_pre_match_auction {
            return None;
        }

        let obs_high = slot.high_cents.max(slot.last_cents);
        if obs_high > self.intraday_high_cents {
            self.intraday_high_cents = obs_high;
        }
        let obs_low = if slot.low_cents > 0 {
            if slot.last_cents > 0 {
                slot.low_cents.min(slot.last_cents)
            } else {
                slot.low_cents
            }
        } else {
            slot.last_cents
        };
        if obs_low > 0 && (self.intraday_low_cents == 0 || obs_low < self.intraday_low_cents) {
            self.intraday_low_cents = obs_low;
        }
        if let Some(lu) = self.limit_up_cents {
            if obs_high >= lu {
                self.ever_touched_limit_up = true;
            }
        }

        self.evaluate_seal_fsm(&slot)
    }

    /// Number of valid ticks currently buffered (`0..=360`).
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` when no ticks have been buffered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the `k`-th slot back from the newest (`k = 0` is newest, `k = len - 1` is oldest).
    #[inline]
    pub fn slot_from_latest(&self, k: usize) -> Option<&CompactTickSlot> {
        if k >= self.len {
            return None;
        }
        let idx = (self.head + RING_BUFFER_CAPACITY - 1 - k) % RING_BUFFER_CAPACITY;
        Some(&self.slots[idx])
    }

    /// Returns the most recently pushed `CompactTickSlot`.
    #[inline]
    pub fn latest_slot(&self) -> Option<&CompactTickSlot> {
        self.slot_from_latest(0)
    }

    /// Computes intraday change percentage vs `prev_close_cents`.
    pub fn change_pct(&self) -> f32 {
        let Some(latest) = self.latest_slot() else {
            return 0.0;
        };
        if self.prev_close_cents == 0 || latest.last_cents == 0 {
            return 0.0;
        }
        ((latest.last_cents as f64 - self.prev_close_cents as f64)
            / (self.prev_close_cents as f64)
            * 100.0) as f32
    }

    /// Computes sliding-window price velocity (`%`) over `window_secs` effective trading seconds.
    ///
    /// Seamlessly bridges the `11:30`–`13:00` lunch break via `effective_trading_ms`, and falls back
    /// to `open_cents` (or earliest morning tick) when `< window_secs` into the `09:30` morning open.
    pub fn velocity_pct(&self, window_secs: u16) -> f32 {
        if window_secs == 0 || self.len == 0 {
            return 0.0;
        }
        let Some((curr_idx, curr_slot, curr_eff_ms)) = self.latest_continuous_slot() else {
            return 0.0;
        };
        if curr_slot.last_cents == 0 {
            return 0.0;
        }

        let window_ms = i64::from(window_secs) * 1_000;
        let base_cents = self.find_velocity_base_cents(curr_idx, curr_eff_ms, window_ms);
        calc_pct_delta(curr_slot.last_cents, base_cents)
    }

    /// Computes `(10s, 30s, 60s, 180s)` velocities via `O(log len)` binary searches over the 360-slot ring buffer.
    pub fn velocities_all(&self) -> (f32, f32, f32, f32) {
        let Some((curr_idx, curr_slot, curr_eff_ms)) = self.latest_continuous_slot() else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        let curr_cents = curr_slot.last_cents;
        if curr_cents == 0 {
            return (0.0, 0.0, 0.0, 0.0);
        }

        let b10 = self.find_velocity_base_cents(curr_idx, curr_eff_ms, 10_000);
        let b30 = self.find_velocity_base_cents(curr_idx, curr_eff_ms, 30_000);
        let b60 = self.find_velocity_base_cents(curr_idx, curr_eff_ms, 60_000);
        let b180 = self.find_velocity_base_cents(curr_idx, curr_eff_ms, 180_000);

        (
            calc_pct_delta(curr_cents, b10),
            calc_pct_delta(curr_cents, b30),
            calc_pct_delta(curr_cents, b60),
            calc_pct_delta(curr_cents, b180),
        )
    }

    /// Computes RMB turnover traded inside the sliding velocity window (`window_secs`) ending at `now_ms`.
    ///
    /// Defined as `latest.turnover_yuan - base.turnover_yuan`, where `base` is the earliest buffered tick
    /// with `ts_ms >= now_ms - window_secs * 1000`. Returns `0.0` for empty/1-tick buffers, when no
    /// tick falls in the window, or if cumulative turnover counter resets (clamped `>= 0.0`).
    pub fn window_amount_yuan(&self, now_ms: u64, window_secs: u16) -> f64 {
        if self.len < 2 || window_secs == 0 {
            return 0.0;
        }
        let Some(latest) = self.latest_slot() else {
            return 0.0;
        };
        let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
        let window_ms = i64::from(window_secs) * 1_000;
        let cutoff_ms = now_i64.saturating_sub(window_ms);
        if latest.ts_ms < cutoff_ms {
            return 0.0;
        }

        // Baseline = cumulative turnover as of the window start: the newest slot with
        // `ts_ms <= cutoff_ms`. Using the first slot *inside* the window would drop the volume
        // traded between the last pre-window tick and it (up to a full tick interval).
        // Binary search over monotonically decreasing `ts_ms` in `0..self.len` for the first slot
        // with `ts_ms <= cutoff_ms`; when none exists (buffer younger than the window) fall back to
        // the oldest retained slot.
        let mut lo = 0usize;
        let mut hi = self.len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let ts = self.slot_from_latest(mid).map_or(i64::MIN, |s| s.ts_ms);
            if ts > cutoff_ms {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let base_idx = if lo < self.len { lo } else { self.len - 1 };
        let Some(base_slot) = self.slot_from_latest(base_idx) else {
            return 0.0;
        };
        let diff = latest.turnover_yuan - base_slot.turnover_yuan;
        if diff.is_finite() && diff > 0.0 {
            diff
        } else {
            0.0
        }
    }

    /// Exports the current `09:15`–`09:25` `CallAuctionRow` if auction quotes were observed.
    pub fn call_auction_row(&self) -> Option<CallAuctionRow> {
        if !self.auction_tracker.has_observation || self.auction_tracker.match_price_cents == 0 {
            return None;
        }
        let tr = &self.auction_tracker;
        let open_change_pct = if self.prev_close_cents > 0 {
            ((tr.match_price_cents as f64 - self.prev_close_cents as f64)
                / (self.prev_close_cents as f64)
                * 100.0) as f32
        } else {
            0.0
        };

        let is_post_0920 = tr.last_ms_of_day >= CALL_AUCTION_LOCK_MS;
        let is_nuke = self.limit_down_cents == Some(tr.match_price_cents)
            && tr.unmatched_ask_yuan >= 10_000_000.0;

        let is_fake_cancel = is_post_0920
            && tr.pre_0920_peak_unmatched_bid_yuan >= 15_000_000.0
            && tr.retention_after_0920_pct < 30.0;

        let post_0920_growth_base = tr
            .post_0920_first_unmatched_bid_yuan
            .filter(|&v| v > 0.0 && v < tr.unmatched_bid_yuan)
            .or_else(|| {
                (tr.pre_0920_last_unmatched_bid_yuan > 0.0)
                    .then_some(tr.pre_0920_last_unmatched_bid_yuan)
            });

        let growing_strongly_post_0920 = post_0920_growth_base.map_or(false, |base| {
            tr.unmatched_bid_yuan >= 5_000_000.0
                && tr.unmatched_bid_yuan >= base * 1.5
                && (tr.unmatched_bid_yuan - base) >= 3_000_000.0
        });

        let is_rush = is_post_0920
            && tr.unmatched_ask_yuan == 0.0
            && !is_fake_cancel
            && (tr.pre_0920_peak_unmatched_bid_yuan == 0.0 || tr.retention_after_0920_pct >= 50.0)
            && (tr.unmatched_bid_yuan >= 15_000_000.0 || growing_strongly_post_0920);

        let is_weak_to_strong =
            self.prev_was_weak && open_change_pct >= 3.0 && tr.unmatched_bid_yuan > 0.0 && !is_fake_cancel;

        let signal_tag = if is_nuke {
            "核按钮".to_string()
        } else if is_fake_cancel {
            "诱多撤单".to_string()
        } else if is_weak_to_strong {
            "弱转强".to_string()
        } else if is_rush {
            "竞价抢筹".to_string()
        } else {
            String::new()
        };

        Some(CallAuctionRow {
            code: self.code.clone(),
            name: self.name.clone(),
            board: self.board,
            is_st: self.is_st,
            industry_l3: String::new(),
            lead_concepts: Vec::new(),
            match_price_cents: tr.match_price_cents,
            open_change_pct,
            matched_yuan: tr.matched_yuan,
            unmatched_bid_yuan: tr.unmatched_bid_yuan,
            unmatched_ask_yuan: tr.unmatched_ask_yuan,
            retention_after_0920_pct: tr.retention_after_0920_pct,
            signal_tag,
        })
    }

    /// Computes real-time limit-up seal metrics (`seal_amount_yuan`, `seal_float_ratio_pct`,
    /// `seal_turnover_ratio`, `withdraw_3s_pct`, and `SealQualityGrade`).
    pub fn seal_metrics(&self) -> SealMetricsSnapshot {
        let Some(latest) = self.latest_slot() else {
            return SealMetricsSnapshot {
                is_sealed: false,
                seal_amount_yuan: 0.0,
                seal_float_ratio_pct: 0.0,
                seal_turnover_ratio: 0.0,
                withdraw_3s_pct: 0.0,
                grade: SealQualityGrade::GradeC,
                open_count: self.seal_fsm.open_count,
                first_seal_ts_ms: self.seal_fsm.first_seal_ts_ms,
                last_seal_ts_ms: self.seal_fsm.last_seal_ts_ms,
            };
        };

        let is_sealed = is_slot_sealed(latest, self.limit_up_cents);
        if !is_sealed {
            return SealMetricsSnapshot {
                is_sealed: false,
                seal_amount_yuan: 0.0,
                seal_float_ratio_pct: 0.0,
                seal_turnover_ratio: 0.0,
                withdraw_3s_pct: 0.0,
                grade: SealQualityGrade::GradeC,
                open_count: self.seal_fsm.open_count,
                first_seal_ts_ms: self.seal_fsm.first_seal_ts_ms,
                last_seal_ts_ms: self.seal_fsm.last_seal_ts_ms,
            };
        }

        let seal_amount_yuan = slot_seal_yuan(latest);
        let float_mkt_cap_yuan = f64::from(self.float_mkt_cap_yi) * 100_000_000.0;
        let seal_float_ratio_pct = if float_mkt_cap_yuan > 0.0 {
            ((seal_amount_yuan / float_mkt_cap_yuan) * 100.0) as f32
        } else {
            0.0
        };
        let seal_turnover_ratio = if latest.turnover_yuan > 0.0 {
            (seal_amount_yuan / latest.turnover_yuan) as f32
        } else if seal_amount_yuan > 0.0 {
            999.0
        } else {
            0.0
        };
        let (withdraw_3s_pct, _) = self.compute_3s_seal_change(latest.ts_ms, seal_amount_yuan);
        let grade = classify_seal_quality(
            seal_float_ratio_pct,
            seal_turnover_ratio,
            self.seal_fsm.open_count,
        );

        SealMetricsSnapshot {
            is_sealed: true,
            seal_amount_yuan,
            seal_float_ratio_pct,
            seal_turnover_ratio,
            withdraw_3s_pct,
            grade,
            open_count: self.seal_fsm.open_count,
            first_seal_ts_ms: self.seal_fsm.first_seal_ts_ms,
            last_seal_ts_ms: self.seal_fsm.last_seal_ts_ms,
        }
    }

    fn latest_continuous_slot(&self) -> Option<(usize, &CompactTickSlot, i64)> {
        for k in 0..self.len {
            let slot = self.slot_from_latest(k)?;
            if let Some(eff_ms) = slot.eff_trading_ms {
                return Some((k, slot, eff_ms));
            }
        }
        None
    }

    fn find_velocity_base_cents(&self, curr_idx: usize, curr_eff_ms: i64, window_ms: i64) -> u32 {
        let target_eff_ms = curr_eff_ms - window_ms;
        let early_fallback = if self.open_cents > 0 {
            self.open_cents
        } else {
            self.earliest_morning_cents
        };

        if target_eff_ms < 0 && early_fallback > 0 {
            return early_fallback;
        }

        let curr_cents = self
            .slot_from_latest(curr_idx)
            .map(|s| s.last_cents)
            .unwrap_or(0);
        if curr_idx + 1 >= self.len {
            return if target_eff_ms <= 0 && early_fallback > 0 {
                early_fallback
            } else {
                curr_cents
            };
        }

        if target_eff_ms >= 0 {
            // Binary search over monotonically non-increasing `clamped_eff_ms` in `(curr_idx + 1)..self.len`
            let target_i32 = target_eff_ms as i32;
            let mut lo = curr_idx + 1;
            let mut hi = self.len;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let mid_clamped = self.slot_from_latest(mid).map_or(-1, |s| s.clamped_eff_ms);
                if mid_clamped <= target_i32 {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }

            for k in lo..self.len {
                let Some(slot) = self.slot_from_latest(k) else {
                    break;
                };
                if slot.clamped_eff_ms < 0 {
                    break;
                }
                if slot.eff_trading_ms.is_some() && slot.last_cents > 0 {
                    return slot.last_cents;
                }
            }
        }

        if target_eff_ms <= 0 && early_fallback > 0 {
            return early_fallback;
        }

        // Buffer has not yet accumulated `window_ms` of history: binary search for oldest continuous slot (`clamped_eff_ms >= 0`)
        let mut lo = curr_idx + 1;
        let mut hi = self.len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mid_clamped = self.slot_from_latest(mid).map_or(-1, |s| s.clamped_eff_ms);
            if mid_clamped >= 0 {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        // `lo - 1` is the largest index with `clamped_eff_ms >= 0`
        let mut k = lo.saturating_sub(1);
        while k > curr_idx {
            if let Some(slot) = self.slot_from_latest(k) {
                if slot.eff_trading_ms.is_some() && slot.last_cents > 0 {
                    return slot.last_cents;
                }
            }
            k -= 1;
        }

        curr_cents
    }

    fn update_call_auction(
        &mut self,
        slot: &CompactTickSlot,
        ms_of_day: i64,
        explicit: Option<ExplicitAuctionMetrics>,
    ) {
        let (match_price_cents, matched_lots, unmatched_bid_lots, unmatched_ask_lots) =
            if let Some(exp) = explicit {
                (
                    exp.match_price_cents,
                    exp.matched_lots,
                    exp.unmatched_bid_lots,
                    exp.unmatched_ask_lots,
                )
            } else if slot.bid1_cents == slot.ask1_cents && slot.bid1_cents > 0 {
                (
                    slot.bid1_cents,
                    slot.bid1_lots,
                    slot.bid2_lots,
                    slot.ask2_lots,
                )
            } else if slot.bid1_cents > 0 && slot.ask1_cents == 0 {
                (
                    slot.bid1_cents,
                    0,
                    slot.bid1_lots.saturating_add(slot.bid2_lots),
                    0,
                )
            } else if slot.ask1_cents > 0 && slot.bid1_cents == 0 {
                (
                    slot.ask1_cents,
                    0,
                    0,
                    slot.ask1_lots.saturating_add(slot.ask2_lots),
                )
            } else if slot.last_cents > 0 {
                (slot.last_cents, slot.volume_lots, 0, 0)
            } else {
                return;
            };

        if match_price_cents == 0 {
            return;
        }

        let price_f64 = f64::from(match_price_cents);
        let matched_yuan = price_f64 * (matched_lots as f64);
        let unmatched_bid_yuan = price_f64 * (unmatched_bid_lots as f64);
        let unmatched_ask_yuan = price_f64 * (unmatched_ask_lots as f64);

        let tr = &mut self.auction_tracker;
        tr.has_observation = true;
        tr.last_ts_ms = slot.ts_ms;
        tr.last_ms_of_day = ms_of_day;
        tr.match_price_cents = match_price_cents;
        tr.matched_yuan = matched_yuan;
        tr.unmatched_bid_yuan = unmatched_bid_yuan;
        tr.unmatched_ask_yuan = unmatched_ask_yuan;

        if ms_of_day < CALL_AUCTION_LOCK_MS {
            tr.pre_0920_last_unmatched_bid_yuan = unmatched_bid_yuan;
            if unmatched_bid_yuan > tr.pre_0920_peak_unmatched_bid_yuan {
                tr.pre_0920_peak_unmatched_bid_yuan = unmatched_bid_yuan;
            }
            tr.retention_after_0920_pct = if unmatched_bid_yuan > 0.0 { 100.0 } else { 0.0 };
        } else {
            if tr.post_0920_first_unmatched_bid_yuan.is_none() {
                tr.post_0920_first_unmatched_bid_yuan = Some(unmatched_bid_yuan);
            }
            tr.retention_after_0920_pct = if tr.pre_0920_peak_unmatched_bid_yuan > 0.0 {
                ((unmatched_bid_yuan / tr.pre_0920_peak_unmatched_bid_yuan) * 100.0) as f32
            } else if unmatched_bid_yuan > 0.0 {
                100.0
            } else {
                0.0
            };
        }
    }

    fn update_post_match_pause_auction(&mut self, slot: &CompactTickSlot, ms_of_day: i64) {
        if self.auction_tracker.has_observation {
            if self.auction_tracker.matched_yuan == 0.0
                && slot.volume_lots > 0
                && self.auction_tracker.match_price_cents > 0
            {
                self.auction_tracker.matched_yuan =
                    f64::from(self.auction_tracker.match_price_cents) * (slot.volume_lots as f64);
            }
            return;
        }

        let match_price = if self.open_cents > 0 {
            self.open_cents
        } else {
            slot.last_cents
        };
        if match_price == 0 {
            return;
        }

        let matched_lots = slot.volume_lots;
        let unmatched_bid_lots = if slot.bid1_cents == match_price {
            slot.bid1_lots
        } else {
            0
        };
        let unmatched_ask_lots = if slot.ask1_cents == match_price {
            slot.ask1_lots
        } else {
            0
        };

        let price_f64 = f64::from(match_price);
        let matched_yuan = price_f64 * (matched_lots as f64);
        let unmatched_bid_yuan = price_f64 * (unmatched_bid_lots as f64);
        let unmatched_ask_yuan = price_f64 * (unmatched_ask_lots as f64);

        let tr = &mut self.auction_tracker;
        tr.has_observation = true;
        tr.last_ts_ms = slot.ts_ms;
        tr.last_ms_of_day = ms_of_day;
        tr.match_price_cents = match_price;
        tr.matched_yuan = matched_yuan;
        tr.unmatched_bid_yuan = unmatched_bid_yuan;
        tr.unmatched_ask_yuan = unmatched_ask_yuan;
        tr.post_0920_first_unmatched_bid_yuan = Some(unmatched_bid_yuan);
        tr.retention_after_0920_pct = if unmatched_bid_yuan > 0.0 { 100.0 } else { 0.0 };
    }

    fn compute_3s_seal_change(&self, curr_ts_ms: i64, curr_seal_yuan: f64) -> (f32, f64) {
        let mut saw_prev_sealed = false;
        let mut anchor_seal = curr_seal_yuan;
        let mut max_window_seal = curr_seal_yuan;

        for k in 1..self.len {
            let Some(prev) = self.slot_from_latest(k) else {
                break;
            };
            if !is_slot_sealed(prev, self.limit_up_cents) {
                break;
            }
            let prev_seal = slot_seal_yuan(prev);
            saw_prev_sealed = true;
            anchor_seal = prev_seal;
            if prev_seal > max_window_seal {
                max_window_seal = prev_seal;
            }
            if curr_ts_ms - prev.ts_ms >= 3_000 {
                break;
            }
        }

        if !saw_prev_sealed {
            return (0.0, curr_seal_yuan);
        }

        if curr_seal_yuan < max_window_seal && max_window_seal > 0.0 {
            let pct = ((curr_seal_yuan - max_window_seal) / max_window_seal * 100.0) as f32;
            (pct, max_window_seal)
        } else if anchor_seal > 0.0 {
            let pct = ((curr_seal_yuan - anchor_seal) / anchor_seal * 100.0) as f32;
            (pct, anchor_seal)
        } else {
            (0.0, curr_seal_yuan)
        }
    }

    fn evaluate_seal_fsm(&mut self, slot: &CompactTickSlot) -> Option<SealWithdrawAlert> {
        let sealed = is_slot_sealed(slot, self.limit_up_cents);
        if !sealed {
            if self.seal_fsm.in_seal_episode {
                self.seal_fsm.in_seal_episode = false;
                self.seal_fsm.episode_peak_seal_yuan = 0.0;
                self.seal_fsm.floor_alert_fired = false;
                self.seal_fsm.open_count = self.seal_fsm.open_count.saturating_add(1);
                if self.seal_fsm.last_alert_ts_ms.is_some() {
                    self.seal_fsm.broke_since_last_alert = true;
                }
            }
            return None;
        }

        let seal_amount_yuan = slot_seal_yuan(slot);
        if !self.seal_fsm.in_seal_episode {
            self.seal_fsm.in_seal_episode = true;
            self.seal_fsm.episode_peak_seal_yuan = seal_amount_yuan;
            if self.seal_fsm.first_seal_ts_ms.is_none() {
                self.seal_fsm.first_seal_ts_ms = Some(slot.ts_ms);
            }
            self.seal_fsm.last_seal_ts_ms = Some(slot.ts_ms);
        } else if seal_amount_yuan > self.seal_fsm.episode_peak_seal_yuan {
            self.seal_fsm.episode_peak_seal_yuan = seal_amount_yuan;
        }

        if seal_amount_yuan >= self.seal_cfg.seal_min_safe_yuan {
            self.seal_fsm.floor_alert_fired = false;
        }

        // If stock previously broke board and re-sealed strongly above 3000万, clear debounce cooldown
        if self.seal_fsm.broke_since_last_alert
            && self.seal_fsm.episode_peak_seal_yuan >= SEAL_EPISODE_PEAK_MIN_YUAN
        {
            self.seal_fsm.last_alert_ts_ms = None;
            self.seal_fsm.broke_since_last_alert = false;
        }

        if self.seal_fsm.episode_peak_seal_yuan < SEAL_EPISODE_PEAK_MIN_YUAN {
            return None;
        }

        let (withdraw_3s_pct, ref_3s_seal_yuan) =
            self.compute_3s_seal_change(slot.ts_ms, seal_amount_yuan);
        let drop_threshold_pct = self.seal_cfg.normalized_drop_pct();

        let triggered_by_3s = withdraw_3s_pct <= -drop_threshold_pct;
        let below_safe_floor = seal_amount_yuan < self.seal_cfg.seal_min_safe_yuan;
        let triggered_by_floor = below_safe_floor && !self.seal_fsm.floor_alert_fired;

        if !triggered_by_3s && !triggered_by_floor {
            return None;
        }

        if below_safe_floor {
            self.seal_fsm.floor_alert_fired = true;
        }

        let cooldown_elapsed = self
            .seal_fsm
            .last_alert_ts_ms
            .map_or(true, |last_ts| slot.ts_ms - last_ts >= SEAL_ALERT_COOLDOWN_MS);
        if !cooldown_elapsed {
            return None;
        }

        self.seal_fsm.last_alert_ts_ms = Some(slot.ts_ms);
        self.seal_fsm.broke_since_last_alert = false;
        self.seal_fsm.alert_seq += 1;

        let prev_seal_yuan = if triggered_by_3s {
            ref_3s_seal_yuan
        } else {
            ref_3s_seal_yuan.max(self.seal_fsm.episode_peak_seal_yuan)
        };
        let drop_pct = if prev_seal_yuan > 0.0 {
            ((seal_amount_yuan - prev_seal_yuan) / prev_seal_yuan * 100.0) as f32
        } else {
            withdraw_3s_pct
        };
        let time_str = format_shanghai_time(slot.ts_ms);
        let message = format!(
            "{} {} 封单骤减 {:.1}%（{} → {}）",
            self.code,
            self.name,
            drop_pct.abs(),
            format_yuan_compact_zh(prev_seal_yuan),
            format_yuan_compact_zh(seal_amount_yuan),
        );

        Some(SealWithdrawAlert {
            id: format!("seal-{}-{}-{}", self.code, slot.ts_ms, self.seal_fsm.alert_seq),
            ts_ms: slot.ts_ms,
            time_str,
            code: self.code.clone(),
            name: self.name.clone(),
            prev_seal_yuan,
            curr_seal_yuan: seal_amount_yuan,
            drop_pct,
            message,
        })
    }
}

#[inline]
fn compute_clamped_eff_ms(ms_of_day: Option<i64>, eff_trading_ms: Option<i64>) -> i32 {
    if let Some(eff) = eff_trading_ms {
        return eff as i32;
    }
    let Some(m) = ms_of_day else {
        return -1;
    };
    if m < MORNING_OPEN_MS {
        -1
    } else if m <= AFTERNOON_OPEN_MS {
        MORNING_DURATION_MS as i32
    } else {
        TOTAL_TRADING_DURATION_MS as i32 + 1
    }
}

#[inline]
fn is_slot_sealed(slot: &CompactTickSlot, limit_up_cents: Option<u32>) -> bool {
    let Some(limit_up) = limit_up_cents else {
        return false;
    };
    slot.last_cents == limit_up
        && (slot.bid1_cents == limit_up || slot.bid1_cents == 0)
        && slot.ask1_lots == 0
        && slot.bid1_lots > 0
}

#[inline]
fn slot_seal_yuan(slot: &CompactTickSlot) -> f64 {
    let bid_cents = if slot.bid1_cents > 0 {
        slot.bid1_cents
    } else {
        slot.last_cents
    };
    // Exact integer-cent * 100-share-lot product == (bid_cents / 100.0) * (bid1_lots * 100.0) without float drift
    f64::from(bid_cents) * (slot.bid1_lots as f64)
}

#[inline]
fn calc_pct_delta(curr_cents: u32, base_cents: u32) -> f32 {
    if base_cents == 0 || curr_cents == 0 {
        return 0.0;
    }
    ((f64::from(curr_cents) - f64::from(base_cents)) / f64::from(base_cents) * 100.0) as f32
}

/// Formats RMB yuan values cleanly into `亿` / `万` strings for trader alerts.
pub fn format_yuan_compact_zh(yuan: f64) -> String {
    let abs = yuan.abs();
    if abs >= 100_000_000.0 {
        format!("{:.2}亿", yuan / 100_000_000.0)
    } else {
        format!("{:.0}万", yuan / 10_000.0)
    }
}

/// Classifies real-time limit-up seal quality (`S` / `A` / `B` / `C`) per Playbook §五.1:
/// - `GradeS`: `seal_float_ratio_pct >= 5.0` OR (`seal_float_ratio_pct >= 2.5` && `seal_turnover_ratio >= 3.0`)
/// - `GradeA`: `seal_float_ratio_pct >= 2.0` && `seal_turnover_ratio >= 1.0` (with `open_count <= 2`)
/// - `GradeC`: (`seal_float_ratio_pct < 0.5` && `seal_turnover_ratio < 0.3`) OR (`open_count > 2` && `seal_float_ratio_pct < 0.8`)
/// - `GradeB`: otherwise (`0.8% ~ 2.0%` or `open_count <= 2` ordinary divergence board)
#[inline]
pub fn classify_seal_quality(
    seal_float_ratio_pct: f32,
    seal_turnover_ratio: f32,
    open_count: u8,
) -> SealQualityGrade {
    if seal_float_ratio_pct >= 5.0 || (seal_float_ratio_pct >= 2.5 && seal_turnover_ratio >= 3.0) {
        SealQualityGrade::GradeS
    } else if seal_float_ratio_pct >= 2.0 && seal_turnover_ratio >= 1.0 && open_count <= 2 {
        SealQualityGrade::GradeA
    } else if (seal_float_ratio_pct < 0.5 && seal_turnover_ratio < 0.3)
        || (open_count > 2 && seal_float_ratio_pct < 0.8)
    {
        SealQualityGrade::GradeC
    } else {
        SealQualityGrade::GradeB
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::shanghai_ts_ms;
    use piranha_proto::FiveLevelBook;

    fn make_tick(
        code: &str,
        name: &str,
        board: BoardType,
        ts_ms: i64,
        prev_close_cents: u32,
        open_cents: u32,
        last_cents: u32,
        turnover_yuan: f64,
        book: FiveLevelBook,
    ) -> StockTickSnapshot {
        StockTickSnapshot {
            code: code.to_string(),
            name: name.to_string(),
            board,
            is_st: false,
            ts_ms,
            prev_close_cents,
            open_cents,
            high_cents: last_cents.max(open_cents),
            low_cents: last_cents.min(open_cents.max(1)),
            last_cents,
            volume_lots: (turnover_yuan / (last_cents.max(1) as f64)).round() as u64,
            turnover_yuan,
            vwap_cents: last_cents,
            book,
        }
    }

    #[test]
    fn velocity_10s_30s_60s_180s_across_lunch_break_and_early_open_fallback() {
        let mut buf = TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1000, 50.0);
        let t = |h, m, s| shanghai_ts_ms(2026, 12, 1, h, m, s, 0).unwrap();

        // 1. Early-morning surge (< 60s into morning session): 09:30:00 opens 10.00, 09:30:10 -> 10.20, 09:30:20 -> 10.80
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 30, 0),
            1000,
            1000,
            1000,
            5_000_000.0,
            FiveLevelBook::default(),
        ));
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 30, 10),
            1000,
            1000,
            1020,
            8_000_000.0,
            FiveLevelBook::default(),
        ));
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 30, 20),
            1000,
            1000,
            1080,
            15_000_000.0,
            FiveLevelBook::default(),
        ));

        // At 09:30:20: 10s lookback hits 09:30:10 (10.20 -> 10.80 = +5.88%),
        // while 30s/60s/180s fall back cleanly to open_cents (10.00 -> 10.80 = +8.00%)!
        let v10_open = buf.velocity_pct(10);
        let v30_open = buf.velocity_pct(30);
        let v60_open = buf.velocity_pct(60);
        let v180_open = buf.velocity_pct(180);
        assert!((v10_open - 5.88235).abs() < 0.02);
        assert!((v30_open - 8.0).abs() < 0.01);
        assert!((v60_open - 8.0).abs() < 0.01);
        assert!((v180_open - 8.0).abs() < 0.01);

        // 2. Cross-lunch continuity: 11:27:30 (10.00), 11:29:30 (10.00), 11:30:00 (10.10),
        //    13:00:00 (10.20), 13:00:20 (10.30), 13:00:30 (10.55)
        let mut lunch_buf =
            TickRingBuffer::new("300414", "中光防雷", BoardType::ChiNext20, false, 1000, 35.0);
        for (hms, price_cents) in [
            ((11, 27, 30), 1000),
            ((11, 29, 30), 1000),
            ((11, 30, 0), 1010),
            ((12, 15, 0), 1010), // midday static echo during lunch break
            ((13, 0, 0), 1020),
            ((13, 0, 20), 1030),
            ((13, 0, 30), 1055),
        ] {
            lunch_buf.push_tick(&make_tick(
                "300414",
                "中光防雷",
                BoardType::ChiNext20,
                t(hms.0, hms.1, hms.2),
                1000,
                1000,
                price_cents,
                20_000_000.0,
                FiveLevelBook::default(),
            ));
        }

        // At 13:00:30 (eff = 7_230_000):
        // - 10s ago -> 13:00:20 (1030 -> 1055 = +2.427%)
        // - 30s ago -> 13:00:00 (eff 7_200_000: 1020 -> 1055 = +3.431%)
        // - 60s ago -> 11:29:30 (eff 7_170_000: 1000 -> 1055 = +5.50%)
        // - 180s ago -> 11:27:30 (eff 7_050_000: 1000 -> 1055 = +5.50%)
        let (v10, v30, v60, v180) = lunch_buf.velocities_all();
        assert!((v10 - 2.427).abs() < 0.02);
        assert!((v30 - 3.431).abs() < 0.02);
        assert!((v60 - 5.50).abs() < 0.01);
        assert!((v180 - 5.50).abs() < 0.01);
        assert!((lunch_buf.velocity_pct(60) - 5.50).abs() < 0.01);
    }

    #[test]
    fn call_auction_091955_vs_092005_classifies_rush_weak_to_strong_cancel_and_nuke() {
        let t = |h, m, s| shanghai_ts_ms(2026, 12, 1, h, m, s, 0).unwrap();

        // Case 1: 竞价抢筹 (09:19:55 unmatched 16M -> 09:20:05 unmatched 22M, ask2=0)
        let mut rush_buf =
            TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1736, 50.1);
        rush_buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 19, 55),
            1736,
            1910,
            1910,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1910, 0, 0, 0, 0],
                bid_vols_lots: [5_000, 8_400, 0, 0, 0], // matched ~9.55M, unmatched bid ~16.04M
                ask_prices_cents: [1910, 0, 0, 0, 0],
                ask_vols_lots: [5_000, 0, 0, 0, 0],
            },
        ));
        rush_buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 20, 5),
            1736,
            1910,
            1910,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1910, 0, 0, 0, 0],
                bid_vols_lots: [6_000, 11_520, 0, 0, 0], // unmatched bid ~22.00M
                ask_prices_cents: [1910, 0, 0, 0, 0],
                ask_vols_lots: [6_000, 0, 0, 0, 0],
            },
        ));
        let rush_row = rush_buf.call_auction_row().unwrap();
        assert_eq!(rush_row.signal_tag, "竞价抢筹");
        assert!(rush_row.retention_after_0920_pct > 130.0);
        assert!(rush_row.unmatched_bid_yuan >= 21_000_000.0);
        assert_eq!(rush_row.unmatched_ask_yuan, 0.0);

        // Case 2: Fake pre-09:20 order cancelled before 09:20:05 (66M -> 2M)
        let mut fake_buf =
            TickRingBuffer::new("002265", "建设工业", BoardType::Main10, false, 2000, 98.0);
        fake_buf.push_tick(&make_tick(
            "002265",
            "建设工业",
            BoardType::Main10,
            t(9, 19, 50),
            2000,
            2200,
            2200,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [2200, 0, 0, 0, 0],
                bid_vols_lots: [2_000, 30_000, 0, 0, 0], // unmatched bid 66M
                ask_prices_cents: [2200, 0, 0, 0, 0],
                ask_vols_lots: [2_000, 0, 0, 0, 0],
            },
        ));
        fake_buf.push_tick(&make_tick(
            "002265",
            "建设工业",
            BoardType::Main10,
            t(9, 20, 5),
            2000,
            2020,
            2020,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [2020, 0, 0, 0, 0],
                bid_vols_lots: [2_000, 1_000, 0, 0, 0], // unmatched bid 2.02M
                ask_prices_cents: [2020, 0, 0, 0, 0],
                ask_vols_lots: [2_000, 0, 0, 0, 0],
            },
        ));
        let fake_row = fake_buf.call_auction_row().unwrap();
        assert!(fake_row.retention_after_0920_pct < 5.0);
        assert_eq!(fake_row.signal_tag, "诱多撤单");

        // Case 3: 弱转强 (prev_was_weak = true, opens >= +3.0% with positive unmatched bid)
        let mut wts_buf =
            TickRingBuffer::new("600150", "中国船舶", BoardType::Main10, false, 1000, 120.0);
        wts_buf.set_prev_was_weak(true);
        wts_buf.push_tick(&make_tick(
            "600150",
            "中国船舶",
            BoardType::Main10,
            t(9, 20, 10),
            1000,
            1045,
            1045,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1045, 0, 0, 0, 0],
                bid_vols_lots: [8_000, 4_500, 0, 0, 0], // +4.5% open, ~4.7M unmatched bid
                ask_prices_cents: [1045, 0, 0, 0, 0],
                ask_vols_lots: [8_000, 0, 0, 0, 0],
            },
        ));
        let wts_row = wts_buf.call_auction_row().unwrap();
        assert_eq!(wts_row.signal_tag, "弱转强");
        assert!((wts_row.open_change_pct - 4.5).abs() < 0.05);

        // Case 4: 核按钮 (match_price == limit_down_cents and unmatched ask >= 10,000,000)
        let mut nuke_buf =
            TickRingBuffer::new("002500", "山西证券", BoardType::Main10, false, 1000, 80.0);
        nuke_buf.push_tick_with_auction(
            &make_tick(
                "002500",
                "山西证券",
                BoardType::Main10,
                t(9, 21, 0),
                1000,
                900,
                900,
                0.0,
                FiveLevelBook::default(),
            ),
            Some(ExplicitAuctionMetrics {
                match_price_cents: 900, // 10.00 -> 9.00 limit down
                matched_lots: 1_200,
                unmatched_bid_lots: 0,
                unmatched_ask_lots: 20_000, // 18,000,000 RMB unmatched ask
            }),
        );
        let nuke_row = nuke_buf.call_auction_row().unwrap();
        assert_eq!(nuke_row.signal_tag, "核按钮");
        assert!(nuke_row.unmatched_ask_yuan >= 18_000_000.0);
    }

    #[test]
    fn seal_alert_fsm_triggers_on_66pct_drop_debounces_60s_and_grades_s_a_b_c() {
        // S / A / B / C SealQualityGrade per Playbook §五.1
        assert_eq!(classify_seal_quality(5.2, 1.1, 0), SealQualityGrade::GradeS);
        assert_eq!(classify_seal_quality(2.8, 3.2, 0), SealQualityGrade::GradeS);
        assert_eq!(classify_seal_quality(3.72, 1.85, 0), SealQualityGrade::GradeA);
        assert_eq!(classify_seal_quality(1.2, 0.8, 1), SealQualityGrade::GradeB);
        assert_eq!(classify_seal_quality(0.35, 0.2, 0), SealQualityGrade::GradeC);

        // At 20.00 RMB (2000 cents, prev_close 1818): 71_000 lots = 142,000,000 RMB (1.42亿);
        // 24_000 lots = 48,000,000 RMB (4800万, -66.20% drop)!
        let mut buf = TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1818, 50.0);
        let base_ts = shanghai_ts_ms(2026, 12, 1, 10, 0, 0, 0).unwrap();

        let sealed_book = |bid1_lots: u64| FiveLevelBook {
            bid_prices_cents: [2000, 1999, 1998, 1997, 1996],
            bid_vols_lots: [bid1_lots, 2_000, 1_500, 1_000, 800],
            ask_prices_cents: [0, 0, 0, 0, 0],
            ask_vols_lots: [0, 0, 0, 0, 0],
        };

        // t = 0: sealed with 1.42亿 (71_000 lots * 2000 cents = 142_000_000 yuan)
        let a0 = buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            base_ts,
            1818,
            1850,
            2000,
            60_000_000.0,
            sealed_book(71_000),
        ));
        assert!(a0.is_none());
        let m0 = buf.seal_metrics();
        assert!(m0.is_sealed);
        assert_eq!(m0.seal_amount_yuan, 142_000_000.0);
        // seal_float_ratio = 1.42亿 / 50亿 = 2.84%, seal_turnover = 1.42亿 / 0.6亿 = 2.36 -> GradeA
        assert_eq!(m0.grade, SealQualityGrade::GradeA);

        // t = 2500ms: drops to 4800万 (24_000 lots * 2000 = 48_000_000 yuan, -66.2% <= -40%) -> MUST emit alert!
        let a1 = buf
            .push_tick(&make_tick(
                "002189",
                "中光学",
                BoardType::Main10,
                base_ts + 2_500,
                1818,
                1850,
                2000,
                65_000_000.0,
                sealed_book(24_000),
            ))
            .expect("should emit SealWithdrawAlert on -66.2% drop");
        assert_eq!(a1.prev_seal_yuan, 142_000_000.0);
        assert_eq!(a1.curr_seal_yuan, 48_000_000.0);
        assert!((a1.drop_pct - (-66.197)).abs() < 0.05);
        assert!(a1.message.contains("1.42亿 → 4800万"));

        // t = 3000ms: drops further to 1500万 (< 2000万 floor) within 60s cooldown -> MUST be suppressed!
        let a2 = buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            base_ts + 3_000,
            1818,
            1850,
            2000,
            70_000_000.0,
            sealed_book(7_500),
        ));
        assert!(a2.is_none(), "60s cooldown must suppress duplicate alert");

        // t = 10_000ms: fully breaks board (price drops to 19.80, ask1 > 0)
        let broken_book = FiveLevelBook {
            bid_prices_cents: [1980, 1979, 0, 0, 0],
            bid_vols_lots: [1_500, 1_000, 0, 0, 0],
            ask_prices_cents: [1985, 2000, 0, 0, 0],
            ask_vols_lots: [2_000, 5_000, 0, 0, 0],
        };
        assert!(buf
            .push_tick(&make_tick(
                "002189",
                "中光学",
                BoardType::Main10,
                base_ts + 10_000,
                1818,
                1850,
                1980,
                85_000_000.0,
                broken_book,
            ))
            .is_none());
        assert_eq!(buf.seal_metrics().open_count, 1);

        // t = 20_000ms: re-seals strongly at 8000万 (>= 3000万 resets debounce!), then drops to 1600万 at t = 22_000ms -> alerts immediately!
        assert!(buf
            .push_tick(&make_tick(
                "002189",
                "中光学",
                BoardType::Main10,
                base_ts + 20_000,
                1818,
                1850,
                2000,
                95_000_000.0,
                sealed_book(40_000), // 80,000,000 yuan
            ))
            .is_none());
        let a3 = buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            base_ts + 22_000,
            1818,
            1850,
            2000,
            98_000_000.0,
            sealed_book(8_000), // 16,000,000 yuan (-80% and < 2000万)
        ));
        assert!(
            a3.is_some(),
            "full break + re-seal >= 3000万 must reset cooldown and alert again"
        );
    }

    #[test]
    fn seal_alert_fsm_triggers_on_slow_erosion_below_20m_safe_floor_and_after_60s_cooldown() {
        let mut buf = TickRingBuffer::new("600760", "中航沈飞", BoardType::Main10, false, 1818, 80.0);
        let base_ts = shanghai_ts_ms(2026, 12, 1, 13, 30, 0, 0).unwrap();
        let sealed_book = |bid1_lots: u64| FiveLevelBook {
            bid_prices_cents: [2000, 0, 0, 0, 0],
            bid_vols_lots: [bid1_lots, 0, 0, 0, 0],
            ask_prices_cents: [0, 0, 0, 0, 0],
            ask_vols_lots: [0, 0, 0, 0, 0],
        };

        // Seals at 3200万 (>= 3000万 peak), then slowly steps down 2600万 -> 2200万 -> 1900万 over 12 seconds
        // (each 3s step is < 40%, so ONLY the < 2000万 floor triggers at 1900万!)
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts,
                1818,
                1900,
                2000,
                100_000_000.0,
                sealed_book(16_000), // 32M
            ))
            .is_none());
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 4_000,
                1818,
                1900,
                2000,
                105_000_000.0,
                sealed_book(13_000), // 26M (-18.75%)
            ))
            .is_none());
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 8_000,
                1818,
                1900,
                2000,
                110_000_000.0,
                sealed_book(11_000), // 22M (-15.38%)
            ))
            .is_none());
        let floor_alert = buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts + 12_000,
            1818,
            1900,
            2000,
            115_000_000.0,
            sealed_book(9_500), // 19M (< 20M floor!)
        ));
        assert!(floor_alert.is_some());

        // Refills to 60M at t = 40s, then drops to 30M (-50%) at t = 75s (>= 60s after t = 12s) -> alerts again!
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 40_000,
                1818,
                1900,
                2000,
                120_000_000.0,
                sealed_book(30_000), // 60M
            ))
            .is_none());
        let post_cooldown_alert = buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts + 75_000,
            1818,
            1900,
            2000,
            125_000_000.0,
            sealed_book(15_000), // 30M (-50% within 3s window vs 60M)
        ));
        assert!(post_cooldown_alert.is_some());
    }

    #[test]
    fn ring_buffer_wraps_cleanly_past_360_slots() {
        let mut buf =
            TickRingBuffer::new("000001", "平安银行", BoardType::Main10, false, 1000, 2000.0);
        let t0 = shanghai_ts_ms(2026, 12, 1, 9, 30, 0, 0).unwrap();
        for i in 0..500u32 {
            let ts = t0 + i64::from(i) * 500;
            buf.push_tick(&make_tick(
                "000001",
                "平安银行",
                BoardType::Main10,
                ts,
                1000,
                1000,
                1000 + (i / 10),
                1_000_000.0 * f64::from(i + 1),
                FiveLevelBook::default(),
            ));
        }
        assert_eq!(buf.len(), RING_BUFFER_CAPACITY);
        assert_eq!(buf.latest_slot().unwrap().ts_ms, t0 + 499 * 500);
        assert_eq!(
            buf.slot_from_latest(RING_BUFFER_CAPACITY - 1).unwrap().ts_ms,
            t0 + 140 * 500
        );
    }

    #[test]
    fn early_open_fallback_without_open_cents_and_auto_day_rollover_and_1910_seal() {
        // 1. open_cents == 0 fallback to earliest morning tick + multi-day rollover
        let mut buf = TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1736, 50.1);
        let d1 = |h, m, s| shanghai_ts_ms(2026, 12, 1, h, m, s, 0).unwrap();
        let d2 = |h, m, s| shanghai_ts_ms(2026, 12, 2, h, m, s, 0).unwrap();

        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            d1(9, 30, 2),
            1736,
            0, // open_cents omitted in early feed
            1750,
            3_000_000.0,
            FiveLevelBook::default(),
        ));
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            d1(9, 30, 20),
            1736,
            0,
            1910,
            18_000_000.0,
            FiveLevelBook {
                bid_prices_cents: [1910, 0, 0, 0, 0],
                bid_vols_lots: [74_346, 0, 0, 0, 0], // ~1.42亿 at 19.10 RMB
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            },
        ));
        // 60s velocity at 09:30:20 falls back to 09:30:02 earliest morning tick (1750 -> 1910 = +9.143%)
        assert!((buf.velocity_pct(60) - 9.14285).abs() < 0.02);

        // At 09:30:22.500 drops from ~1.42亿 (74_346 * 1910) to ~4800万 (25_131 * 1910 = 48_000_210) -> -66.20% alert!
        let alert_1910 = buf
            .push_tick(&make_tick(
                "002189",
                "中光学",
                BoardType::Main10,
                d1(9, 30, 20) + 2_500,
                1736,
                1750,
                1910,
                22_000_000.0,
                FiveLevelBook {
                    bid_prices_cents: [1910, 0, 0, 0, 0],
                    bid_vols_lots: [25_131, 0, 0, 0, 0],
                    ask_prices_cents: [0, 0, 0, 0, 0],
                    ask_vols_lots: [0, 0, 0, 0, 0],
                },
            ))
            .expect("19.10 seal drop from 1.42亿 to 4800万 must emit alert");
        assert!((alert_1910.drop_pct - (-66.197)).abs() < 0.05);

        // 2. Day 2 automatic rollover + post-09:20 strong growth (< 15M absolute, > 1.5x & +3M delta -> 竞价抢筹)
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            d2(9, 19, 55),
            1910,
            2000,
            2000,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [2000, 0, 0, 0, 0],
                bid_vols_lots: [2_000, 3_000, 0, 0, 0], // unmatched bid = 6.00M
                ask_prices_cents: [2000, 0, 0, 0, 0],
                ask_vols_lots: [2_000, 0, 0, 0, 0],
            },
        ));
        assert_eq!(buf.len(), 1, "new trading day must auto-reset ring slots");
        assert_eq!(buf.seal_metrics().open_count, 0);

        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            d2(9, 20, 15),
            1910,
            2000,
            2000,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [2000, 0, 0, 0, 0],
                bid_vols_lots: [2_500, 5_500, 0, 0, 0], // unmatched bid = 11.00M (+83% post-09:20 growth)
                ask_prices_cents: [2000, 0, 0, 0, 0],
                ask_vols_lots: [2_500, 0, 0, 0, 0],
            },
        ));
        let d2_auction = buf.call_auction_row().unwrap();
        assert_eq!(d2_auction.signal_tag, "竞价抢筹");
    }

    #[test]
    fn post_match_0925_uncrossed_book_preserves_rush_and_weak_to_strong_signals() {
        let t = |h, m, s| shanghai_ts_ms(2026, 12, 1, h, m, s, 0).unwrap();

        // 1. "竞价抢筹" at 09:24:55 must survive 09:25:05 uncrossed continuous book (bid1 < ask1)
        let mut rush_buf =
            TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1736, 50.1);
        rush_buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 19, 55),
            1736,
            1880,
            1880,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1880, 0, 0, 0, 0],
                bid_vols_lots: [5_000, 9_000, 0, 0, 0],
                ask_prices_cents: [1880, 0, 0, 0, 0],
                ask_vols_lots: [5_000, 0, 0, 0, 0],
            },
        ));
        rush_buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 24, 55),
            1736,
            1890,
            1890,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1890, 0, 0, 0, 0],
                bid_vols_lots: [6_500, 12_000, 0, 0, 0], // unmatched bid = 22.68M, ask = 0
                ask_prices_cents: [1890, 0, 0, 0, 0],
                ask_vols_lots: [6_500, 0, 0, 0, 0],
            },
        ));
        assert_eq!(rush_buf.call_auction_row().unwrap().signal_tag, "竞价抢筹");

        // At 09:25:05 Level-1 switches to uncrossed continuous book (bid1 = 1889 < ask1 = 1891, ask2 > 0)
        rush_buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 25, 5),
            1736,
            1890,
            1890,
            12_285_000.0,
            FiveLevelBook {
                bid_prices_cents: [1889, 1888, 1887, 0, 0],
                bid_vols_lots: [1_200, 800, 500, 0, 0],
                ask_prices_cents: [1891, 1892, 1893, 0, 0],
                ask_vols_lots: [900, 3_500, 2_000, 0, 0],
            },
        ));
        let rush_after_0925 = rush_buf.call_auction_row().unwrap();
        assert_eq!(rush_after_0925.signal_tag, "竞价抢筹");
        assert_eq!(rush_after_0925.match_price_cents, 1890);
        assert_eq!(rush_after_0925.unmatched_bid_yuan, 1890.0 * 12_000.0);
        assert_eq!(rush_after_0925.unmatched_ask_yuan, 0.0);

        // 2. "弱转强" at 09:24:50 (one-sided pre-match bid with matched_yuan == 0) survives 09:25:05
        //    uncrossed continuous book and backfills matched_yuan from slot.volume_lots!
        let mut wts_buf =
            TickRingBuffer::new("600150", "中国船舶", BoardType::Main10, false, 1000, 120.0);
        wts_buf.set_prev_was_weak(true);
        wts_buf.push_tick(&make_tick(
            "600150",
            "中国船舶",
            BoardType::Main10,
            t(9, 24, 50),
            1000,
            1045,
            1045,
            0.0,
            FiveLevelBook {
                bid_prices_cents: [1045, 0, 0, 0, 0],
                bid_vols_lots: [5_000, 0, 0, 0, 0], // one-sided bid -> matched_yuan = 0, unmatched_bid = 5.225M
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            },
        ));
        assert_eq!(wts_buf.call_auction_row().unwrap().signal_tag, "弱转强");
        assert_eq!(wts_buf.call_auction_row().unwrap().matched_yuan, 0.0);

        let mut post_match_tick = make_tick(
            "600150",
            "中国船舶",
            BoardType::Main10,
            t(9, 25, 5),
            1000,
            1045,
            1045,
            8_360_000.0,
            FiveLevelBook {
                bid_prices_cents: [1044, 1043, 0, 0, 0],
                bid_vols_lots: [1_100, 900, 0, 0, 0],
                ask_prices_cents: [1046, 1047, 0, 0, 0],
                ask_vols_lots: [1_400, 1_800, 0, 0, 0],
            },
        );
        post_match_tick.volume_lots = 8_000;
        wts_buf.push_tick(&post_match_tick);
        let wts_after_0925 = wts_buf.call_auction_row().unwrap();
        assert_eq!(wts_after_0925.signal_tag, "弱转强");
        assert_eq!(wts_after_0925.unmatched_bid_yuan, 1045.0 * 5_000.0);
        assert_eq!(wts_after_0925.matched_yuan, 1045.0 * 8_000.0);

        // 3. Cold-start at 09:26:00 with no prior 09:15–09:25 ticks uses volume_lots and exact match_price book levels
        let mut cold_nuke =
            TickRingBuffer::new("002500", "山西证券", BoardType::Main10, false, 1000, 80.0);
        let mut cold_tick = make_tick(
            "002500",
            "山西证券",
            BoardType::Main10,
            t(9, 26, 0),
            1000,
            900,
            900,
            1_800_000.0,
            FiveLevelBook {
                bid_prices_cents: [0, 0, 0, 0, 0],
                bid_vols_lots: [0, 0, 0, 0, 0],
                ask_prices_cents: [900, 901, 0, 0, 0],
                ask_vols_lots: [15_000, 2_000, 0, 0, 0], // 13.5M residual ask at limit_down 900
            },
        );
        cold_tick.volume_lots = 2_000;
        cold_nuke.push_tick(&cold_tick);
        let cold_row = cold_nuke.call_auction_row().unwrap();
        assert_eq!(cold_row.signal_tag, "核按钮");
        assert_eq!(cold_row.matched_yuan, 900.0 * 2_000.0);
        assert_eq!(cold_row.unmatched_ask_yuan, 900.0 * 15_000.0);
    }

    #[test]
    fn edge_triggered_safe_floor_does_not_refire_stationary_seal_and_rejects_below_limit_bid1() {
        let mut buf =
            TickRingBuffer::new("600760", "中航沈飞", BoardType::Main10, false, 1818, 80.0);
        let base_ts = shanghai_ts_ms(2026, 12, 1, 10, 30, 0, 0).unwrap();

        // 1. Lower-price bid1 (1998 < limit_up 2000) when last_cents == 2000 & ask1_lots == 0 must NOT count as sealed!
        buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts,
            1818,
            1900,
            2000,
            80_000_000.0,
            FiveLevelBook {
                bid_prices_cents: [1998, 1997, 0, 0, 0],
                bid_vols_lots: [50_000, 2_000, 0, 0, 0],
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            },
        ));
        assert!(
            !buf.seal_metrics().is_sealed,
            "bid1_cents < limit_up_cents must never be misclassified as a limit-up seal"
        );

        // 2. Genuine seal at 32M, erodes to 19M (< 20M floor) -> fires once, then stays silent while stationary!
        let sealed_book = |bid1_lots: u64| FiveLevelBook {
            bid_prices_cents: [2000, 1999, 0, 0, 0],
            bid_vols_lots: [bid1_lots, 1_000, 0, 0, 0],
            ask_prices_cents: [0, 0, 0, 0, 0],
            ask_vols_lots: [0, 0, 0, 0, 0],
        };

        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 1_000,
                1818,
                1900,
                2000,
                85_000_000.0,
                sealed_book(16_000), // 32M
            ))
            .is_none());
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 5_000,
                1818,
                1900,
                2000,
                90_000_000.0,
                sealed_book(12_000), // 24M (-25%)
            ))
            .is_none());
        let first_floor_alert = buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts + 10_000,
            1818,
            1900,
            2000,
            92_000_000.0,
            sealed_book(9_500), // 19M (< 20M floor, -20.8% 3s) -> fires once!
        ));
        assert!(first_floor_alert.is_some());

        // Stationary 19M seal past 60s, 120s, and 180s cooldown marks MUST NOT re-fire false alerts!
        for dt_ms in [72_000_i64, 75_000, 135_000, 196_000] {
            let repeat = buf.push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + dt_ms,
                1818,
                1900,
                2000,
                95_000_000.0,
                sealed_book(9_500), // still 19M
            ));
            assert!(
                repeat.is_none(),
                "stationary 19M seal must not re-fire floor alert at +{}ms",
                dt_ms
            );
        }

        // Genuine new 3s cliff-drop from 19M -> 9M (-52.6%) at +198s DOES fire via triggered_by_3s!
        let cliff_alert = buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts + 198_000,
            1818,
            1900,
            2000,
            96_000_000.0,
            sealed_book(4_500), // 9M (-52.6% in 2s)
        ));
        assert!(cliff_alert.is_some());

        // Recovery >= 20M (24M) re-arms floor_alert_fired so a subsequent slow drop to 18M after cooldown fires again!
        assert!(buf
            .push_tick(&make_tick(
                "600760",
                "中航沈飞",
                BoardType::Main10,
                base_ts + 260_000,
                1818,
                1900,
                2000,
                100_000_000.0,
                sealed_book(12_000), // 24M >= 20M re-arms floor
            ))
            .is_none());
        let rearmed_floor_alert = buf.push_tick(&make_tick(
            "600760",
            "中航沈飞",
            BoardType::Main10,
            base_ts + 265_000,
            1818,
            1900,
            2000,
            102_000_000.0,
            sealed_book(9_000), // 18M (< 20M, -25% in 5s) -> fires via re-armed floor!
        ));
        assert!(rearmed_floor_alert.is_some());
    }

    #[test]
    fn window_amount_yuan_handles_boundaries_empty_single_tick_and_counter_resets() {
        let t = |h, m, s, ms| shanghai_ts_ms(2026, 12, 1, h, m, s, ms).unwrap();
        let mut buf = TickRingBuffer::new("002189", "中光学", BoardType::Main10, false, 1000, 50.0);

        // 1. Empty buffer returns 0.0
        assert_eq!(buf.window_amount_yuan(t(9, 31, 0, 0) as u64, 60), 0.0);

        // 2. Single-tick buffer returns 0.0
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 30, 0, 0),
            1000,
            1000,
            1010,
            10_000_000.0,
            FiveLevelBook::default(),
        ));
        assert_eq!(buf.window_amount_yuan(t(9, 30, 0, 0) as u64, 60), 0.0);
        assert_eq!(buf.window_amount_yuan(t(9, 30, 30, 0) as u64, 60), 0.0);

        // 3. Monotonic cumulative turnover + exact window boundary
        for (sec, turnover) in [
            (10, 12_500_000.0),
            (20, 18_000_000.0),
            (30, 26_000_000.0),
            (40, 35_000_000.0),
        ] {
            buf.push_tick(&make_tick(
                "002189",
                "中光学",
                BoardType::Main10,
                t(9, 30, sec, 0),
                1000,
                1000,
                1020,
                turnover,
                FiveLevelBook::default(),
            ));
        }

        // At 09:30:40 with 30s window -> cutoff = 09:30:10 exact match -> 35M - 12.5M = 22.5M
        assert!((buf.window_amount_yuan(t(9, 30, 40, 0) as u64, 30) - 22_500_000.0).abs() < 1e-6);

        // At 09:30:40 + 1ms with 30s window -> cutoff = 09:30:10.001 -> baseline is the last tick at/before
        // the cutoff (09:30:10, 12.5M), so volume traded 09:30:10..09:30:20 is not dropped -> 22.5M
        assert!((buf.window_amount_yuan(t(9, 30, 40, 1) as u64, 30) - 22_500_000.0).abs() < 1e-6);

        // At 09:30:45 with 10s window -> cutoff 09:30:35 -> baseline 09:30:30 (26M) -> 35M - 26M = 9M
        assert!((buf.window_amount_yuan(t(9, 30, 45, 0) as u64, 10) - 9_000_000.0).abs() < 1e-6);

        // At 09:30:40 with 60s window -> cutoff = 09:29:40 -> first tick >= cutoff is 09:30:00 (10M) -> 35M - 10M = 25M
        assert!((buf.window_amount_yuan(t(9, 30, 40, 0) as u64, 60) - 25_000_000.0).abs() < 1e-6);

        // Window of 0s returns 0.0
        assert_eq!(buf.window_amount_yuan(t(9, 30, 40, 0) as u64, 0), 0.0);

        // Now completely past all ticks (09:32:00, 30s window -> cutoff 09:31:30 > latest 09:30:40) -> 0.0
        assert_eq!(buf.window_amount_yuan(t(9, 32, 0, 0) as u64, 30), 0.0);

        // 4. Counter reset (turnover decreases) returns 0.0, never negative
        buf.push_tick(&make_tick(
            "002189",
            "中光学",
            BoardType::Main10,
            t(9, 30, 50, 0),
            1000,
            1000,
            1020,
            5_000_000.0, // decreased from 35M!
            FiveLevelBook::default(),
        ));
        assert_eq!(buf.window_amount_yuan(t(9, 30, 50, 0) as u64, 30), 0.0);
    }
}
