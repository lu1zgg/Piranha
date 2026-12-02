//! A-share short-term trading domain models, dragon ecology roles, 6-dimensional
//! resonance clusters, limit-up gene cards, and real-time `RadarFrame` payloads.

use serde::{Deserialize, Serialize};

/// A-share exchange board classification and price-limit regime.
///
/// Per updated SSE/SZSE exchange rules, Main-Board risk-warning (`ST` / `*ST`)
/// equities execute under the unified 10% (`Main10`) daily price-limit ratio
/// while carrying an explicit `is_st: bool` flag for risk badge display and
/// one-click filtering.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum BoardType {
    /// 沪深主板 10%（含现行沪深主板 ST/*ST 风险警示股）
    Main10,
    /// 创业板 20%
    ChiNext20,
    /// 科创板 20%
    Star20,
    /// 北交所 30%
    Bse30,
    /// 无涨跌幅限制新股
    UnlimitedNew,
}

impl BoardType {
    /// Returns the statutory daily price-limit percentage (`10`, `20`, `30`),
    /// or `None` for unrestricted IPO trading days (`UnlimitedNew`).
    pub fn limit_ratio_pct(&self) -> Option<u32> {
        match self {
            Self::Main10 => Some(10),
            Self::ChiNext20 => Some(20),
            Self::Star20 => Some(20),
            Self::Bse30 => Some(30),
            Self::UnlimitedNew => None,
        }
    }

    /// Returns `true` for 20cm/30cm elastic arbitrage boards (`ChiNext20`, `Star20`, `Bse30`).
    pub fn is_elastic(&self) -> bool {
        matches!(self, Self::ChiNext20 | Self::Star20 | Self::Bse30)
    }

    /// Concise Chinese display label for UI badges.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Main10 => "主板10%",
            Self::ChiNext20 => "创业板20%",
            Self::Star20 => "科创板20%",
            Self::Bse30 => "北交所30%",
            Self::UnlimitedNew => "新股无限制",
        }
    }
}

/// Five-stage short-term market emotion cycle thermometer.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum MarketCyclePhase {
    IcePoint,
    Trial,
    Fermentation,
    Climax,
    Retreat,
}

impl MarketCyclePhase {
    /// Chinese display label for the top sentiment thermometer.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::IcePoint => "冰点",
            Self::Trial => "试错",
            Self::Fermentation => "发酵",
            Self::Climax => "高潮",
            Self::Retreat => "退潮",
        }
    }
}

/// Intraday capital lifecycle state for a sector, concept, or `+` dark theme.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum SectorLifecycleState {
    #[default]
    Neutral,
    /// 资金抢筹
    Accumulation,
    /// 异动点火
    Ignition,
    /// 强势主升
    Dominance,
    /// 资金撤退
    Retreat,
}

impl SectorLifecycleState {
    /// Chinese display label for sector/concept lifecycle badges.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Neutral => "常态观察",
            Self::Accumulation => "资金抢筹",
            Self::Ignition => "异动点火",
            Self::Dominance => "强势主升",
            Self::Retreat => "资金撤退",
        }
    }
}

/// Ecological niche within A-share dragon trading hierarchy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum DragonRole {
    /// 空间龙头（全市场最高连板标）
    SpaceDragon,
    /// 日内龙头（板块最早封板/最强领涨龙头）
    IntradayDragon,
    /// 卡位龙头（分歧日率先换手篡位封板龙头）
    CutoffDragon,
    /// 20cm/30cm弹性龙头（双创/北证套利领涨龙头）
    ElasticDragon20,
    /// 容量中军（百亿级高流通市值趋势核心）
    CapacityCore,
    /// 跟风助攻
    #[default]
    Follower,
}

impl DragonRole {
    /// Chinese display label for dragon ecology role badges.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::SpaceDragon => "空间龙头",
            Self::IntradayDragon => "日内龙头",
            Self::CutoffDragon => "卡位龙头",
            Self::ElasticDragon20 => "20cm/30cm弹性龙头",
            Self::CapacityCore => "容量中军",
            Self::Follower => "跟风助攻",
        }
    }
}

/// Real-time limit-up seal hardness quality classification (`S` / `A` / `B` / `C`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum SealQualityGrade {
    GradeS,
    GradeA,
    #[default]
    GradeB,
    GradeC,
}

