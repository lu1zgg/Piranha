//! A-share trading calendar (`Asia/Shanghai`), intraday session state machine,
//! holiday/work-mode scheduling, and lunch-break-seamless effective trading clock.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Timelike, Weekday};
use chrono_tz::{Asia, Tz};
use piranha_proto::{EngineWorkMode, StrategyConfig};
use serde::{Deserialize, Serialize};

/// Morning continuous trading open (`09:30:00.000` Shanghai time) in ms of day.
pub const MORNING_OPEN_MS: i64 = 9 * 3_600_000 + 30 * 60_000;
/// Morning continuous trading close (`11:30:00.000` Shanghai time) in ms of day.
pub const MORNING_CLOSE_MS: i64 = 11 * 3_600_000 + 30 * 60_000;
/// Afternoon continuous trading open (`13:00:00.000` Shanghai time) in ms of day.
pub const AFTERNOON_OPEN_MS: i64 = 13 * 3_600_000;
/// Afternoon/closing trading end (`15:00:00.000` Shanghai time) in ms of day.
pub const AFTERNOON_CLOSE_MS: i64 = 15 * 3_600_000;
/// Duration of the morning continuous session (`2h = 7,200,000 ms`).
pub const MORNING_DURATION_MS: i64 = MORNING_CLOSE_MS - MORNING_OPEN_MS;
/// Total effective continuous trading duration per A-share trading day (`4h = 14,400,000 ms`).
pub const TOTAL_TRADING_DURATION_MS: i64 = MORNING_DURATION_MS * 2;

/// Opening call auction start (`09:15:00.000` Shanghai time) in ms of day.
pub const CALL_AUCTION_OPEN_MS: i64 = 9 * 3_600_000 + 15 * 60_000;
/// Non-cancellable call auction lock boundary (`09:20:00.000` Shanghai time) in ms of day.
pub const CALL_AUCTION_LOCK_MS: i64 = 9 * 3_600_000 + 20 * 60_000;
/// Opening call auction match boundary (`09:25:00.000` Shanghai time) in ms of day.
pub const CALL_AUCTION_MATCH_MS: i64 = 9 * 3_600_000 + 25 * 60_000;

/// Fine-grained A-share intraday session phase in `Asia/Shanghai` (UTC+8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TradingSessionPhase {
    /// Weekend or configured statutory exchange holiday.
    HolidayOrWeekend,
    /// `08:45:00` – `09:14:59`: Pre-market static dictionary sync window (08:50 trigger).
    PreMarketSync,
    /// `09:15:00` – `09:19:59`: Opening call auction where order cancellation is permitted.
    CallAuctionCancellable,
    /// `09:20:00` – `09:24:59`: Opening call auction where order cancellation is prohibited.
    CallAuctionLocked,
    /// `09:25:00` – `09:29:59`: Exchange call auction matching & pre-open pause.
    CallAuctionMatchPause,
    /// `09:30:00` – `11:29:59`: Morning continuous double-auction trading.
    MorningContinuous,
    /// `11:30:00` – `12:59:59`: Midday exchange lunch break.
    LunchBreak,
    /// `13:00:00` – `14:56:59`: Afternoon continuous double-auction trading.
    AfternoonContinuous,
    /// `14:57:00` – `15:00:00`: Closing call auction (non-cancellable).
    ClosingCallAuction,
    /// `15:00:01` – `15:15:00`: Post-market 90-day stock gene calibration & replay finalization (15:05).
    PostMarketArchive,
    /// Outside active exchange hours (`00:00:00`–`08:44:59` and `15:15:01`–`23:59:59`).
    OffHoursSleep,
}

impl TradingSessionPhase {
    /// Concise Chinese label for workstation top bar and Admin telemetry.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::HolidayOrWeekend => "节假日休市",
            Self::PreMarketSync => "盘前静态同步",
            Self::CallAuctionCancellable => "集合竞价·可撤单",
            Self::CallAuctionLocked => "集合竞价·不可撤单",
            Self::CallAuctionMatchPause => "竞价撮合静默",
            Self::MorningContinuous => "上午连续竞价",
            Self::LunchBreak => "午间休市",
            Self::AfternoonContinuous => "下午连续竞价",
            Self::ClosingCallAuction => "收盘集合竞价",
            Self::PostMarketArchive => "盘后复盘归档",
            Self::OffHoursSleep => "非交易休眠",
        }
    }

    /// Returns `true` during `09:15:00`–`09:29:59` opening call auction phases.
    pub fn is_opening_auction(&self) -> bool {
        matches!(
            self,
            Self::CallAuctionCancellable | Self::CallAuctionLocked | Self::CallAuctionMatchPause
        )
    }

    /// Returns `true` during continuous trading or closing call auction (`09:30`–`11:30`, `13:00`–`15:00`).
    pub fn is_live_trading(&self) -> bool {
        matches!(
            self,
            Self::MorningContinuous | Self::AfternoonContinuous | Self::ClosingCallAuction
        )
    }
}

/// Stateful trading calendar backed by configurable `YYYY-MM-DD` holiday dates.
#[derive(Debug, Clone, Default)]
pub struct TradingCalendar {
    holiday_dates: HashSet<String>,
}

impl TradingCalendar {
    /// Creates a calendar from an iterator of `YYYY-MM-DD` holiday strings.
    pub fn new<I, S>(holiday_dates: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut cal = Self::default();
        cal.update_holidays(holiday_dates);
        cal
    }

    /// Builds a `TradingCalendar` directly from `StrategyConfig`.
    pub fn from_strategy(config: &StrategyConfig) -> Self {
        Self::new(config.holiday_dates.iter().cloned())
    }

    /// Hot-reloads the configured holiday set (`YYYY-MM-DD`).
    pub fn update_holidays<I, S>(&mut self, holiday_dates: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.holiday_dates.clear();
        for d in holiday_dates {
            let s = d.into();
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                self.holiday_dates.insert(trimmed.to_string());
            }
        }
    }

    /// Returns a reference to the configured `YYYY-MM-DD` holiday set.
    pub fn holiday_dates(&self) -> &HashSet<String> {
        &self.holiday_dates
    }

    /// Returns `true` if the given `YYYY-MM-DD` date is a weekday and not in `holiday_dates`.
    pub fn is_trading_date_str(&self, date_yyyy_mm_dd: &str) -> bool {
        let trimmed = date_yyyy_mm_dd.trim();
        let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") else {
            return false;
        };
        if matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
            return false;
        }
        !self.holiday_dates.contains(trimmed)
    }

    /// Returns `true` if `ts_ms` falls on a valid A-share trading day in `Asia/Shanghai`.
    pub fn is_trading_day_ts(&self, ts_ms: i64) -> bool {
        !matches!(
            self.session_phase(ts_ms),
            TradingSessionPhase::HolidayOrWeekend
        )
    }

    /// Classifies the intraday `TradingSessionPhase` for Unix epoch milliseconds `ts_ms`.
    pub fn session_phase(&self, ts_ms: i64) -> TradingSessionPhase {
        classify_session_phase(ts_ms, &self.holiday_dates)
    }

    /// Evaluates whether the engine should be active at `ts_ms` given `work_mode`.
    pub fn is_active_at(&self, ts_ms: i64, work_mode: EngineWorkMode) -> bool {
        is_engine_active(self.session_phase(ts_ms), work_mode)
    }

    /// Returns `true` when the `08:50` pre-market static sync should fire for today's trading session.
    pub fn should_trigger_premarket_sync(&self, ts_ms: i64, last_sync_date: &str) -> bool {
        if !self.is_trading_day_ts(ts_ms) {
            return false;
        }
        let Some(dt) = shanghai_datetime(ts_ms) else {
            return false;
        };
        let sec_of_day = dt.hour() * 3_600 + dt.minute() * 60 + dt.second();
        // Trigger at or after 08:50:00 (31,800s) through 15:00:00 if not yet synced today
        if !(31_800..=54_000).contains(&sec_of_day) {
            return false;
        }
        format_shanghai_date(ts_ms) != last_sync_date.trim()
    }

    /// Returns `true` when the `15:05` post-market 90-day gene review archive should fire.
    pub fn should_trigger_postmarket_archive(&self, ts_ms: i64, last_archive_date: &str) -> bool {
        if self.session_phase(ts_ms) != TradingSessionPhase::PostMarketArchive {
            return false;
        }
        let Some(dt) = shanghai_datetime(ts_ms) else {
            return false;
        };
        let sec_of_day = dt.hour() * 3_600 + dt.minute() * 60 + dt.second();
        // 15:05:00 = 54,300s
        if sec_of_day < 54_300 {
            return false;
        }
        format_shanghai_date(ts_ms) != last_archive_date.trim()
    }
}