impl SealQualityGrade {
    /// Chinese display label for seal quality badges.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::GradeS => "S级",
            Self::GradeA => "A级",
            Self::GradeB => "B级",
            Self::GradeC => "C级",
        }
    }
}

/// Statutory regulatory risk tier for A-share severe abnormal fluctuation monitoring.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum RegulatoryRiskLevel {
    #[default]
    Safe,
    Approaching,
    LimitUpTriggers,
    Triggered,
}

impl RegulatoryRiskLevel {
    /// Chinese display label for regulatory risk badges.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Safe => "安全",
            Self::Approaching => "临近红线",
            Self::LimitUpTriggers => "涨停必触发",
            Self::Triggered => "已触发监管",
        }
    }
}

/// Real-time severe abnormal fluctuation countdown and critical trigger-price headroom row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegulatoryMonitorRow {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub last_cents: u32,
    pub change_pct: f32,
    pub continuous_boards: u8,
    pub dev_10d_pct: f32,
    pub threshold_10d_pct: f32,
    pub dev_30d_pct: f32,
    pub threshold_30d_pct: f32,
    pub abnormal_count_10d: u8,
    pub abnormal_count_limit: u8,
    pub bottleneck_rule: String,
    pub trigger_price_cents: u32,
    pub headroom_from_last_pct: f32,
    pub headroom_from_prev_close_pct: f32,
    pub triggers_if_limit_up_today: bool,
    pub risk_level: RegulatoryRiskLevel,
    pub industry_l3: String,
    pub reasons: Vec<String>,
}

/// Rolling 90-trading-day stock character memory and risk-screening badges.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct StockGeneBadges {
    pub dragon_lead_count_90d: u16,
    pub seal_win_rate_pct: f32,
    pub next_day_premium_avg_pct: f32,
    pub is_frequent_breaker: bool,
    pub is_negative_premium_trap: bool,
    pub severe_abnormal_warning: bool,
}

/// Level-1 five-level bid/ask orderbook in integer cents and 100-share lots.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FiveLevelBook {
    pub bid_prices_cents: [u32; 5],
    pub bid_vols_lots: [u64; 5],
    pub ask_prices_cents: [u32; 5],
    pub ask_vols_lots: [u64; 5],
}

/// 500ms normalized stock tick snapshot ingested from TDX TCP or HTTP providers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StockTickSnapshot {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub ts_ms: i64,
    pub prev_close_cents: u32,
    pub open_cents: u32,
    pub high_cents: u32,
    pub low_cents: u32,
    pub last_cents: u32,
    pub volume_lots: u64,
    pub turnover_yuan: f64,
    pub vwap_cents: u32,
    pub book: FiveLevelBook,
}

/// Aggregated resonance cluster entry formatted as `dimension_key: hit_count = 日内龙头`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClusterEntry {
    pub dimension_key: String,
    pub hit_count: u32,
    pub dragon_code: String,
    pub dragon_name: String,
    pub dragon_change_pct: f32,
    pub lifecycle: SectorLifecycleState,
    pub lifecycle_score: f32,
    pub is_noise: bool,
}

/// Six-dimensional inverted-index resonance clusters for a radar column.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ColumnClusters {
    pub industries_l3: Vec<ClusterEntry>,
    pub concepts: Vec<ClusterEntry>,
    pub dark_themes_plus: Vec<ClusterEntry>,
    pub regions: Vec<ClusterEntry>,
    pub ngrams_2: Vec<ClusterEntry>,
    pub ngrams_1: Vec<ClusterEntry>,
}

/// One THS concept as it relates to a specific stock, with live concept-level strength.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConceptTag {
    /// THS concept name, e.g. "人形机器人".
    pub name: String,
    /// Equal-weighted average change % of all non-ST member stocks with a valid quote this frame.
    pub change_pct: f32,
    /// Number of member stocks currently sealed at limit-up.
    pub limit_up_count: u16,
    /// True when this concept also appears in the stock's limit-up reason parts (strongest relevance signal).
    pub is_reason: bool,
}