/// Converts Unix epoch milliseconds to `Asia/Shanghai` `DateTime<Tz>`.
#[inline]
pub fn shanghai_datetime(ts_ms: i64) -> Option<DateTime<Tz>> {
    Asia::Shanghai.timestamp_millis_opt(ts_ms).single()
}

/// Builds a Unix epoch millisecond timestamp from `Asia/Shanghai` wall-clock components.
pub fn shanghai_ts_ms(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    millis: u32,
) -> Option<i64> {
    let dt = Asia::Shanghai
        .with_ymd_and_hms(year, month, day, hour, min, sec)
        .single()?;
    Some(dt.timestamp_millis() + i64::from(millis))
}

/// Formats `ts_ms` as `YYYY-MM-DD` in `Asia/Shanghai`.
pub fn format_shanghai_date(ts_ms: i64) -> String {
    match shanghai_datetime(ts_ms) {
        Some(dt) => dt.format("%Y-%m-%d").to_string(),
        None => String::from("1970-01-01"),
    }
}

/// Formats `ts_ms` as `HH:MM:SS` in `Asia/Shanghai`.
pub fn format_shanghai_time(ts_ms: i64) -> String {
    match shanghai_datetime(ts_ms) {
        Some(dt) => dt.format("%H:%M:%S").to_string(),
        None => String::from("00:00:00"),
    }
}

/// Formats `ts_ms` as `HH:MM` in `Asia/Shanghai`.
pub fn format_shanghai_hhmm(ts_ms: i64) -> String {
    match shanghai_datetime(ts_ms) {
        Some(dt) => dt.format("%H:%M").to_string(),
        None => String::from("00:00"),
    }
}

/// Returns milliseconds elapsed since `00:00:00.000` in `Asia/Shanghai` (`0..86_400_000`).
#[inline]
pub fn shanghai_ms_of_day(ts_ms: i64) -> Option<i64> {
    let dt = shanghai_datetime(ts_ms)?;
    let subsec_ms = i64::from((dt.nanosecond() / 1_000_000).min(999));
    Some(
        i64::from(dt.hour()) * 3_600_000
            + i64::from(dt.minute()) * 60_000
            + i64::from(dt.second()) * 1_000
            + subsec_ms,
    )
}