/// Stock row in Column 1 (Sliding Velocity Ignition Leaderboard).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelocityStockRow {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub last_cents: u32,
    pub change_pct: f32,
    pub velocity_10s_pct: f32,
    pub velocity_30s_pct: f32,
    pub velocity_1m_pct: f32,
    pub velocity_3m_pct: f32,
    #[serde(default)]
    pub window_amount_yuan: f64,
    #[serde(default)]
    pub turnover_yuan: f64,
    pub industry_l3: String,
    pub concepts: Vec<String>,
    #[serde(default)]
    pub lead_concepts: Vec<ConceptTag>,
    pub province: String,
    pub city: String,
    pub highlight_reasons: Vec<String>,
    pub gene: StockGeneBadges,
}

/// Stock row in Column 2 (Seal Strength & 3-Second Withdrawal Monitor).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SealStrengthRow {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub seal_amount_yuan: f64,
    pub seal_float_ratio_pct: f32,
    pub seal_turnover_ratio: f32,
    pub withdraw_3s_pct: f32,
    pub grade: SealQualityGrade,
    pub industry_l3: String,
    pub concepts: Vec<String>,
    #[serde(default)]
    pub lead_concepts: Vec<ConceptTag>,
    pub province: String,
    pub city: String,
    pub reasons: Vec<String>,
}

/// Full Limit-Up Gene Card displayed in Column 3 and the N-board promotion ladder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LimitUpGeneCard {
    pub seq_rank: u32,
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub dragon_role: DragonRole,
    pub continuous_boards: u8,
    pub first_seal_time: String,
    pub last_seal_time: String,
    pub open_count: u8,
    pub price_cents: u32,
    pub float_mkt_cap_yi: f32,
    pub seal_amount_yuan: f64,
    pub seal_float_ratio_pct: f32,
    pub grade: SealQualityGrade,
    pub industry_l3: String,
    pub concepts: Vec<String>,
    #[serde(default)]
    pub lead_concepts: Vec<ConceptTag>,
    pub province: String,
    pub city: String,
    pub reasons: Vec<String>,
    #[serde(default)]
    pub reason_detail: String,
    pub gene: StockGeneBadges,
}

/// 10cm Main-Board direction setter paired with its 20cm/30cm elastic dragon arbitrage target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ElasticArbitragePair {
    pub theme_name: String,
    pub main_board_sealed_count: u32,
    pub main_dragon_code: String,
    pub main_dragon_name: String,
    pub elastic_dragon_code: String,
    pub elastic_dragon_name: String,
    pub elastic_board: BoardType,
    pub elastic_change_pct: f32,
    pub elastic_velocity_1m_pct: f32,
}

/// 09:15–09:25 Call Auction monitor row tracking post-09:20 order retention and unmatched flow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CallAuctionRow {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    #[serde(default)]
    pub industry_l3: String,
    #[serde(default)]
    pub lead_concepts: Vec<ConceptTag>,
    pub match_price_cents: u32,
    pub open_change_pct: f32,
    pub matched_yuan: f64,
    pub unmatched_bid_yuan: f64,
    pub unmatched_ask_yuan: f64,
    pub retention_after_0920_pct: f32,
    pub signal_tag: String,
}

/// Continuous limit-up promotion ladder tier (`N板` -> `2板` -> `首板`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardLadderTier {
    pub board_height: u8,
    pub promotion_rate_pct: f32,
    pub stocks: Vec<LimitUpGeneCard>,
}

/// 7x24 breaking news telegraph item automatically linked to themes and intraday dragons.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TelegraphItem {
    pub id: String,
    pub ts_ms: i64,
    pub time_str: String,
    pub title: String,
    pub content: String,
    pub is_red_alert: bool,
    pub source: String,
    pub matched_themes: Vec<String>,
    pub matched_dragons: Vec<(String, String, f32)>,
}

/// Sub-second acoustic/visual warning when a limit-up bid1 seal drops sharply within 3s.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SealWithdrawAlert {
    pub id: String,
    pub ts_ms: i64,
    pub time_str: String,
    pub code: String,
    pub name: String,
    pub prev_seal_yuan: f64,
    pub curr_seal_yuan: f64,
    pub drop_pct: f32,
    pub message: String,
}

/// Global market emotion thermometer metrics in the workstation top bar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MarketSentimentSummary {
    pub cycle_phase: MarketCyclePhase,
    pub est_turnover_diff_pct: f32,
    pub limit_up_count: u32,
    pub broken_board_count: u32,
    pub broken_rate_pct: f32,
    pub limit_down_count: u32,
    pub prev_zt_premium_pct: f32,
    pub prev_continuous_premium_pct: f32,
    pub promotion_rate_pct: f32,
    pub max_space_height: u8,
    pub space_dragon_name: String,
    pub defensive_seesaw_warning: bool,
}

/// Compact stock row for the frameless Always-on-Top `MiniHud` window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MiniHudEntry {
    pub code: String,
    pub name: String,
    pub industry_short: String,
    pub board: BoardType,
    pub is_st: bool,
    pub change_pct: f32,
    pub tag: String,
}

/// Three-pool snapshot (`实时封板池` / `今日炸板池` / `断板退潮池`) for `MiniHud`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MiniHudSnapshot {
    pub sealed_pool: Vec<MiniHudEntry>,
    pub broken_pool: Vec<MiniHudEntry>,
    pub retreat_pool: Vec<MiniHudEntry>,
}

/// Intraday minute price/VWAP/volume point for the zero-modal right-hand `InspectorDock`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntradayPoint {
    pub minute_hhmm: String,
    pub price_cents: u32,
    pub vwap_cents: u32,
    pub vol_lots: u64,
}

/// Detailed stock view rendered inside `InspectorDock` upon single-clicking any stock row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StockInspectorDetail {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub last_cents: u32,
    pub change_pct: f32,
    pub float_mkt_cap_yi: f32,
    pub industry_l3: String,
    pub province_city: String,
    pub reasons: Vec<String>,
    pub concepts: Vec<String>,
    #[serde(default)]
    pub concept_tags: Vec<ConceptTag>,
    pub book: FiveLevelBook,
    pub gene: StockGeneBadges,
    pub points: Vec<IntradayPoint>,
    #[serde(default)]
    pub regulatory_headroom: Option<RegulatoryMonitorRow>,
}

/// Static stock dictionary entry used for 08:50 pre-market sync and residential-IP upload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaticStockDictEntry {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub industry_l1: String,
    pub industry_l2: String,
    pub industry_l3: String,
    pub concepts: Vec<String>,
    pub province: String,
    pub city: String,
    pub float_mkt_cap_yi: f32,
}