#[inline]
fn format_yyyy_mm_dd_stack(year: i32, month: u32, day: u32) -> Option<[u8; 10]> {
    if !(0..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year as u32;
    Some([
        b'0' + ((y / 1000) % 10) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + ((month / 10) % 10) as u8,
        b'0' + (month % 10) as u8,
        b'-',
        b'0' + ((day / 10) % 10) as u8,
        b'0' + (day % 10) as u8,
    ])
}

/// Classifies `ts_ms` into `TradingSessionPhase` in `Asia/Shanghai`, respecting weekends and `holiday_dates`.
pub fn classify_session_phase(
    ts_ms: i64,
    holiday_dates: &HashSet<String>,
) -> TradingSessionPhase {
    let Some(dt) = shanghai_datetime(ts_ms) else {
        return TradingSessionPhase::OffHoursSleep;
    };

    if matches!(dt.weekday(), Weekday::Sat | Weekday::Sun) {
        return TradingSessionPhase::HolidayOrWeekend;
    }

    if !holiday_dates.is_empty() {
        if let Some(buf) = format_yyyy_mm_dd_stack(dt.year(), dt.month(), dt.day()) {
            if let Ok(date_str) = std::str::from_utf8(&buf) {
                if holiday_dates.contains(date_str) {
                    return TradingSessionPhase::HolidayOrWeekend;
                }
            }
        } else {
            let date_str = dt.format("%Y-%m-%d").to_string();
            if holiday_dates.contains(&date_str) {
                return TradingSessionPhase::HolidayOrWeekend;
            }
        }
    }

    let sec_of_day = dt.hour() * 3_600 + dt.minute() * 60 + dt.second();
    match sec_of_day {
        // 08:45:00 – 09:14:59
        31_500..=33_299 => TradingSessionPhase::PreMarketSync,
        // 09:15:00 – 09:19:59
        33_300..=33_599 => TradingSessionPhase::CallAuctionCancellable,
        // 09:20:00 – 09:24:59
        33_600..=33_899 => TradingSessionPhase::CallAuctionLocked,
        // 09:25:00 – 09:29:59
        33_900..=34_199 => TradingSessionPhase::CallAuctionMatchPause,
        // 09:30:00 – 11:29:59
        34_200..=41_399 => TradingSessionPhase::MorningContinuous,
        // 11:30:00 – 12:59:59
        41_400..=46_799 => TradingSessionPhase::LunchBreak,
        // 13:00:00 – 14:56:59
        46_800..=53_819 => TradingSessionPhase::AfternoonContinuous,
        // 14:57:00 – 15:00:00
        53_820..=54_000 => TradingSessionPhase::ClosingCallAuction,
        // 15:00:01 – 15:15:00
        54_001..=54_900 => TradingSessionPhase::PostMarketArchive,
        _ => TradingSessionPhase::OffHoursSleep,
    }
}

/// Determines whether the quant engine should actively run given `phase` and `work_mode`.
#[inline]
pub fn is_engine_active(phase: TradingSessionPhase, work_mode: EngineWorkMode) -> bool {
    match work_mode {
        EngineWorkMode::ForceWake => true,
        EngineWorkMode::ForceSleep => false,
        EngineWorkMode::Auto => matches!(
            phase,
            TradingSessionPhase::PreMarketSync
                | TradingSessionPhase::CallAuctionCancellable
                | TradingSessionPhase::CallAuctionLocked
                | TradingSessionPhase::CallAuctionMatchPause
                | TradingSessionPhase::MorningContinuous
                | TradingSessionPhase::AfternoonContinuous
                | TradingSessionPhase::ClosingCallAuction
                | TradingSessionPhase::PostMarketArchive
        ),
    }
}

/// Maps continuous intraday trading time `[09:30:00..=11:30:00]` to `[0..=7_200_000]` ms and
/// `[13:00:00..=15:00:00]` seamlessly to `[7_200_000..=14_400_000]` ms.
#[inline]
pub fn effective_trading_ms(ts_ms: i64) -> Option<i64> {
    let ms_of_day = shanghai_ms_of_day(ts_ms)?;
    if (MORNING_OPEN_MS..=MORNING_CLOSE_MS).contains(&ms_of_day) {
        Some(ms_of_day - MORNING_OPEN_MS)
    } else if (AFTERNOON_OPEN_MS..=AFTERNOON_CLOSE_MS).contains(&ms_of_day) {
        Some(MORNING_DURATION_MS + (ms_of_day - AFTERNOON_OPEN_MS))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_phases_cover_full_shanghai_trading_day_and_holidays() {
        let mut holidays = HashSet::new();
        holidays.insert("2026-10-01".to_string()); // Thursday National Day holiday

        // 2026-12-01 is a Tuesday (regular trading day)
        let t = |h, m, s| shanghai_ts_ms(2026, 12, 1, h, m, s, 0).unwrap();

        assert_eq!(
            classify_session_phase(t(8, 44, 59), &holidays),
            TradingSessionPhase::OffHoursSleep
        );
        assert_eq!(
            classify_session_phase(t(8, 45, 0), &holidays),
            TradingSessionPhase::PreMarketSync
        );
        assert_eq!(
            classify_session_phase(t(8, 50, 0), &holidays),
            TradingSessionPhase::PreMarketSync
        );
        assert_eq!(
            classify_session_phase(t(9, 14, 59), &holidays),
            TradingSessionPhase::PreMarketSync
        );
        assert_eq!(
            classify_session_phase(t(9, 15, 0), &holidays),
            TradingSessionPhase::CallAuctionCancellable
        );
        assert_eq!(
            classify_session_phase(t(9, 19, 59), &holidays),
            TradingSessionPhase::CallAuctionCancellable
        );
        assert_eq!(
            classify_session_phase(t(9, 20, 0), &holidays),
            TradingSessionPhase::CallAuctionLocked
        );
        assert_eq!(
            classify_session_phase(t(9, 24, 59), &holidays),
            TradingSessionPhase::CallAuctionLocked
        );
        assert_eq!(
            classify_session_phase(t(9, 25, 0), &holidays),
            TradingSessionPhase::CallAuctionMatchPause
        );
        assert_eq!(
            classify_session_phase(t(9, 29, 59), &holidays),
            TradingSessionPhase::CallAuctionMatchPause
        );
        assert_eq!(
            classify_session_phase(t(9, 30, 0), &holidays),
            TradingSessionPhase::MorningContinuous
        );
        assert_eq!(
            classify_session_phase(t(11, 29, 59), &holidays),
            TradingSessionPhase::MorningContinuous
        );
        assert_eq!(
            classify_session_phase(t(11, 30, 0), &holidays),
            TradingSessionPhase::LunchBreak
        );
        assert_eq!(
            classify_session_phase(t(12, 59, 59), &holidays),
            TradingSessionPhase::LunchBreak
        );
        assert_eq!(
            classify_session_phase(t(13, 0, 0), &holidays),
            TradingSessionPhase::AfternoonContinuous
        );
        assert_eq!(
            classify_session_phase(t(14, 56, 59), &holidays),
            TradingSessionPhase::AfternoonContinuous
        );
        assert_eq!(
            classify_session_phase(t(14, 57, 0), &holidays),
            TradingSessionPhase::ClosingCallAuction
        );
        assert_eq!(
            classify_session_phase(t(15, 0, 0), &holidays),
            TradingSessionPhase::ClosingCallAuction
        );
        assert_eq!(
            classify_session_phase(t(15, 0, 1), &holidays),
            TradingSessionPhase::PostMarketArchive
        );
        assert_eq!(
            classify_session_phase(t(15, 5, 0), &holidays),
            TradingSessionPhase::PostMarketArchive
        );
        assert_eq!(
            classify_session_phase(t(15, 15, 0), &holidays),
            TradingSessionPhase::PostMarketArchive
        );
        assert_eq!(
            classify_session_phase(t(15, 15, 1), &holidays),
            TradingSessionPhase::OffHoursSleep
        );

        // Weekend (2026-12-05 is Saturday, 2026-12-06 is Sunday)
        let sat = shanghai_ts_ms(2026, 12, 5, 10, 0, 0, 0).unwrap();
        let sun = shanghai_ts_ms(2026, 12, 6, 14, 0, 0, 0).unwrap();
        assert_eq!(
            classify_session_phase(sat, &holidays),
            TradingSessionPhase::HolidayOrWeekend
        );
        assert_eq!(
            classify_session_phase(sun, &holidays),
            TradingSessionPhase::HolidayOrWeekend
        );

        // Configured holiday (2026-10-01 Thursday)
        let nat_day = shanghai_ts_ms(2026, 10, 1, 10, 30, 0, 0).unwrap();
        assert_eq!(
            classify_session_phase(nat_day, &holidays),
            TradingSessionPhase::HolidayOrWeekend
        );

        // TradingCalendar wrapper & sync/archive schedule triggers
        let cal = TradingCalendar::new(["2026-10-01"]);
        assert!(cal.is_trading_date_str("2026-12-01"));
        assert!(!cal.is_trading_date_str("2026-10-01"));
        assert!(!cal.is_trading_date_str("2026-12-05"));
        assert!(!cal.should_trigger_premarket_sync(t(8, 49, 59), ""));
        assert!(cal.should_trigger_premarket_sync(t(8, 50, 0), ""));
        assert!(!cal.should_trigger_premarket_sync(t(8, 50, 0), "2026-12-01"));
        assert!(!cal.should_trigger_postmarket_archive(t(15, 4, 59), ""));
        assert!(cal.should_trigger_postmarket_archive(t(15, 5, 0), ""));
        assert!(!cal.should_trigger_postmarket_archive(t(15, 5, 0), "2026-12-01"));
    }

    #[test]
    fn engine_work_mode_overrides_auto_schedule() {
        assert!(!is_engine_active(
            TradingSessionPhase::HolidayOrWeekend,
            EngineWorkMode::Auto
        ));
        assert!(!is_engine_active(
            TradingSessionPhase::OffHoursSleep,
            EngineWorkMode::Auto
        ));
        assert!(!is_engine_active(
            TradingSessionPhase::LunchBreak,
            EngineWorkMode::Auto
        ));
        assert!(is_engine_active(
            TradingSessionPhase::PreMarketSync,
            EngineWorkMode::Auto
        ));
        assert!(is_engine_active(
            TradingSessionPhase::CallAuctionLocked,
            EngineWorkMode::Auto
        ));
        assert!(is_engine_active(
            TradingSessionPhase::MorningContinuous,
            EngineWorkMode::Auto
        ));
        assert!(is_engine_active(
            TradingSessionPhase::ClosingCallAuction,
            EngineWorkMode::Auto
        ));
        assert!(is_engine_active(
            TradingSessionPhase::PostMarketArchive,
            EngineWorkMode::Auto
        ));

        // ForceWake wakes engine even on weekends and off-hours
        assert!(is_engine_active(
            TradingSessionPhase::HolidayOrWeekend,
            EngineWorkMode::ForceWake
        ));
        assert!(is_engine_active(
            TradingSessionPhase::OffHoursSleep,
            EngineWorkMode::ForceWake
        ));

        // ForceSleep suspends engine even during continuous trading
        assert!(!is_engine_active(
            TradingSessionPhase::MorningContinuous,
            EngineWorkMode::ForceSleep
        ));
    }

    #[test]
    fn effective_trading_ms_bridges_lunch_break_seamlessly() {
        let t = |h, m, s, ms| shanghai_ts_ms(2026, 12, 1, h, m, s, ms).unwrap();

        assert_eq!(effective_trading_ms(t(9, 25, 0, 0)), None);
        assert_eq!(effective_trading_ms(t(9, 29, 59, 999)), None);
        assert_eq!(effective_trading_ms(t(9, 30, 0, 0)), Some(0));
        assert_eq!(effective_trading_ms(t(11, 29, 30, 0)), Some(7_170_000));
        assert_eq!(effective_trading_ms(t(11, 30, 0, 0)), Some(7_200_000));
        assert_eq!(effective_trading_ms(t(11, 30, 0, 500)), None);
        assert_eq!(effective_trading_ms(t(12, 15, 0, 0)), None);
        assert_eq!(effective_trading_ms(t(12, 59, 59, 999)), None);
        assert_eq!(effective_trading_ms(t(13, 0, 0, 0)), Some(7_200_000));
        assert_eq!(effective_trading_ms(t(13, 0, 30, 0)), Some(7_230_000));
        assert_eq!(effective_trading_ms(t(15, 0, 0, 0)), Some(14_400_000));
        assert_eq!(effective_trading_ms(t(15, 0, 1, 0)), None);

        // Elapsed effective trading time across 11:29:30 -> 13:00:30 is exactly 60,000ms (60s)!
        let before_lunch = effective_trading_ms(t(11, 29, 30, 0)).unwrap();
        let after_lunch = effective_trading_ms(t(13, 0, 30, 0)).unwrap();
        assert_eq!(after_lunch - before_lunch, 60_000);
    }
}