/// Complete real-time workstation frame broadcast by `piranha-core` / `piranha-server`
/// and archived into the SQLite + Zstd Time-Machine store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RadarFrame {
    pub seq: u64,
    pub ts_ms: i64,
    pub trading_date: String,
    pub time_str: String,
    pub session_phase: String,
    pub source_badge: crate::admin::EngineSourceBadge,
    pub sentiment: MarketSentimentSummary,
    pub alerts: Vec<SealWithdrawAlert>,
    pub velocity_col: ColumnClusters,
    pub velocity_stocks: Vec<VelocityStockRow>,
    pub seal_col: ColumnClusters,
    pub seal_stocks: Vec<SealStrengthRow>,
    pub limit_up_col: ColumnClusters,
    pub limit_up_cards: Vec<LimitUpGeneCard>,
    pub elastic_pairs: Vec<ElasticArbitragePair>,
    pub auction_rows: Vec<CallAuctionRow>,
    pub board_ladder: Vec<BoardLadderTier>,
    pub mini_hud: MiniHudSnapshot,
    pub telegraphs: Vec<TelegraphItem>,
    #[serde(default)]
    pub regulatory_watch: Vec<RegulatoryMonitorRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_type_limit_ratios_match_exchange_rules() {
        assert_eq!(BoardType::Main10.limit_ratio_pct(), Some(10));
        assert_eq!(BoardType::ChiNext20.limit_ratio_pct(), Some(20));
        assert_eq!(BoardType::Star20.limit_ratio_pct(), Some(20));
        assert_eq!(BoardType::Bse30.limit_ratio_pct(), Some(30));
        assert_eq!(BoardType::UnlimitedNew.limit_ratio_pct(), None);

        assert!(!BoardType::Main10.is_elastic());
        assert!(!BoardType::UnlimitedNew.is_elastic());
        assert!(BoardType::ChiNext20.is_elastic());
        assert!(BoardType::Star20.is_elastic());
        assert!(BoardType::Bse30.is_elastic());
    }

    #[test]
    fn chinese_labels_cover_all_phases_and_roles() {
        assert_eq!(MarketCyclePhase::IcePoint.label_zh(), "冰点");
        assert_eq!(MarketCyclePhase::Trial.label_zh(), "试错");
        assert_eq!(MarketCyclePhase::Fermentation.label_zh(), "发酵");
        assert_eq!(MarketCyclePhase::Climax.label_zh(), "高潮");
        assert_eq!(MarketCyclePhase::Retreat.label_zh(), "退潮");

        assert_eq!(SectorLifecycleState::Neutral.label_zh(), "常态观察");
        assert_eq!(SectorLifecycleState::Accumulation.label_zh(), "资金抢筹");
        assert_eq!(SectorLifecycleState::Ignition.label_zh(), "异动点火");
        assert_eq!(SectorLifecycleState::Dominance.label_zh(), "强势主升");
        assert_eq!(SectorLifecycleState::Retreat.label_zh(), "资金撤退");

        assert_eq!(DragonRole::SpaceDragon.label_zh(), "空间龙头");
        assert_eq!(DragonRole::IntradayDragon.label_zh(), "日内龙头");
        assert_eq!(DragonRole::CutoffDragon.label_zh(), "卡位龙头");
        assert_eq!(DragonRole::ElasticDragon20.label_zh(), "20cm/30cm弹性龙头");
        assert_eq!(DragonRole::CapacityCore.label_zh(), "容量中军");
        assert_eq!(DragonRole::Follower.label_zh(), "跟风助攻");

        assert_eq!(SealQualityGrade::GradeS.label_zh(), "S级");
        assert_eq!(SealQualityGrade::GradeA.label_zh(), "A级");
        assert_eq!(SealQualityGrade::GradeB.label_zh(), "B级");
        assert_eq!(SealQualityGrade::GradeC.label_zh(), "C级");

        assert_eq!(RegulatoryRiskLevel::Safe.label_zh(), "安全");
        assert_eq!(RegulatoryRiskLevel::Approaching.label_zh(), "临近红线");
        assert_eq!(RegulatoryRiskLevel::LimitUpTriggers.label_zh(), "涨停必触发");
        assert_eq!(RegulatoryRiskLevel::Triggered.label_zh(), "已触发监管");
        assert!(RegulatoryRiskLevel::Safe < RegulatoryRiskLevel::Approaching);
        assert!(RegulatoryRiskLevel::Approaching < RegulatoryRiskLevel::LimitUpTriggers);
        assert!(RegulatoryRiskLevel::LimitUpTriggers < RegulatoryRiskLevel::Triggered);
    }

    #[test]
    fn tick_snapshot_and_inspector_detail_msgpack_roundtrip() {
        // Main-board ST stock uses Main10 (10% limit per updated SSE/SZSE rules) + is_st = true
        let tick = StockTickSnapshot {
            code: "600518".to_string(),
            name: "ST康美".to_string(),
            board: BoardType::Main10,
            is_st: true,
            ts_ms: 1_764_568_200_000,
            prev_close_cents: 210,
            open_cents: 212,
            high_cents: 231,
            low_cents: 210,
            last_cents: 231,
            volume_lots: 850_000,
            turnover_yuan: 192_000_000.0,
            vwap_cents: 226,
            book: FiveLevelBook {
                bid_prices_cents: [231, 230, 229, 228, 227],
                bid_vols_lots: [120_000, 15_000, 8_200, 6_100, 5_000],
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            },
        };
        assert_eq!(tick.board.limit_ratio_pct(), Some(10));
        let bytes = rmp_serde::to_vec_named(&tick).unwrap();
        let decoded_tick: StockTickSnapshot = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(tick, decoded_tick);

        let inspector = StockInspectorDetail {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            last_cents: 1910,
            change_pct: 10.02,
            float_mkt_cap_yi: 50.1,
            industry_l3: "光学元件".to_string(),
            province_city: "河南·南阳".to_string(),
            reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            concepts: vec!["智能眼镜".to_string(), "军工信息化".to_string()],
            concept_tags: vec![ConceptTag {
                name: "智能眼镜".to_string(),
                change_pct: 3.45,
                limit_up_count: 4,
                is_reason: true,
            }],
            book: tick.book,
            gene: StockGeneBadges {
                dragon_lead_count_90d: 2,
                seal_win_rate_pct: 80.0,
                next_day_premium_avg_pct: 3.6,
                is_frequent_breaker: false,
                is_negative_premium_trap: false,
                severe_abnormal_warning: false,
            },
            points: vec![
                IntradayPoint {
                    minute_hhmm: "09:30".to_string(),
                    price_cents: 1810,
                    vwap_cents: 1810,
                    vol_lots: 12_500,
                },
                IntradayPoint {
                    minute_hhmm: "09:31".to_string(),
                    price_cents: 1910,
                    vwap_cents: 1875,
                    vol_lots: 46_000,
                },
            ],
            regulatory_headroom: Some(RegulatoryMonitorRow {
                code: "002189".to_string(),
                name: "中光学".to_string(),
                board: BoardType::Main10,
                is_st: false,
                last_cents: 1910,
                change_pct: 10.02,
                continuous_boards: 2,
                dev_10d_pct: 92.0,
                threshold_10d_pct: 100.0,
                dev_30d_pct: 112.0,
                threshold_30d_pct: 200.0,
                abnormal_count_10d: 2,
                abnormal_count_limit: 4,
                bottleneck_rule: "10日+100%偏离".to_string(),
                trigger_price_cents: 2000,
                headroom_from_last_pct: 4.71,
                headroom_from_prev_close_pct: 15.21,
                triggers_if_limit_up_today: false,
                risk_level: RegulatoryRiskLevel::Approaching,
                industry_l3: "光学元件".to_string(),
                reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            }),
        };
        let inspector_bytes = rmp_serde::to_vec_named(&inspector).unwrap();
        let decoded_inspector: StockInspectorDetail =
            rmp_serde::from_slice(&inspector_bytes).unwrap();
        assert_eq!(inspector, decoded_inspector);
    }

    #[test]
    fn cluster_noise_flag_cross_column_tags_and_st_flags_roundtrip() {
        let noise_cluster = ClusterEntry {
            dimension_key: "股份".to_string(),
            hit_count: 14,
            dragon_code: "002246".to_string(),
            dragon_name: "北化股份".to_string(),
            dragon_change_pct: 10.01,
            lifecycle: SectorLifecycleState::Neutral,
            lifecycle_score: 12.0,
            is_noise: true,
        };
        assert!(noise_cluster.is_noise);
        let decoded_cluster: ClusterEntry =
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&noise_cluster).unwrap()).unwrap();
        assert_eq!(noise_cluster, decoded_cluster);

        let vel_row = VelocityStockRow {
            code: "300414".to_string(),
            name: "中光防雷".to_string(),
            board: BoardType::ChiNext20,
            is_st: false,
            last_cents: 1245,
            change_pct: 14.22,
            velocity_10s_pct: 2.1,
            velocity_30s_pct: 4.8,
            velocity_1m_pct: 6.5,
            velocity_3m_pct: 9.3,
            window_amount_yuan: 32_500_000.0,
            turnover_yuan: 185_000_000.0,
            industry_l3: "军工电子".to_string(),
            concepts: vec!["兵装重组".to_string(), "电磁防护".to_string()],
            lead_concepts: vec![ConceptTag {
                name: "兵装重组".to_string(),
                change_pct: 4.12,
                limit_up_count: 5,
                is_reason: true,
            }],
            province: "四川".to_string(),
            city: "成都".to_string(),
            highlight_reasons: vec!["20cm弹性龙头".to_string()],
            gene: StockGeneBadges::default(),
        };
        let seal_row = SealStrengthRow {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            seal_amount_yuan: 186_500_000.0,
            seal_float_ratio_pct: 3.72,
            seal_turnover_ratio: 1.85,
            withdraw_3s_pct: 0.0,
            grade: SealQualityGrade::GradeA,
            industry_l3: "光学元件".to_string(),
            concepts: vec!["兵装重组".to_string(), "智能眼镜".to_string()],
            lead_concepts: vec![ConceptTag {
                name: "智能眼镜".to_string(),
                change_pct: 3.2,
                limit_up_count: 3,
                is_reason: true,
            }],
            province: "河南".to_string(),
            city: "南阳".to_string(),
            reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
        };
        let auction_st = CallAuctionRow {
            code: "600518".to_string(),
            name: "ST康美".to_string(),
            board: BoardType::Main10,
            is_st: true,
            industry_l3: "中药Ⅲ".to_string(),
            lead_concepts: vec![],
            match_price_cents: 231,
            open_change_pct: 10.0,
            matched_yuan: 15_000_000.0,
            unmatched_bid_yuan: 8_000_000.0,
            unmatched_ask_yuan: 0.0,
            retention_after_0920_pct: 96.0,
            signal_tag: "竞价抢筹".to_string(),
        };
        let hud_st = MiniHudEntry {
            code: "600518".to_string(),
            name: "ST康美".to_string(),
            industry_short: "中药".to_string(),
            board: BoardType::Main10,
            is_st: true,
            change_pct: 10.0,
            tag: "首板".to_string(),
        };

        assert_eq!(
            vel_row,
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&vel_row).unwrap()).unwrap()
        );
        assert_eq!(
            seal_row,
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&seal_row).unwrap()).unwrap()
        );
        assert_eq!(
            auction_st,
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&auction_st).unwrap()).unwrap()
        );
        assert_eq!(
            hud_st,
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&hud_st).unwrap()).unwrap()
        );
    }

    #[test]
    fn legacy_payloads_without_v2_fields_decode_with_defaults() {
        #[derive(Serialize)]
        struct LegacyVelocity {
            code: String,
            name: String,
            board: BoardType,
            is_st: bool,
            last_cents: u32,
            change_pct: f32,
            velocity_10s_pct: f32,
            velocity_30s_pct: f32,
            velocity_1m_pct: f32,
            velocity_3m_pct: f32,
            industry_l3: String,
            concepts: Vec<String>,
            province: String,
            city: String,
            highlight_reasons: Vec<String>,
            gene: StockGeneBadges,
        }
        #[derive(Serialize)]
        struct LegacyAuction {
            code: String,
            name: String,
            board: BoardType,
            is_st: bool,
            match_price_cents: u32,
            open_change_pct: f32,
            matched_yuan: f64,
            unmatched_bid_yuan: f64,
            unmatched_ask_yuan: f64,
            retention_after_0920_pct: f32,
            signal_tag: String,
        }
        let legacy_vel = LegacyVelocity {
            code: "300414".into(),
            name: "中光防雷".into(),
            board: BoardType::ChiNext20,
            is_st: false,
            last_cents: 1245,
            change_pct: 14.22,
            velocity_10s_pct: 1.0,
            velocity_30s_pct: 2.0,
            velocity_1m_pct: 3.0,
            velocity_3m_pct: 4.0,
            industry_l3: "军工电子".into(),
            concepts: vec!["电磁防护".into()],
            province: "四川".into(),
            city: "成都".into(),
            highlight_reasons: vec![],
            gene: StockGeneBadges::default(),
        };
        let decoded_vel: VelocityStockRow =
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&legacy_vel).unwrap()).unwrap();
        assert_eq!(decoded_vel.window_amount_yuan, 0.0);
        assert_eq!(decoded_vel.turnover_yuan, 0.0);
        assert!(decoded_vel.lead_concepts.is_empty());

        let legacy_auc = LegacyAuction {
            code: "601606".into(),
            name: "长城军工".into(),
            board: BoardType::Main10,
            is_st: false,
            match_price_cents: 1580,
            open_change_pct: 6.76,
            matched_yuan: 100.0,
            unmatched_bid_yuan: 200.0,
            unmatched_ask_yuan: 0.0,
            retention_after_0920_pct: 95.0,
            signal_tag: "竞价抢筹".into(),
        };
        let decoded_auc: CallAuctionRow =
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&legacy_auc).unwrap()).unwrap();
        assert_eq!(decoded_auc.industry_l3, "");
        assert!(decoded_auc.lead_concepts.is_empty());
    }
}
