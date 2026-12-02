//! Six-dimensional real-time inverted-index cluster aggregator, Playbook §四
//! `SectorLifecycleState` 4-state engine, Playbook §三 `MarketCyclePhase`
//! emotion thermometer, 10cm -> 20cm/30cm `ElasticArbitragePair` matcher,
//! 7x24 `TelegraphItem` keyword linker, and sub-millisecond `RadarFrame` builder.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use piranha_proto::{
    BoardLadderTier, BoardType, CallAuctionRow, ClusterEntry, ColumnClusters, ConceptTag,
    DragonRole, ElasticArbitragePair, EngineSourceBadge, IntradayPoint, LimitUpGeneCard,
    MarketCyclePhase, MarketSentimentSummary, MiniHudEntry, MiniHudSnapshot, RadarFrame,
    RegulatoryMonitorRow, RegulatoryRiskLevel, SealStrengthRow, SealWithdrawAlert,
    SectorLifecycleState, StockInspectorDetail, TelegraphItem, VelocityStockRow,
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::calendar::{
    classify_session_phase, effective_trading_ms, format_shanghai_date, format_shanghai_hhmm,
    format_shanghai_time, shanghai_ms_of_day, CALL_AUCTION_LOCK_MS, MORNING_OPEN_MS,
};
use crate::dictionary::{
    normalize_stock_code, split_plus_reasons, tokenize_stock_name, StockDictionary,
    StockStaticProfile, TagId,
};
use crate::gene_memory::{GeneMemoryEngine, RegulatoryHeadroomMetrics};
use crate::ring_buffer::{SealMetricsSnapshot, TickRingBuffer};
use piranha_proto::StrategyConfig;

/// Maximum number of `VelocityStockRow` entries emitted in Column 1.
pub const VELOCITY_TOP_LIMIT: usize = 50;

/// Maximum number of `ClusterEntry` items emitted per dimension in `ColumnClusters`.
pub const MAX_CLUSTERS_PER_DIM: usize = 64;

/// Maximum number of `CallAuctionRow` items emitted in `RadarFrame::auction_rows`.
pub const MAX_AUCTION_ROWS: usize = 50;

/// Maximum number of `ElasticArbitragePair` items emitted in `RadarFrame::elastic_pairs`.
pub const MAX_ELASTIC_PAIRS: usize = 24;

/// Maximum number of `RegulatoryMonitorRow` items emitted in `RadarFrame::regulatory_watch`.
pub const MAX_REGULATORY_WATCH: usize = 30;

/// Defensive sectors monitored for Playbook §三 seesaw risk warning.
pub const DEFENSIVE_SECTOR_NAMES: &[&str] = &["电力", "银行", "公用事业", "煤炭", "高速公路"];

/// Built-in broad/style noise concepts excluded from ranked `lead_concepts` and `concept_tags` (§3.4).
pub const BUILTIN_NOISE_CONCEPTS: &[&str] = &[
    "融资融券",
    "转融券标的",
    "深股通",
    "沪股通",
    "标普道琼斯A股",
    "MSCI概念",
    "富时罗素概念",
    "富时罗素概念股",
    "证金持股",
    "汇金持股",
    "社保重仓",
    "QFII重仓",
    "基金重仓",
    "预盈预增",
    "预亏预减",
    "高送转",
    "破净股",
    "低价股",
    "次新股",
    "注册制次新股",
    "同花顺漂亮100",
    "同花顺中特估100",
    "同花顺出海50",
    "央视50",
    "中证500成份股",
    "沪深300样本股",
    "上证50样本股",
    "上证180成份股",
    "上证380成份股",
    "创业板综",
    "专精特新",
];

/// Maximum `lead_concepts` emitted per table row.
pub const MAX_ROW_LEAD_CONCEPTS: usize = 3;

/// Maximum `concept_tags` emitted in `StockInspectorDetail`.
pub const MAX_INSPECTOR_CONCEPT_TAGS: usize = 24;

/// Minimum non-ST valid-quote member stocks required for a concept's `change_pct` to count in ranking (§2.4).
const MIN_CONCEPT_SAMPLE_STOCKS: u32 = 3;

static BUILTIN_NOISE_CONCEPT_SET: OnceLock<HashSet<&'static str>> = OnceLock::new();

#[inline]
fn is_builtin_noise_concept(name: &str) -> bool {
    BUILTIN_NOISE_CONCEPT_SET
        .get_or_init(|| BUILTIN_NOISE_CONCEPTS.iter().copied().collect())
        .contains(name)
}

/// Upstream limit-up / broken-board pool enrichment metadata (THS / Eastmoney).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct IntradayPoolMeta {
    pub code: String,
    pub continuous_boards: u8,
    pub first_seal_time: String,
    pub last_seal_time: String,
    pub open_count: u8,
    pub reasons: Vec<String>,
    #[serde(default)]
    pub reason_detail: String,
    pub ever_touched_limit_up: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct ConceptAgg {
    gen: u64,
    sum_change_pct: f64,
    count: u32,
    limit_up_count: u16,
}

/// Stateful sub-millisecond market aggregator producing `RadarFrame` snapshots.
#[derive(Debug, Clone, Default)]
pub struct MarketAggregator {
    seq: u64,
    est_turnover_diff_pct: f32,
    intraday_index_change_pct: f32,
    concept_aggs: Vec<ConceptAgg>,
}

#[derive(Clone)]
struct EvalStock<'a> {
    code: &'a str,
    name: &'a str,
    board: BoardType,
    is_st: bool,
    profile: Option<&'a StockStaticProfile>,
    meta: Option<&'a IntradayPoolMeta>,
    buf: &'a TickRingBuffer,
    last_cents: u32,
    prev_close_cents: u32,
    vwap_cents: u32,
    high_cents: u32,
    low_cents: u32,
    turnover_yuan: f64,
    float_mkt_cap_yi: f32,
    change_pct: f32,
    v60: f32,
    configured_vel: f32,
    seal: SealMetricsSnapshot,
    is_broken: bool,
    is_limit_down: bool,
    in_v60_top50: bool,
    continuous_boards: u8,
    open_count: u8,
    first_seal_time: String,
    last_seal_time: String,
    auction_signal: Option<CallAuctionRow>,
}

#[derive(Clone)]
struct ThemeStats {
    is_thematic: bool,
    is_dark_theme: bool,
    active_count: u32,
    sealed_count: u32,
    main10_sealed_count: u32,
    has_height_or_elastic_seal: bool,
    broken_count: u32,
    vel_ignition_count: u32,
    pullback_3_5_count: u32,
    below_vwap_count: u32,
    has_front_seal_withdraw: bool,
    has_cap_core_breaking_vwap: bool,
    auction_rush_or_wts_count: u32,
    late_vwap_surge_count: u32,
    has_deep_water_reversal: bool,
    positive_follower_count: u32,
    max_dragon_seal_float_pct: f32,
    max_dragon_seal_turnover_ratio: f32,
    max_change_pct: f32,
    max_elastic_vel_1m_pct: f32,
    earliest_sealed_today_idx: Option<usize>,
    best_sealed_idx: Option<usize>,
    best_main10_sealed_idx: Option<usize>,
    best_sealed_elastic_idx: Option<usize>,
    best_elastic_idx: Option<usize>,
    best_any_idx: Option<usize>,
    top3_caps: [(f32, usize); 3],
    yest_zt_count: u32,
    yest_zt_sum_change_pct: f64,
    yest_zt_promoted_count: u32,
    failed_yest_max_boards: u8,
    failed_yest_tiers: SmallVec<[(u8, f64, Option<i64>); 4]>,
}

impl Default for ThemeStats {
    fn default() -> Self {
        Self {
            is_thematic: false,
            is_dark_theme: false,
            active_count: 0,
            sealed_count: 0,
            main10_sealed_count: 0,
            has_height_or_elastic_seal: false,
            broken_count: 0,
            vel_ignition_count: 0,
            pullback_3_5_count: 0,
            below_vwap_count: 0,
            has_front_seal_withdraw: false,
            has_cap_core_breaking_vwap: false,
            auction_rush_or_wts_count: 0,
            late_vwap_surge_count: 0,
            has_deep_water_reversal: false,
            positive_follower_count: 0,
            max_dragon_seal_float_pct: 0.0,
            max_dragon_seal_turnover_ratio: 0.0,
            max_change_pct: f32::NEG_INFINITY,
            max_elastic_vel_1m_pct: f32::NEG_INFINITY,
            earliest_sealed_today_idx: None,
            best_sealed_idx: None,
            best_main10_sealed_idx: None,
            best_sealed_elastic_idx: None,
            best_elastic_idx: None,
            best_any_idx: None,
            top3_caps: [(-1.0, usize::MAX); 3],
            yest_zt_count: 0,
            yest_zt_sum_change_pct: 0.0,
            yest_zt_promoted_count: 0,
            failed_yest_max_boards: 0,
            failed_yest_tiers: SmallVec::new(),
        }
    }
}

struct ThemeRegistry {
    by_tag: Vec<ThemeStats>,
    by_extra_str: HashMap<String, ThemeStats>,
    lifecycle_by_tag: Vec<(SectorLifecycleState, f32)>,
    lifecycle_by_str: HashMap<String, (SectorLifecycleState, f32)>,
}

impl ThemeRegistry {
    fn lookup_lifecycle(&self, dict: &StockDictionary, key: &str) -> (SectorLifecycleState, f32) {
        let trimmed = key.trim();
        if let Some(id) = dict.interner().lookup(trimmed) {
            if let Some(&res) = self.lifecycle_by_tag.get(usize::from(id)) {
                if res.0 != SectorLifecycleState::Neutral || self.by_tag[usize::from(id)].active_count > 0 || self.by_tag[usize::from(id)].yest_zt_count > 0 {
                    // Check if extra_str also has stats (e.g., if same name existed as industry_l1)
                    if let Some(&extra_res) = self.lifecycle_by_str.get(trimmed) {
                        if lifecycle_priority(extra_res.0) > lifecycle_priority(res.0) {
                            return extra_res;
                        }
                    }
                    return res;
                }
            }
        }
        self.lifecycle_by_str
            .get(trimmed)
            .copied()
            .unwrap_or((SectorLifecycleState::Neutral, 10.0))
    }
}

impl MarketAggregator {
    /// Creates a new `MarketAggregator`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates estimated market-wide turnover expansion/contraction percentage vs `T-1`.
    pub fn set_est_turnover_diff_pct(&mut self, pct: f32) {
        self.est_turnover_diff_pct = pct;
    }

    /// Updates live benchmark index intraday change percentage (for severe abnormal deviation checks).
    pub fn set_intraday_index_change_pct(&mut self, pct: f32) {
        self.intraday_index_change_pct = pct;
    }

    /// Returns the currently configured live benchmark index intraday change percentage.
    pub fn intraday_index_change_pct(&self) -> f32 {
        self.intraday_index_change_pct
    }

    /// Returns the most recently emitted frame sequence number.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Builds a complete real-time `RadarFrame` across all 6 dimensions, 4 sector lifecycle states,
    /// 5 emotion cycle phases, 10cm->20cm/30cm arbitrage pairs, N-board ladder, and `MiniHudSnapshot`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_frame(
        &mut self,
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
        strategy: &StrategyConfig,
        telegraphs: &[TelegraphItem],
        alerts: &[SealWithdrawAlert],
        source_badge: EngineSourceBadge,
        now_ts_ms: i64,
    ) -> RadarFrame {
        self.seq = self.seq.saturating_add(1);
        let concept_gen = self.seq.max(1);

        let holiday_set: HashSet<String> = strategy
            .holiday_dates
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let phase = classify_session_phase(now_ts_ms, &holiday_set);
        let trading_date = format_shanghai_date(now_ts_ms);
        let time_str = format_shanghai_time(now_ts_ms);

        // Normalize pool_meta lookup keys when callers pass prefixed/suffixed codes
        let mut norm_meta_ref: HashMap<&str, &IntradayPoolMeta> =
            HashMap::with_capacity(pool_meta.len());
        for (k, v) in pool_meta {
            norm_meta_ref.insert(normalize_stock_code(k), v);
        }

        // 1. Single O(N) pass collecting active stocks without heap allocations for unselected stocks
        let mut stocks = collect_eval_stocks(
            dict,
            buffers,
            &norm_meta_ref,
            gene_memory,
            strategy,
        );

        // 1b. Compute per-concept strength (equal-weighted change_pct & sealed count, skipping ST) once per frame
        compute_concept_aggs_from_stocks(dict, &stocks, &mut self.concept_aggs, concept_gen);

        // 2. Rank Velocity Top 50 in O(N) via select_nth_unstable_by
        let win_secs = effective_velocity_window_secs(strategy.velocity_window_secs);
        let now_u64 = now_ts_ms.max(0) as u64;
        let mut vel_indices: Vec<usize> = (0..stocks.len()).collect();
        let cmp_vel = |&a: &usize, &b: &usize| {
            let sa = &stocks[a];
            let sb = &stocks[b];
            sb.configured_vel
                .total_cmp(&sa.configured_vel)
                .then_with(|| sb.change_pct.total_cmp(&sa.change_pct))
                .then_with(|| sb.turnover_yuan.total_cmp(&sa.turnover_yuan))
                .then_with(|| sa.code.cmp(sb.code))
        };
        if vel_indices.len() > VELOCITY_TOP_LIMIT {
            vel_indices.select_nth_unstable_by(VELOCITY_TOP_LIMIT, cmp_vel);
            vel_indices.truncate(VELOCITY_TOP_LIMIT);
        }
        vel_indices.sort_unstable_by(cmp_vel);

        // Always compute `in_v60_top50` strictly from 1-min (`60s`) velocity per Playbook §四.2
        if win_secs == 60 {
            for &idx in &vel_indices {
                stocks[idx].in_v60_top50 = true;
            }
        } else {
            mark_v60_top50(&mut stocks);
        }

        let mut code_to_idx: HashMap<&str, usize> = HashMap::with_capacity(stocks.len());
        for (i, s) in stocks.iter().enumerate() {
            code_to_idx.insert(s.code, i);
        }

        // 3. Build unified ThemeRegistry + SectorLifecycleState across all thematic tags
        let registry = build_theme_registry(
            dict,
            &stocks,
            &code_to_idx,
            gene_memory,
            now_ts_ms,
        );

        // 4. Build VelocityStockRow list (computing full v10/v30/v60/v180 only for Top-50 winners) & 6-dimensional velocity_col
        let idx_chg_opt = Some(self.intraday_index_change_pct);
        let mut velocity_stocks = Vec::with_capacity(vel_indices.len());
        for &idx in &vel_indices {
            let st = &stocks[idx];
            let (v10, v30, _, v180) = st.buf.velocities_all();
            let window_amount_yuan = st.buf.window_amount_yuan(now_u64, win_secs);
            let (industry_l3, concepts, province, city) = materialize_static_tags(dict, st.profile);
            let highlight_reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
            let lead_concepts = rank_concepts_for_stock(
                dict,
                st.profile,
                &highlight_reasons,
                &self.concept_aggs,
                concept_gen,
                &strategy.stopwords,
                MAX_ROW_LEAD_CONCEPTS,
            );
            let gene = gene_memory.badges_with_intraday(
                st.code,
                Some(st.board),
                Some(st.change_pct),
                idx_chg_opt,
            );
            velocity_stocks.push(VelocityStockRow {
                code: st.code.to_string(),
                name: st.name.to_string(),
                board: st.board,
                is_st: st.is_st,
                last_cents: st.last_cents,
                change_pct: st.change_pct,
                velocity_10s_pct: v10,
                velocity_30s_pct: v30,
                velocity_1m_pct: st.v60,
                velocity_3m_pct: v180,
                window_amount_yuan,
                turnover_yuan: st.turnover_yuan,
                industry_l3,
                concepts,
                lead_concepts,
                province,
                city,
                highlight_reasons,
                gene,
            });
        }
        let velocity_col = build_column_clusters(dict, &stocks, &vel_indices, &registry);

        // 5. Sealed stocks: Column 2 (SealStrengthRow by seal_amount_yuan DESC) & Column 3 (LimitUpGeneCard)
        let mut sealed_indices: Vec<usize> = (0..stocks.len())
            .filter(|&i| stocks[i].seal.is_sealed)
            .collect();

        // Sort copy for Column 2 (seal_amount_yuan DESC)
        let mut seal_sorted_indices = sealed_indices.clone();
        seal_sorted_indices.sort_unstable_by(|&a, &b| {
            let sa = &stocks[a];
            let sb = &stocks[b];
            sb.seal
                .seal_amount_yuan
                .total_cmp(&sa.seal.seal_amount_yuan)
                .then_with(|| {
                    sb.seal
                        .seal_float_ratio_pct
                        .total_cmp(&sa.seal.seal_float_ratio_pct)
                })
                .then_with(|| sa.code.cmp(sb.code))
        });

        let mut seal_stocks = Vec::with_capacity(seal_sorted_indices.len());
        for &idx in &seal_sorted_indices {
            let st = &stocks[idx];
            let (industry_l3, concepts, province, city) = materialize_static_tags(dict, st.profile);
            let mut reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
            let lead_concepts = rank_concepts_for_stock(
                dict,
                st.profile,
                &reasons,
                &self.concept_aggs,
                concept_gen,
                &strategy.stopwords,
                MAX_ROW_LEAD_CONCEPTS,
            );
            dedupe_industry_from_reasons(&mut reasons, &industry_l3);
            seal_stocks.push(SealStrengthRow {
                code: st.code.to_string(),
                name: st.name.to_string(),
                board: st.board,
                is_st: st.is_st,
                seal_amount_yuan: st.seal.seal_amount_yuan,
                seal_float_ratio_pct: st.seal.seal_float_ratio_pct,
                seal_turnover_ratio: st.seal.seal_turnover_ratio,
                withdraw_3s_pct: st.seal.withdraw_3s_pct,
                grade: st.seal.grade,
                industry_l3,
                concepts,
                lead_concepts,
                province,
                city,
                reasons,
            });
        }
        let seal_col = build_column_clusters(dict, &stocks, &seal_sorted_indices, &registry);

        // Order for limit_up_col dragon assignment: earliest sealed non-rotten board first (Playbook §二.2)
        let mut dragon_ordered_sealed = sealed_indices.clone();
        dragon_ordered_sealed.sort_unstable_by(|&a, &b| compare_sealed_dragon_priority(&stocks[a], &stocks[b]));
        let limit_up_col = build_column_clusters(dict, &stocks, &dragon_ordered_sealed, &registry);

        // Compute max_space_height & space_dragon_name
        let mut max_space_height: u8 = 0;
        let mut space_dragon_name = String::new();
        for &idx in &dragon_ordered_sealed {
            let b = stocks[idx].continuous_boards;
            if b > max_space_height {
                max_space_height = b;
                space_dragon_name = stocks[idx].name.to_string();
            }
        }

        // Build ElasticArbitragePair list & track ElasticDragon20 codes
        let (elastic_pairs, elastic_dragon_codes) =
            build_elastic_arbitrage_pairs(dict, &stocks, &registry);

        // Determine earliest-sealed stock code for each primary theme (for IntradayDragon)
        let earliest_in_primary_theme =
            compute_earliest_in_primary_themes(dict, &stocks, &dragon_ordered_sealed);

        // Sort sealed_indices by last_seal_time DESC for limit_up_cards & mini_hud.sealed_pool
        sealed_indices.sort_unstable_by(|&a, &b| {
            let sa = &stocks[a];
            let sb = &stocks[b];
            sb.last_seal_time
                .cmp(&sa.last_seal_time)
                .then_with(|| sb.first_seal_time.cmp(&sa.first_seal_time))
                .then_with(|| sb.seal.seal_amount_yuan.total_cmp(&sa.seal.seal_amount_yuan))
                .then_with(|| sa.code.cmp(sb.code))
        });

        let mut limit_up_cards = Vec::with_capacity(sealed_indices.len());
        let mut hud_sealed_pool = Vec::with_capacity(sealed_indices.len());

        for (rank_idx, &idx) in sealed_indices.iter().enumerate() {
            let st = &stocks[idx];
            let (industry_l3, concepts, province, city) = materialize_static_tags(dict, st.profile);
            let mut reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
            let lead_concepts = rank_concepts_for_stock(
                dict,
                st.profile,
                &reasons,
                &self.concept_aggs,
                concept_gen,
                &strategy.stopwords,
                MAX_ROW_LEAD_CONCEPTS,
            );
            dedupe_industry_from_reasons(&mut reasons, &industry_l3);
            let reason_detail = st.meta.map(|m| m.reason_detail.clone()).unwrap_or_default();
            let dragon_role = classify_dragon_role(
                idx,
                st,
                max_space_height,
                &elastic_dragon_codes,
                &earliest_in_primary_theme,
                dict,
                &registry,
                gene_memory,
            );
            let gene = gene_memory.badges_with_intraday(
                st.code,
                Some(st.board),
                Some(st.change_pct),
                idx_chg_opt,
            );

            let industry_short = short_industry_4chars(st.profile, &industry_l3);
            let hud_tag = if st.continuous_boards >= 2 {
                format!("{}连板", st.continuous_boards)
            } else {
                "首板".to_string()
            };
            hud_sealed_pool.push(MiniHudEntry {
                code: st.code.to_string(),
                name: st.name.to_string(),
                industry_short,
                board: st.board,
                is_st: st.is_st,
                change_pct: st.change_pct,
                tag: hud_tag,
            });

            limit_up_cards.push(LimitUpGeneCard {
                seq_rank: (rank_idx + 1) as u32,
                code: st.code.to_string(),
                name: st.name.to_string(),
                board: st.board,
                is_st: st.is_st,
                dragon_role,
                continuous_boards: st.continuous_boards,
                first_seal_time: st.first_seal_time.clone(),
                last_seal_time: st.last_seal_time.clone(),
                open_count: st.open_count,
                price_cents: st.last_cents,
                float_mkt_cap_yi: st.float_mkt_cap_yi,
                seal_amount_yuan: st.seal.seal_amount_yuan,
                seal_float_ratio_pct: st.seal.seal_float_ratio_pct,
                grade: st.seal.grade,
                industry_l3,
                concepts,
                lead_concepts,
                province,
                city,
                reasons,
                reason_detail,
                gene,
            });
        }

        // 6. Build BoardLadder (N板 -> ... -> 2板 -> 1板)
        let board_ladder = build_board_ladder(&limit_up_cards, gene_memory);

        // 7. Build MiniHudSnapshot broken_pool & retreat_pool (sorted by code ASC)
        let mut broken_indices: Vec<usize> = (0..stocks.len())
            .filter(|&i| stocks[i].is_broken)
            .collect();
        broken_indices.sort_unstable_by(|&a, &b| stocks[a].code.cmp(stocks[b].code));

        let mut hud_broken_pool = Vec::with_capacity(broken_indices.len());
        for idx in broken_indices {
            let st = &stocks[idx];
            let ind_l3 = st
                .profile
                .and_then(|p| p.industry_l3_id)
                .and_then(|id| dict.tag_str(id))
                .unwrap_or("");
            hud_broken_pool.push(MiniHudEntry {
                code: st.code.to_string(),
                name: st.name.to_string(),
                industry_short: short_industry_4chars(st.profile, ind_l3),
                board: st.board,
                is_st: st.is_st,
                change_pct: st.change_pct,
                tag: format!("炸{}次", st.open_count.max(1)),
            });
        }

        let yest_cohort = gene_memory.yesterday_cohort();
        let mut retreat_indices: Vec<usize> = (0..stocks.len())
            .filter(|&i| {
                let st = &stocks[i];
                if st.seal.is_sealed {
                    return false;
                }
                let yest_zt_dropping = yest_cohort
                    .get(st.code)
                    .map_or(false, |y| y.closed_limit_up && st.change_pct <= -2.0);
                st.is_limit_down || yest_zt_dropping
            })
            .collect();
        retreat_indices.sort_unstable_by(|&a, &b| stocks[a].code.cmp(stocks[b].code));

        let mut hud_retreat_pool = Vec::with_capacity(retreat_indices.len());
        for idx in retreat_indices {
            let st = &stocks[idx];
            let ind_l3 = st
                .profile
                .and_then(|p| p.industry_l3_id)
                .and_then(|id| dict.tag_str(id))
                .unwrap_or("");
            let tag = if st.is_limit_down {
                "跌停".to_string()
            } else {
                "断板退潮".to_string()
            };
            hud_retreat_pool.push(MiniHudEntry {
                code: st.code.to_string(),
                name: st.name.to_string(),
                industry_short: short_industry_4chars(st.profile, ind_l3),
                board: st.board,
                is_st: st.is_st,
                change_pct: st.change_pct,
                tag,
            });
        }

        let mini_hud = MiniHudSnapshot {
            sealed_pool: hud_sealed_pool,
            broken_pool: hud_broken_pool,
            retreat_pool: hud_retreat_pool,
        };

        // 8. Build CallAuctionRow list (populate industry_l3 & lead_concepts only for the Top-50 winners)
        let mut auction_candidates: Vec<(usize, &CallAuctionRow)> = stocks
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.auction_signal.as_ref().map(|r| (i, r)))
            .collect();
        auction_candidates.sort_unstable_by(|(_, a), (_, b)| {
            let a_sig = !a.signal_tag.is_empty();
            let b_sig = !b.signal_tag.is_empty();
            b_sig
                .cmp(&a_sig)
                .then_with(|| {
                    let b_flow = b.unmatched_bid_yuan.max(b.unmatched_ask_yuan);
                    let a_flow = a.unmatched_bid_yuan.max(a.unmatched_ask_yuan);
                    b_flow.total_cmp(&a_flow)
                })
                .then_with(|| b.open_change_pct.abs().total_cmp(&a.open_change_pct.abs()))
                .then_with(|| a.code.cmp(&b.code))
        });
        auction_candidates.truncate(MAX_AUCTION_ROWS);
        let auction_rows: Vec<CallAuctionRow> = auction_candidates
            .into_iter()
            .map(|(idx, row)| {
                let st = &stocks[idx];
                let mut out = row.clone();
                let (industry_l3, _, _, _) = materialize_static_tags(dict, st.profile);
                let reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
                out.industry_l3 = industry_l3;
                out.lead_concepts = rank_concepts_for_stock(
                    dict,
                    st.profile,
                    &reasons,
                    &self.concept_aggs,
                    concept_gen,
                    &strategy.stopwords,
                    MAX_ROW_LEAD_CONCEPTS,
                );
                out
            })
            .collect();

        // 9. Global MarketSentimentSummary (MarketCyclePhase & Defensive Seesaw Warning)
        let sentiment = compute_market_sentiment(
            dict,
            &stocks,
            &registry,
            gene_memory,
            max_space_height,
            space_dragon_name,
            self.est_turnover_diff_pct,
        );

        // 10. Enrich Telegraphs with matched themes & intraday dragons
        let mut linked_telegraphs = telegraphs.to_vec();
        link_telegraphs_internal(&mut linked_telegraphs, dict, &stocks, &registry);

        // 11. Regulatory severe abnormal fluctuation countdown & headroom watch (Top 30)
        let regulatory_watch =
            build_regulatory_watch(dict, &stocks, gene_memory, self.intraday_index_change_pct);

        let mut sorted_alerts = alerts.to_vec();
        sorted_alerts.sort_unstable_by(|a, b| b.ts_ms.cmp(&a.ts_ms));

        RadarFrame {
            seq: self.seq,
            ts_ms: now_ts_ms,
            trading_date,
            time_str,
            session_phase: phase.label_zh().to_string(),
            source_badge,
            sentiment,
            alerts: sorted_alerts,
            velocity_col,
            velocity_stocks,
            seal_col,
            seal_stocks,
            limit_up_col,
            limit_up_cards,
            elastic_pairs,
            auction_rows,
            board_ladder,
            mini_hud,
            telegraphs: linked_telegraphs,
            regulatory_watch,
        }
    }

    /// Evaluates the real-time `(SectorLifecycleState, lifecycle_score)` for any sector/concept/dark-theme name.
    pub fn evaluate_sector_lifecycle(
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
        strategy: &StrategyConfig,
        theme_name: &str,
        now_ts_ms: i64,
    ) -> (SectorLifecycleState, f32) {
        let mut norm_meta: HashMap<&str, &IntradayPoolMeta> =
            HashMap::with_capacity(pool_meta.len());
        for (k, v) in pool_meta {
            norm_meta.insert(normalize_stock_code(k), v);
        }
        let mut stocks = collect_eval_stocks(dict, buffers, &norm_meta, gene_memory, strategy);
        mark_v60_top50(&mut stocks);
        let mut code_to_idx: HashMap<&str, usize> = HashMap::with_capacity(stocks.len());
        for (i, s) in stocks.iter().enumerate() {
            code_to_idx.insert(s.code, i);
        }
        let registry = build_theme_registry(dict, &stocks, &code_to_idx, gene_memory, now_ts_ms);
        registry.lookup_lifecycle(dict, theme_name)
    }

    /// Links a breaking `TelegraphItem`'s `title` + `content` against interned industries,
    /// concepts, and `+` dark themes, attaching `matched_themes` and top `matched_dragons`.
    pub fn link_telegraph_to_market(
        item: &mut TelegraphItem,
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
        strategy: &StrategyConfig,
        now_ts_ms: i64,
    ) {
        let mut norm_meta: HashMap<&str, &IntradayPoolMeta> =
            HashMap::with_capacity(pool_meta.len());
        for (k, v) in pool_meta {
            norm_meta.insert(normalize_stock_code(k), v);
        }
        let mut stocks = collect_eval_stocks(dict, buffers, &norm_meta, gene_memory, strategy);
        mark_v60_top50(&mut stocks);
        let mut code_to_idx: HashMap<&str, usize> = HashMap::with_capacity(stocks.len());
        for (i, s) in stocks.iter().enumerate() {
            code_to_idx.insert(s.code, i);
        }
        let registry = build_theme_registry(dict, &stocks, &code_to_idx, gene_memory, now_ts_ms);
        link_telegraphs_internal(std::slice::from_mut(item), dict, &stocks, &registry);
    }

    /// Builds `StockInspectorDetail` for `code` (including sampled per-minute `IntradayPoint`s,
    /// 5-level `FiveLevelBook`, and statutory `regulatory_headroom` countdown).
    pub fn build_stock_inspector_detail(
        code: &str,
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
    ) -> Option<StockInspectorDetail> {
        Self::build_stock_inspector_detail_with_index(
            code,
            dict,
            buffers,
            pool_meta,
            gene_memory,
            0.0,
        )
    }

    /// Builds `StockInspectorDetail` incorporating live benchmark `intraday_index_change_pct`.
    pub fn build_stock_inspector_detail_with_index(
        code: &str,
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
        intraday_index_change_pct: f32,
    ) -> Option<StockInspectorDetail> {
        let norm = normalize_stock_code(code);
        let buf = buffers
            .get(norm)
            .or_else(|| buffers.iter().find(|(k, _)| normalize_stock_code(k) == norm).map(|(_, v)| v))?;
        let profile = dict.get(norm);
        let meta = pool_meta
            .get(norm)
            .or_else(|| pool_meta.iter().find(|(k, _)| normalize_stock_code(k) == norm).map(|(_, v)| v));

        let last_cents = buf.latest_slot().map(|s| s.last_cents).unwrap_or(0);
        let prev_close_cents = if buf.prev_close_cents() > 0 {
            buf.prev_close_cents()
        } else {
            profile.map_or(0, |p| p.prev_close_cents)
        };
        let change_pct = buf.change_pct();
        let board = profile.map(|p| p.board).unwrap_or_else(|| buf.board());
        let is_st = profile.map(|p| p.is_st).unwrap_or(false) || buf.is_st();
        let name = profile
            .map(|p| p.name.clone())
            .unwrap_or_else(|| buf.name().to_string());
        let float_mkt_cap_yi = profile
            .map(|p| p.float_mkt_cap_yi)
            .unwrap_or_else(|| buf.float_mkt_cap_yi());
        let (industry_l3, concepts, province, city) = materialize_static_tags(dict, profile);
        let province_city = if !province.is_empty() && !city.is_empty() && province != city {
            format!("{province}·{city}")
        } else if !province.is_empty() {
            province
        } else {
            city
        };
        let reasons = resolve_reasons_for_stock(dict, profile, meta, true);
        let concept_tags = if profile.map_or(false, |p| !p.concept_ids.is_empty()) {
            let mut concept_aggs = Vec::new();
            compute_concept_aggs_from_buffers(dict, buffers, &mut concept_aggs, 1);
            rank_concepts_for_stock(
                dict,
                profile,
                &reasons,
                &concept_aggs,
                1,
                &[],
                MAX_INSPECTOR_CONCEPT_TAGS,
            )
        } else {
            Vec::new()
        };
        let gene = gene_memory.badges_with_intraday(
            norm,
            Some(board),
            Some(change_pct),
            Some(intraday_index_change_pct),
        );
        let seal = buf.seal_metrics();
        let continuous_boards = if seal.is_sealed {
            if let Some(m) = meta {
                if m.continuous_boards > 0 {
                    m.continuous_boards
                } else {
                    gene_memory
                        .yesterday_cohort()
                        .get(norm)
                        .filter(|y| y.closed_limit_up)
                        .map_or(1, |y| y.continuous_boards.saturating_add(1))
                }
            } else {
                gene_memory
                    .yesterday_cohort()
                    .get(norm)
                    .filter(|y| y.closed_limit_up)
                    .map_or(1, |y| y.continuous_boards.saturating_add(1))
            }
        } else {
            0
        };
        let regulatory_headroom = (prev_close_cents > 0 && last_cents > 0).then(|| {
            gene_memory.evaluate_regulatory_headroom(
                norm,
                &name,
                board,
                is_st,
                prev_close_cents,
                last_cents,
                change_pct,
                continuous_boards,
                intraday_index_change_pct,
                industry_l3.clone(),
                reasons.clone(),
            )
        });

        let mut points: Vec<IntradayPoint> = Vec::new();
        for k in (0..buf.len()).rev() {
            let Some(slot) = buf.slot_from_latest(k) else {
                continue;
            };
            if slot.last_cents == 0 {
                continue;
            }
            let hhmm = format_shanghai_hhmm(slot.ts_ms);
            if let Some(last_pt) = points.last_mut() {
                if last_pt.minute_hhmm == hhmm {
                    last_pt.price_cents = slot.last_cents;
                    last_pt.vwap_cents = slot.vwap_cents;
                    last_pt.vol_lots = slot.volume_lots;
                    continue;
                }
            }
            points.push(IntradayPoint {
                minute_hhmm: hhmm,
                price_cents: slot.last_cents,
                vwap_cents: slot.vwap_cents,
                vol_lots: slot.volume_lots,
            });
        }

        Some(StockInspectorDetail {
            code: norm.to_string(),
            name,
            board,
            is_st,
            last_cents,
            change_pct,
            float_mkt_cap_yi,
            industry_l3,
            province_city,
            reasons,
            concepts,
            concept_tags,
            book: buf.latest_book().clone(),
            gene,
            points,
            regulatory_headroom,
        })
    }
}

fn build_regulatory_watch(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    gene_memory: &GeneMemoryEngine,
    intraday_index_change_pct: f32,
) -> Vec<RegulatoryMonitorRow> {
    let mut candidates: Vec<(usize, RegulatoryHeadroomMetrics)> = Vec::new();
    for (idx, st) in stocks.iter().enumerate() {
        if st.board == BoardType::UnlimitedNew || st.prev_close_cents == 0 || st.last_cents == 0 {
            continue;
        }
        let metrics = gene_memory.evaluate_regulatory_metrics(
            st.code,
            st.board,
            st.prev_close_cents,
            st.last_cents,
            intraday_index_change_pct,
        );
        let is_hot_candidate = metrics.risk_level != RegulatoryRiskLevel::Safe
            || st.continuous_boards >= 2
            || (metrics.threshold_10d_pct > 0.0
                && metrics.dev_10d_pct >= metrics.threshold_10d_pct * 0.45);
        if is_hot_candidate {
            candidates.push((idx, metrics));
        }
    }

    candidates.sort_unstable_by(|(idx_a, ma), (idx_b, mb)| {
        let sa = &stocks[*idx_a];
        let sb = &stocks[*idx_b];
        mb.risk_level
            .cmp(&ma.risk_level)
            .then_with(|| ma.headroom_from_last_pct.total_cmp(&mb.headroom_from_last_pct))
            .then_with(|| sb.continuous_boards.cmp(&sa.continuous_boards))
            .then_with(|| mb.dev_10d_pct.total_cmp(&ma.dev_10d_pct))
            .then_with(|| sa.code.cmp(sb.code))
    });
    candidates.truncate(MAX_REGULATORY_WATCH);

    let mut out = Vec::with_capacity(candidates.len());
    for (idx, metrics) in candidates {
        let st = &stocks[idx];
        let (industry_l3, _, _, _) = materialize_static_tags(dict, st.profile);
        let reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
        out.push(metrics.into_monitor_row(
            st.code.to_string(),
            st.name.to_string(),
            st.board,
            st.is_st,
            st.last_cents,
            st.change_pct,
            st.continuous_boards,
            industry_l3,
            reasons,
        ));
    }
    out
}

fn collect_eval_stocks<'a>(
    dict: &'a StockDictionary,
    buffers: &'a HashMap<String, TickRingBuffer>,
    norm_meta: &HashMap<&str, &'a IntradayPoolMeta>,
    gene_memory: &GeneMemoryEngine,
    strategy: &StrategyConfig,
) -> Vec<EvalStock<'a>> {
    let yest_cohort = gene_memory.yesterday_cohort();
    let mut out = Vec::with_capacity(buffers.len());

    for (raw_key, buf) in buffers {
        let Some(latest) = buf.latest_slot() else {
            continue;
        };
        if latest.last_cents == 0 {
            continue;
        }

        let norm_code = normalize_stock_code(if buf.code().is_empty() {
            raw_key.as_str()
        } else {
            buf.code()
        });
        let profile = dict.get(norm_code);
        let meta = norm_meta.get(norm_code).copied();

        let is_st = profile.map_or(false, |p| p.is_st) || buf.is_st();
        if strategy.filter_st_default && is_st {
            continue;
        }

        let board = profile.map_or_else(|| buf.board(), |p| p.board);
        let float_mkt_cap_yi = profile
            .map(|p| p.float_mkt_cap_yi)
            .filter(|&v| v > 0.0)
            .unwrap_or_else(|| buf.float_mkt_cap_yi());
        let prev_close_cents = if buf.prev_close_cents() > 0 {
            buf.prev_close_cents()
        } else {
            profile.map_or(0, |p| p.prev_close_cents)
        };

        let change_pct = buf.change_pct();
        let v60 = buf.velocity_pct(60);
        let win_secs = effective_velocity_window_secs(strategy.velocity_window_secs);
        let configured_vel = if win_secs == 60 {
            v60
        } else {
            buf.velocity_pct(win_secs)
        };

        let seal = buf.seal_metrics();
        let high_cents = buf.intraday_high_cents().max(latest.high_cents).max(latest.last_cents);
        let low_cents = if buf.intraday_low_cents() > 0 {
            buf.intraday_low_cents()
        } else if latest.low_cents > 0 {
            latest.low_cents.min(latest.last_cents)
        } else {
            latest.last_cents
        };

        let (limit_up_opt, limit_down_opt) = buf.limit_prices_cents();
        let ever_touched_limit_up = seal.is_sealed
            || buf.ever_touched_limit_up()
            || meta.map_or(false, |m| m.ever_touched_limit_up)
            || limit_up_opt.map_or(false, |lu| high_cents >= lu);
        let is_broken = ever_touched_limit_up && !seal.is_sealed;
        let is_limit_down = limit_down_opt.map_or(false, |ld| {
            latest.last_cents <= ld
                && (latest.bid1_lots == 0 || latest.ask1_lots > 0 || latest.bid1_cents < ld)
        });

        let continuous_boards = if seal.is_sealed {
            if let Some(m) = meta.filter(|m| m.continuous_boards > 0) {
                m.continuous_boards
            } else if let Some(y) = yest_cohort.get(norm_code).filter(|y| y.closed_limit_up) {
                y.continuous_boards.saturating_add(1).max(2)
            } else {
                1
            }
        } else {
            0
        };

        let open_count = meta
            .map_or(0, |m| m.open_count)
            .max(seal.open_count);

        let first_seal_time = if seal.is_sealed {
            meta.map(|m| normalize_hhmmss(&m.first_seal_time))
                .filter(|s| !s.is_empty())
                .or_else(|| seal.first_seal_ts_ms.map(format_shanghai_time))
                .unwrap_or_else(|| format_shanghai_time(latest.ts_ms))
        } else {
            String::new()
        };

        let last_seal_time = if seal.is_sealed {
            meta.map(|m| normalize_hhmmss(&m.last_seal_time))
                .filter(|s| !s.is_empty())
                .or_else(|| seal.last_seal_ts_ms.map(format_shanghai_time))
                .unwrap_or_else(|| first_seal_time.clone())
        } else {
            String::new()
        };

        let name = profile
            .map(|p| p.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| buf.name());

        out.push(EvalStock {
            code: norm_code,
            name,
            board,
            is_st,
            profile,
            meta,
            buf,
            last_cents: latest.last_cents,
            prev_close_cents,
            vwap_cents: latest.vwap_cents,
            high_cents,
            low_cents,
            turnover_yuan: latest.turnover_yuan,
            float_mkt_cap_yi,
            change_pct,
            v60,
            configured_vel,
            seal,
            is_broken,
            is_limit_down,
            in_v60_top50: false,
            continuous_boards,
            open_count,
            first_seal_time,
            last_seal_time,
            auction_signal: buf.call_auction_row(),
        });
    }

    out
}

#[inline]
fn effective_velocity_window_secs(raw_secs: u16) -> u16 {
    match raw_secs {
        0..=15 => 10,
        16..=45 => 30,
        46..=120 => 60,
        _ => 180,
    }
}

fn mark_v60_top50(stocks: &mut [EvalStock<'_>]) {
    if stocks.is_empty() {
        return;
    }
    let mut indices: Vec<usize> = (0..stocks.len()).collect();
    let cmp_v60 = |&a: &usize, &b: &usize| {
        let sa = &stocks[a];
        let sb = &stocks[b];
        sb.v60
            .total_cmp(&sa.v60)
            .then_with(|| sb.change_pct.total_cmp(&sa.change_pct))
            .then_with(|| sb.turnover_yuan.total_cmp(&sa.turnover_yuan))
            .then_with(|| sa.code.cmp(sb.code))
    };
    if indices.len() > VELOCITY_TOP_LIMIT {
        indices.select_nth_unstable_by(VELOCITY_TOP_LIMIT, cmp_v60);
        indices.truncate(VELOCITY_TOP_LIMIT);
    }
    for idx in indices {
        stocks[idx].in_v60_top50 = true;
    }
}

fn build_theme_registry(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    code_to_idx: &HashMap<&str, usize>,
    gene_memory: &GeneMemoryEngine,
    now_ts_ms: i64,
) -> ThemeRegistry {
    let intern_len = dict.interner().len();
    let mut by_tag = vec![ThemeStats::default(); intern_len];
    let mut by_extra_str: HashMap<String, ThemeStats> = HashMap::new();

    let ms_of_day = shanghai_ms_of_day(now_ts_ms).unwrap_or(0);
    let in_auction_accum_window = (CALL_AUCTION_LOCK_MS..=MORNING_OPEN_MS).contains(&ms_of_day);
    // 14:30:00 (52,200,000 ms) ..= 14:57:00 (53,820,000 ms)
    let in_late_accum_window = (52_200_000..=53_820_000).contains(&ms_of_day);
    let eff_elapsed_sec = effective_trading_ms(now_ts_ms)
        .map(|ms| (ms as f64 / 1_000.0).max(60.0))
        .unwrap_or(14_400.0);

    let yest_cohort = gene_memory.yesterday_cohort();

    for (idx, st) in stocks.iter().enumerate() {
        let is_vel_igniting = (st.in_v60_top50 && st.v60 >= 1.0) || st.v60 >= 2.0;
        let pullback_pct = if st.prev_close_cents > 0 && st.high_cents > st.last_cents {
            ((st.high_cents - st.last_cents) as f32 / (st.prev_close_cents as f32)) * 100.0
        } else {
            0.0
        };
        let is_pullback_3_5 = pullback_pct >= 3.5;
        let is_below_vwap = st.vwap_cents > 0 && st.last_cents < st.vwap_cents;

        let low_change_pct = if st.prev_close_cents > 0 && st.low_cents > 0 {
            ((f64::from(st.low_cents) - f64::from(st.prev_close_cents))
                / f64::from(st.prev_close_cents)
                * 100.0) as f32
        } else {
            0.0
        };
        let rebound_from_low_pct = st.change_pct - low_change_pct;
        let is_deep_water_reversal =
            low_change_pct <= -4.0 && rebound_from_low_pct > 7.0 && st.change_pct > 0.0;

        let is_auction_accum = in_auction_accum_window
            && st.auction_signal.as_ref().map_or(false, |r| {
                r.signal_tag == "竞价抢筹" || r.signal_tag == "弱转强"
            });

        let is_late_vwap_surge = in_late_accum_window
            && st.vwap_cents > 0
            && st.last_cents >= st.vwap_cents
            && st.change_pct > 0.0
            && has_late_volume_surge(st.buf, eff_elapsed_sec);

        let yest_closed_zt = yest_cohort
            .get(st.code)
            .map_or(false, |y| y.closed_limit_up);

        // Collect deduplicated THEMATIC-ONLY TagIds and extra string themes for this stock
        let mut unique_tag_ids: SmallVec<[(TagId, bool); 36]> = SmallVec::new();
        let mut extra_strs: SmallVec<[(&str, bool); 8]> = SmallVec::new();
        collect_stock_theme_keys(
            dict,
            st.profile,
            st.meta,
            &mut unique_tag_ids,
            &mut extra_strs,
        );

        for (tid, is_dark) in unique_tag_ids {
            if let Some(entry) = by_tag.get_mut(usize::from(tid)) {
                update_theme_stats(
                    entry,
                    idx,
                    st,
                    stocks,
                    is_dark,
                    is_vel_igniting,
                    is_pullback_3_5,
                    is_below_vwap,
                    is_deep_water_reversal,
                    is_auction_accum,
                    is_late_vwap_surge,
                    yest_closed_zt,
                );
            }
        }

        for (s, is_dark) in extra_strs {
            let entry = by_extra_str.entry(s.to_string()).or_default();
            update_theme_stats(
                entry,
                idx,
                st,
                stocks,
                is_dark,
                is_vel_igniting,
                is_pullback_3_5,
                is_below_vwap,
                is_deep_water_reversal,
                is_auction_accum,
                is_late_vwap_surge,
                yest_closed_zt,
            );
        }
    }

    // Precompute failed yesterday limit-up leaders per thematic tag in O(YesterdayCohort * tags)
    for (y_code, y_entry) in yest_cohort.iter() {
        if !y_entry.closed_limit_up {
            continue;
        }
        let today_eval = code_to_idx
            .get(y_code.as_str())
            .and_then(|&i| stocks.get(i));
        if today_eval.map_or(false, |s| s.seal.is_sealed) {
            continue;
        }
        let y_profile = dict.get(y_code);
        let y_meta = today_eval.and_then(|s| s.meta);
        let mut y_tags: SmallVec<[(TagId, bool); 36]> = SmallVec::new();
        let mut y_strs: SmallVec<[(&str, bool); 8]> = SmallVec::new();
        collect_stock_theme_keys(dict, y_profile, y_meta, &mut y_tags, &mut y_strs);

        let y_boards = y_entry.continuous_boards.max(1);
        for (tid, _) in y_tags {
            if let Some(entry) = by_tag.get_mut(usize::from(tid)) {
                record_failed_yesterday_leader(entry, y_boards, y_entry.seal_amount_yuan, y_entry.first_seal_ts_ms);
            }
        }
        for (s, _) in y_strs {
            let entry = by_extra_str.entry(s.to_string()).or_default();
            entry.is_thematic = true;
            record_failed_yesterday_leader(entry, y_boards, y_entry.seal_amount_yuan, y_entry.first_seal_ts_ms);
        }
    }

    // First pass: check if any non-defensive thematic sector is in Ignition or Dominance (for seesaw drain check)
    let mut offensive_ignition_count = 0u32;
    for (tid_usize, stats) in by_tag.iter().enumerate() {
        if !stats.is_thematic {
            continue;
        }
        let name = dict.tag_str(tid_usize as TagId).unwrap_or("");
        if DEFENSIVE_SECTOR_NAMES.contains(&name) {
            continue;
        }
        let (st_state, _) = classify_theme_lifecycle(stats, stocks, false);
        if matches!(st_state, SectorLifecycleState::Ignition | SectorLifecycleState::Dominance) {
            offensive_ignition_count += 1;
        }
    }
    for (name, stats) in &by_extra_str {
        if DEFENSIVE_SECTOR_NAMES.contains(&name.as_str()) {
            continue;
        }
        let (st_state, _) = classify_theme_lifecycle(stats, stocks, false);
        if matches!(st_state, SectorLifecycleState::Ignition | SectorLifecycleState::Dominance) {
            offensive_ignition_count += 1;
        }
    }
    let has_rival_ignition = offensive_ignition_count > 0;

    let mut lifecycle_by_tag = Vec::with_capacity(intern_len);
    for stats in &by_tag {
        lifecycle_by_tag.push(classify_theme_lifecycle(stats, stocks, has_rival_ignition));
    }
    let mut lifecycle_by_str = HashMap::with_capacity(by_extra_str.len());
    for (k, stats) in &by_extra_str {
        lifecycle_by_str.insert(k.clone(), classify_theme_lifecycle(stats, stocks, has_rival_ignition));
    }

    ThemeRegistry {
        by_tag,
        by_extra_str,
        lifecycle_by_tag,
        lifecycle_by_str,
    }
}

#[inline]
fn record_failed_yesterday_leader(
    entry: &mut ThemeStats,
    y_boards: u8,
    y_seal_yuan: f64,
    y_first_ts: Option<i64>,
) {
    if y_boards > entry.failed_yest_max_boards {
        entry.failed_yest_max_boards = y_boards;
    }
    if let Some(slot) = entry.failed_yest_tiers.iter_mut().find(|t| t.0 == y_boards) {
        if y_seal_yuan > slot.1 {
            slot.1 = y_seal_yuan;
        }
        if let Some(ts) = y_first_ts {
            slot.2 = Some(slot.2.map_or(ts, |prev| prev.min(ts)));
        }
    } else if entry.failed_yest_tiers.len() < 8 {
        entry.failed_yest_tiers.push((y_boards, y_seal_yuan, y_first_ts));
    }
}

#[inline]
fn push_unique_tid(unique_tag_ids: &mut SmallVec<[(TagId, bool); 36]>, tid: TagId, is_dark: bool) {
    if let Some(existing) = unique_tag_ids.iter_mut().find(|(id, _)| *id == tid) {
        if is_dark {
            existing.1 = true;
        }
    } else {
        unique_tag_ids.push((tid, is_dark));
    }
}

#[inline]
fn push_unique_str<'a>(
    dict: &StockDictionary,
    unique_tag_ids: &mut SmallVec<[(TagId, bool); 36]>,
    extra_strs: &mut SmallVec<[(&'a str, bool); 8]>,
    raw: &'a str,
    is_dark: bool,
) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(tid) = dict.interner().lookup(trimmed) {
        push_unique_tid(unique_tag_ids, tid, is_dark);
    } else if let Some(existing) = extra_strs.iter_mut().find(|(s, _)| *s == trimmed) {
        if is_dark {
            existing.1 = true;
        }
    } else {
        extra_strs.push((trimmed, is_dark));
    }
}

fn collect_stock_theme_keys<'a>(
    dict: &'a StockDictionary,
    profile: Option<&'a StockStaticProfile>,
    meta: Option<&'a IntradayPoolMeta>,
    unique_tag_ids: &mut SmallVec<[(TagId, bool); 36]>,
    extra_strs: &mut SmallVec<[(&'a str, bool); 8]>,
) {
    if let Some(p) = profile {
        if let Some(id) = p.industry_l3_id {
            push_unique_tid(unique_tag_ids, id, false);
        }
        // Geographic province_id and city_id are intentionally excluded from thematic registry
        // so regions never pollute 10cm->20cm arbitrage or telegraph matching.
        for &cid in &p.concept_ids {
            push_unique_tid(unique_tag_ids, cid, false);
        }
        push_unique_str(dict, unique_tag_ids, extra_strs, &p.industry_l1, false);
        push_unique_str(dict, unique_tag_ids, extra_strs, &p.industry_l2, false);

        if !p.intraday_reason_ids.is_empty() {
            for &rid in &p.intraday_reason_ids {
                push_unique_tid(unique_tag_ids, rid, true);
            }
        } else if meta.map_or(true, |m| m.reasons.is_empty()) {
            for &hid in &p.hist_reason_ids {
                push_unique_tid(unique_tag_ids, hid, true);
            }
        }
    }

    if let Some(m) = meta {
        for raw_r in &m.reasons {
            for part in split_plus_reasons(raw_r) {
                push_unique_str(dict, unique_tag_ids, extra_strs, part, true);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_theme_stats(
    entry: &mut ThemeStats,
    idx: usize,
    st: &EvalStock<'_>,
    stocks: &[EvalStock<'_>],
    is_dark: bool,
    is_vel_igniting: bool,
    is_pullback_3_5: bool,
    is_below_vwap: bool,
    is_deep_water_reversal: bool,
    is_auction_accum: bool,
    is_late_vwap_surge: bool,
    yest_closed_zt: bool,
) {
    entry.is_thematic = true;
    if is_dark {
        entry.is_dark_theme = true;
    }
    entry.active_count += 1;
    if st.change_pct > entry.max_change_pct {
        entry.max_change_pct = st.change_pct;
    }
    if st.change_pct > 0.0 {
        entry.positive_follower_count += 1;
    }

    if st.seal.is_sealed {
        entry.sealed_count += 1;
        if st.continuous_boards >= 2 || st.board.is_elastic() {
            entry.has_height_or_elastic_seal = true;
        }
        if st.seal.withdraw_3s_pct <= -25.0 {
            entry.has_front_seal_withdraw = true;
        }
        if st.seal.seal_float_ratio_pct > entry.max_dragon_seal_float_pct {
            entry.max_dragon_seal_float_pct = st.seal.seal_float_ratio_pct;
        }
        if st.seal.seal_turnover_ratio > entry.max_dragon_seal_turnover_ratio {
            entry.max_dragon_seal_turnover_ratio = st.seal.seal_turnover_ratio;
        }
        entry.earliest_sealed_today_idx = Some(match entry.earliest_sealed_today_idx {
            None => idx,
            Some(prev) => {
                let prev_st = &stocks[prev];
                if st
                    .first_seal_time
                    .cmp(&prev_st.first_seal_time)
                    .then_with(|| {
                        prev_st
                            .seal
                            .seal_amount_yuan
                            .total_cmp(&st.seal.seal_amount_yuan)
                    })
                    .then_with(|| st.code.cmp(prev_st.code))
                    .is_lt()
                {
                    idx
                } else {
                    prev
                }
            }
        });
        entry.best_sealed_idx = Some(match entry.best_sealed_idx {
            None => idx,
            Some(prev) => {
                if compare_sealed_dragon_priority(st, &stocks[prev]).is_lt() {
                    idx
                } else {
                    prev
                }
            }
        });

        if st.board == BoardType::Main10 {
            entry.main10_sealed_count += 1;
            entry.best_main10_sealed_idx = Some(match entry.best_main10_sealed_idx {
                None => idx,
                Some(prev) => {
                    if compare_sealed_dragon_priority(st, &stocks[prev]).is_lt() {
                        idx
                    } else {
                        prev
                    }
                }
            });
        } else if st.board.is_elastic() {
            entry.best_sealed_elastic_idx = Some(match entry.best_sealed_elastic_idx {
                None => idx,
                Some(prev) => {
                    if compare_sealed_dragon_priority(st, &stocks[prev]).is_lt() {
                        idx
                    } else {
                        prev
                    }
                }
            });
        }
    } else if st.is_broken {
        entry.broken_count += 1;
    }

    if st.float_mkt_cap_yi >= 50.0 && is_below_vwap && st.change_pct <= -1.5 {
        entry.has_cap_core_breaking_vwap = true;
    }

    if is_vel_igniting {
        entry.vel_ignition_count += 1;
    }
    if is_pullback_3_5 {
        entry.pullback_3_5_count += 1;
    }
    if is_below_vwap {
        entry.below_vwap_count += 1;
    }
    if is_deep_water_reversal {
        entry.has_deep_water_reversal = true;
    }
    if is_auction_accum {
        entry.auction_rush_or_wts_count += 1;
    }
    if is_late_vwap_surge {
        entry.late_vwap_surge_count += 1;
    }

    if st.board.is_elastic() {
        if st.v60 > entry.max_elastic_vel_1m_pct {
            entry.max_elastic_vel_1m_pct = st.v60;
        }
        if st.v60 >= 1.5 || st.change_pct > 3.0 {
            entry.best_elastic_idx = Some(match entry.best_elastic_idx {
                None => idx,
                Some(prev) => {
                    if compare_elastic_candidate(st, &stocks[prev]).is_lt() {
                        idx
                    } else {
                        prev
                    }
                }
            });
        }
    }

    entry.best_any_idx = Some(match entry.best_any_idx {
        None => idx,
        Some(prev) => {
            let prev_st = &stocks[prev];
            if st.seal.is_sealed && !prev_st.seal.is_sealed {
                idx
            } else if !st.seal.is_sealed && prev_st.seal.is_sealed {
                prev
            } else if st.seal.is_sealed && prev_st.seal.is_sealed {
                if compare_sealed_dragon_priority(st, prev_st).is_lt() {
                    idx
                } else {
                    prev
                }
            } else if st.change_pct > prev_st.change_pct {
                idx
            } else {
                prev
            }
        }
    });

    // Insert into top-3 float_mkt_cap_yi slots
    let cap = st.float_mkt_cap_yi;
    if cap > entry.top3_caps[0].0 {
        entry.top3_caps[2] = entry.top3_caps[1];
        entry.top3_caps[1] = entry.top3_caps[0];
        entry.top3_caps[0] = (cap, idx);
    } else if cap > entry.top3_caps[1].0 {
        entry.top3_caps[2] = entry.top3_caps[1];
        entry.top3_caps[1] = (cap, idx);
    } else if cap > entry.top3_caps[2].0 {
        entry.top3_caps[2] = (cap, idx);
    }

    if yest_closed_zt {
        entry.yest_zt_count += 1;
        entry.yest_zt_sum_change_pct += f64::from(st.change_pct);
        if st.seal.is_sealed {
            entry.yest_zt_promoted_count += 1;
        }
    }
}

fn classify_theme_lifecycle(
    stats: &ThemeStats,
    stocks: &[EvalStock<'_>],
    has_rival_ignition: bool,
) -> (SectorLifecycleState, f32) {
    if !stats.is_thematic || (stats.active_count == 0 && stats.yest_zt_count == 0) {
        return (SectorLifecycleState::Neutral, 0.0);
    }

    let touched_total = stats.sealed_count + stats.broken_count;
    let broken_rate_pct = if touched_total > 0 {
        (stats.broken_count as f32 / touched_total as f32) * 100.0
    } else {
        0.0
    };

    // 1. Dominance (`强势主升` - Playbook §四.3):
    //    - 梯队高度: sealed >= 3 AND contains >=2-board continuous promotion OR 20cm/30cm elastic seal
    //    - 中军厚度: capacity cores (`>= 50亿`) present, avg change > 3.5%, all above VWAP
    //    - 封板硬度: broken_rate <= 25%, dragon seal_float_ratio >= 2.0% or seal_turnover_ratio >= 1.5
    if stats.sealed_count >= 3
        && stats.has_height_or_elastic_seal
        && broken_rate_pct <= 25.0
        && (stats.max_dragon_seal_float_pct >= 2.0 || stats.max_dragon_seal_turnover_ratio >= 1.5)
        && stats.top3_caps[0].0 >= 50.0
    {
        let mut cap_cnt = 0u32;
        let mut cap_chg_sum = 0.0f32;
        let mut cap_above_vwap = 0u32;
        for &(cap, s_idx) in &stats.top3_caps {
            if s_idx == usize::MAX || cap < 50.0 {
                continue;
            }
            let st = &stocks[s_idx];
            cap_cnt += 1;
            cap_chg_sum += st.change_pct;
            if st.vwap_cents == 0 || st.last_cents >= st.vwap_cents {
                cap_above_vwap += 1;
            }
        }
        let avg_cap_chg = if cap_cnt > 0 {
            cap_chg_sum / (cap_cnt as f32)
        } else {
            0.0
        };
        let cap_vwap_ok =
            cap_cnt > 0 && (cap_above_vwap == cap_cnt || (cap_cnt == 3 && cap_above_vwap >= 2));
        if avg_cap_chg > 3.5 && cap_vwap_ok {
            let score = (85.0 + (stats.sealed_count as f32) * 2.0).min(99.0);
            return (SectorLifecycleState::Dominance, score);
        }
    }

    let dragon_confirmed =
        stats.max_dragon_seal_float_pct >= 1.5 || stats.max_elastic_vel_1m_pct >= 4.0;
    let is_igniting = stats.vel_ignition_count >= 3 && dragon_confirmed;

    // 2. Retreat (`资金撤退` - Playbook §四.4):
    //    (a) Overnight nuke: yesterday limit-up count >= 3, avg change < -1.5%, promotion < 20%
    //    (b) Intraday bull-trap / broken distribution: (broken_rate >= 40% OR >50% pullback >= 3.5%) AND >50% below VWAP
    //    (c) Seesaw drain: rival offensive sector igniting while this sector's front seal withdraws or capacity core breaks VWAP
    let yest_nuke = if stats.yest_zt_count >= 3 {
        let yest_avg = (stats.yest_zt_sum_change_pct / f64::from(stats.yest_zt_count)) as f32;
        let promo_pct = (stats.yest_zt_promoted_count as f32 / stats.yest_zt_count as f32) * 100.0;
        yest_avg < -1.5 && promo_pct < 20.0
    } else {
        false
    };
    let intraday_trap = stats.active_count >= 2
        && (broken_rate_pct >= 40.0 || stats.pullback_3_5_count * 2 > stats.active_count)
        && stats.below_vwap_count * 2 > stats.active_count;
    let seesaw_drain = has_rival_ignition
        && !is_igniting
        && stats.sealed_count < 3
        && stats.active_count >= 2
        && (stats.has_front_seal_withdraw || stats.has_cap_core_breaking_vwap)
        && stats.below_vwap_count * 2 >= stats.active_count;
    if yest_nuke || intraday_trap || seesaw_drain {
        let score = (72.0 + broken_rate_pct * 0.2).min(95.0);
        return (SectorLifecycleState::Retreat, score);
    }

    // 3. Ignition (`异动点火` - Playbook §四.2):
    //    >= 3 stocks in 1-min velocity Top 50 (or velocity_1m >= 2.0%) AND dragon confirmed
    if is_igniting {
        let score = (70.0 + (stats.vel_ignition_count as f32) * 2.5).min(84.5);
        return (SectorLifecycleState::Ignition, score);
    }

    // 4. Accumulation (`资金抢筹` - Playbook §四.1):
    //    09:20-09:30 >= 3 stocks with 竞价抢筹/弱转强, OR 14:30-14:57 >= 3 stocks above VWAP with >2.2x volume surge,
    //    OR deep-water reversal (low <= -4%, rebound > 7%, change > 0%, and >= 2 green members including followers)
    if stats.auction_rush_or_wts_count >= 3
        || stats.late_vwap_surge_count >= 3
        || (stats.has_deep_water_reversal && stats.positive_follower_count >= 2)
    {
        return (SectorLifecycleState::Accumulation, 65.0);
    }

    let base_score = (10.0 + (stats.sealed_count as f32) * 8.0 + stats.max_change_pct.max(0.0)).min(49.0);
    (SectorLifecycleState::Neutral, base_score)
}

#[inline]
fn lifecycle_priority(s: SectorLifecycleState) -> u8 {
    match s {
        SectorLifecycleState::Dominance => 4,
        SectorLifecycleState::Retreat => 3,
        SectorLifecycleState::Ignition => 2,
        SectorLifecycleState::Accumulation => 1,
        SectorLifecycleState::Neutral => 0,
    }
}

fn has_late_volume_surge(buf: &TickRingBuffer, eff_elapsed_sec: f64) -> bool {
    if buf.len() < 2 {
        return false;
    }
    let Some(latest) = buf.latest_slot() else {
        return false;
    };
    let Some(oldest) = buf.slot_from_latest(buf.len() - 1) else {
        return false;
    };
    let dt_sec = ((latest.ts_ms - oldest.ts_ms) as f64 / 1_000.0).max(1.0);
    if latest.volume_lots <= oldest.volume_lots || latest.volume_lots == 0 {
        return false;
    }
    let recent_lots_per_sec = (latest.volume_lots - oldest.volume_lots) as f64 / dt_sec;
    let day_avg_lots_per_sec = (latest.volume_lots as f64) / eff_elapsed_sec.max(60.0);
    day_avg_lots_per_sec > 0.0 && (recent_lots_per_sec / day_avg_lots_per_sec) > 2.2
}

fn build_column_clusters(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    ordered_indices: &[usize],
    registry: &ThemeRegistry,
) -> ColumnClusters {
    if ordered_indices.is_empty() {
        return ColumnClusters::default();
    }

    let mut industries_l3 = ClusterAccumulator::new();
    let mut concepts = ClusterAccumulator::new();
    let mut dark_themes_plus = ClusterAccumulator::new();
    let mut regions = ClusterAccumulator::new();
    let mut ngrams_2 = ClusterAccumulator::new();
    let mut ngrams_1 = ClusterAccumulator::new();

    for &idx in ordered_indices {
        let st = &stocks[idx];

        if let Some(p) = st.profile {
            // 1. Shenwan L3 Industry
            if let Some(ind_id) = p.industry_l3_id {
                industries_l3.record_tag_id(dict, ind_id, st);
            }

            // 2. Concepts
            for &cid in &p.concept_ids {
                concepts.record_tag_id(dict, cid, st);
            }

            // 3. Regions (counting BOTH province and city, deduplicated if municipality)
            match (p.province_id, p.city_id) {
                (Some(prov), Some(city)) if prov == city => {
                    regions.record_tag_id(dict, prov, st);
                }
                (prov_opt, city_opt) => {
                    if let Some(prov) = prov_opt {
                        regions.record_tag_id(dict, prov, st);
                    }
                    if let Some(city) = city_opt {
                        regions.record_tag_id(dict, city, st);
                    }
                }
            }

            // 4. N-grams (from pre-interned profile vectors)
            for &g2 in &p.ngram2_ids {
                ngrams_2.record_tag_id(dict, g2, st);
            }
            for &g1 in &p.ngram1_ids {
                ngrams_1.record_tag_id(dict, g1, st);
            }
        } else {
            let tok = tokenize_stock_name(st.name);
            for g2 in &tok.ngrams_2 {
                ngrams_2.record_str(dict, g2, st);
            }
            for g1 in &tok.ngrams_1 {
                ngrams_1.record_str(dict, g1, st);
            }
        }

        // 5. `+` Dark Themes (merging profile intraday_reason_ids + IntradayPoolMeta::reasons; fallback hist_reason_ids)
        let mut seen_dark_ids: SmallVec<[TagId; 12]> = SmallVec::new();
        let mut seen_dark_strs: SmallVec<[&str; 8]> = SmallVec::new();

        if let Some(m) = st.meta {
            for raw_r in &m.reasons {
                for part in split_plus_reasons(raw_r) {
                    if let Some(tid) = dict.interner().lookup(part) {
                        if !seen_dark_ids.contains(&tid) {
                            seen_dark_ids.push(tid);
                            dark_themes_plus.record_tag_id(dict, tid, st);
                        }
                    } else if !seen_dark_strs.contains(&part) {
                        seen_dark_strs.push(part);
                        dark_themes_plus.record_str(dict, part, st);
                    }
                }
            }
        }

        if let Some(p) = st.profile {
            if !p.intraday_reason_ids.is_empty() {
                for &rid in &p.intraday_reason_ids {
                    if !seen_dark_ids.contains(&rid) {
                        seen_dark_ids.push(rid);
                        dark_themes_plus.record_tag_id(dict, rid, st);
                    }
                }
            } else if seen_dark_ids.is_empty() && seen_dark_strs.is_empty() {
                for &hid in &p.hist_reason_ids {
                    if !seen_dark_ids.contains(&hid) {
                        seen_dark_ids.push(hid);
                        dark_themes_plus.record_tag_id(dict, hid, st);
                    }
                }
            }
        }
    }

    ColumnClusters {
        industries_l3: industries_l3.finalize(dict, registry, true),
        concepts: concepts.finalize(dict, registry, true),
        dark_themes_plus: dark_themes_plus.finalize(dict, registry, true),
        regions: regions.finalize(dict, registry, false),
        ngrams_2: ngrams_2.finalize(dict, registry, false),
        ngrams_1: ngrams_1.finalize(dict, registry, false),
    }
}

struct ClusterAccumulator<'a> {
    by_id: HashMap<TagId, (u32, &'a EvalStock<'a>)>,
    by_str: HashMap<String, (u32, &'a EvalStock<'a>, bool)>,
}

impl<'a> ClusterAccumulator<'a> {
    fn new() -> Self {
        Self {
            by_id: HashMap::new(),
            by_str: HashMap::new(),
        }
    }

    #[inline]
    fn record_tag_id(&mut self, _dict: &StockDictionary, id: TagId, st: &'a EvalStock<'a>) {
        self.by_id
            .entry(id)
            .and_modify(|(cnt, _)| *cnt += 1)
            .or_insert((1, st));
    }

    fn record_str(&mut self, dict: &StockDictionary, raw: &str, st: &'a EvalStock<'a>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(id) = dict.interner().lookup(trimmed) {
            self.record_tag_id(dict, id, st);
            return;
        }
        if let Some((cnt, _, _)) = self.by_str.get_mut(trimmed) {
            *cnt += 1;
        } else {
            let is_noise = dict.stopword_filter().is_noise(trimmed);
            self.by_str.insert(trimmed.to_string(), (1, st, is_noise));
        }
    }

    fn finalize(
        self,
        dict: &StockDictionary,
        registry: &ThemeRegistry,
        attach_lifecycle: bool,
    ) -> Vec<ClusterEntry> {
        let mut out = Vec::with_capacity(self.by_id.len() + self.by_str.len());

        for (id, (hit_count, dragon)) in self.by_id {
            let Some(key_str) = dict.tag_str(id) else {
                continue;
            };
            let is_noise = dict.is_tag_noise(id);
            let (lifecycle, lifecycle_score) = if attach_lifecycle && !is_noise {
                registry
                    .lifecycle_by_tag
                    .get(usize::from(id))
                    .copied()
                    .unwrap_or((SectorLifecycleState::Neutral, 10.0))
            } else {
                (SectorLifecycleState::Neutral, 10.0)
            };
            out.push(ClusterEntry {
                dimension_key: key_str.to_string(),
                hit_count,
                dragon_code: dragon.code.to_string(),
                dragon_name: dragon.name.to_string(),
                dragon_change_pct: dragon.change_pct,
                lifecycle,
                lifecycle_score,
                is_noise,
            });
        }

        for (key_str, (hit_count, dragon, is_noise)) in self.by_str {
            let (lifecycle, lifecycle_score) = if attach_lifecycle && !is_noise {
                registry.lookup_lifecycle(dict, &key_str)
            } else {
                (SectorLifecycleState::Neutral, 10.0)
            };
            out.push(ClusterEntry {
                dimension_key: key_str,
                hit_count,
                dragon_code: dragon.code.to_string(),
                dragon_name: dragon.name.to_string(),
                dragon_change_pct: dragon.change_pct,
                lifecycle,
                lifecycle_score,
                is_noise,
            });
        }

        out.sort_unstable_by(|a, b| {
            b.hit_count
                .cmp(&a.hit_count)
                .then_with(|| (!b.is_noise).cmp(&(!a.is_noise)))
                .then_with(|| b.lifecycle_score.total_cmp(&a.lifecycle_score))
                .then_with(|| b.dragon_change_pct.total_cmp(&a.dragon_change_pct))
                .then_with(|| a.dimension_key.cmp(&b.dimension_key))
        });
        out.truncate(MAX_CLUSTERS_PER_DIM);
        out
    }
}

fn build_elastic_arbitrage_pairs(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    registry: &ThemeRegistry,
) -> (Vec<ElasticArbitragePair>, HashSet<String>) {
    let mut pairs: Vec<(bool, ElasticArbitragePair)> = Vec::new();
    let mut elastic_dragon_codes: HashSet<String> = HashSet::new();

    for (tid_usize, stats) in registry.by_tag.iter().enumerate() {
        let tid = tid_usize as TagId;
        if !stats.is_thematic || dict.is_tag_noise(tid) || stats.main10_sealed_count < 2 {
            continue;
        }
        if let Some(se_idx) = stats.best_sealed_elastic_idx {
            elastic_dragon_codes.insert(stocks[se_idx].code.to_string());
        }
        let (Some(main_idx), Some(el_idx), Some(theme_name)) = (
            stats.best_main10_sealed_idx,
            stats.best_elastic_idx,
            dict.tag_str(tid),
        ) else {
            continue;
        };
        let main_st = &stocks[main_idx];
        let el_st = &stocks[el_idx];
        elastic_dragon_codes.insert(el_st.code.to_string());
        pairs.push((
            stats.is_dark_theme,
            ElasticArbitragePair {
                theme_name: theme_name.to_string(),
                main_board_sealed_count: stats.main10_sealed_count,
                main_dragon_code: main_st.code.to_string(),
                main_dragon_name: main_st.name.to_string(),
                elastic_dragon_code: el_st.code.to_string(),
                elastic_dragon_name: el_st.name.to_string(),
                elastic_board: el_st.board,
                elastic_change_pct: el_st.change_pct,
                elastic_velocity_1m_pct: el_st.v60,
            },
        ));
    }

    for (theme_name, stats) in &registry.by_extra_str {
        if !stats.is_thematic
            || dict.stopword_filter().is_noise(theme_name)
            || stats.main10_sealed_count < 2
        {
            continue;
        }
        if let Some(se_idx) = stats.best_sealed_elastic_idx {
            elastic_dragon_codes.insert(stocks[se_idx].code.to_string());
        }
        let (Some(main_idx), Some(el_idx)) = (stats.best_main10_sealed_idx, stats.best_elastic_idx)
        else {
            continue;
        };
        let main_st = &stocks[main_idx];
        let el_st = &stocks[el_idx];
        elastic_dragon_codes.insert(el_st.code.to_string());
        pairs.push((
            stats.is_dark_theme,
            ElasticArbitragePair {
                theme_name: theme_name.clone(),
                main_board_sealed_count: stats.main10_sealed_count,
                main_dragon_code: main_st.code.to_string(),
                main_dragon_name: main_st.name.to_string(),
                elastic_dragon_code: el_st.code.to_string(),
                elastic_dragon_name: el_st.name.to_string(),
                elastic_board: el_st.board,
                elastic_change_pct: el_st.change_pct,
                elastic_velocity_1m_pct: el_st.v60,
            },
        ));
    }

    pairs.sort_unstable_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.main_board_sealed_count.cmp(&a.1.main_board_sealed_count))
            .then_with(|| {
                b.1.elastic_velocity_1m_pct
                    .total_cmp(&a.1.elastic_velocity_1m_pct)
            })
            .then_with(|| b.1.elastic_change_pct.total_cmp(&a.1.elastic_change_pct))
            .then_with(|| a.1.theme_name.cmp(&b.1.theme_name))
    });
    pairs.truncate(MAX_ELASTIC_PAIRS);

    let out = pairs.into_iter().map(|(_, p)| p).collect();
    (out, elastic_dragon_codes)
}

fn compute_earliest_in_primary_themes<'a>(
    dict: &'a StockDictionary,
    stocks: &'a [EvalStock<'a>],
    dragon_ordered_sealed: &[usize],
) -> HashSet<&'a str> {
    let mut seen_primary: HashSet<String> = HashSet::new();
    let mut winners: HashSet<&'a str> = HashSet::new();

    for &idx in dragon_ordered_sealed {
        let st = &stocks[idx];
        let Some(primary_key) = primary_theme_key(dict, st.profile, st.meta) else {
            continue;
        };
        if seen_primary.insert(primary_key) {
            winners.insert(st.code);
        }
    }
    winners
}

fn primary_theme_key(
    dict: &StockDictionary,
    profile: Option<&StockStaticProfile>,
    meta: Option<&IntradayPoolMeta>,
) -> Option<String> {
    if let Some(m) = meta {
        for raw_r in &m.reasons {
            if let Some(first_part) = split_plus_reasons(raw_r).into_iter().next() {
                return Some(format!("dark:{first_part}"));
            }
        }
    }
    if let Some(p) = profile {
        if let Some(&first_id) = p.intraday_reason_ids.first() {
            if let Some(s) = dict.tag_str(first_id) {
                return Some(format!("dark:{s}"));
            }
        }
        if let Some(ind_id) = p.industry_l3_id {
            if let Some(s) = dict.tag_str(ind_id) {
                return Some(format!("ind:{s}"));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn classify_dragon_role(
    idx: usize,
    st: &EvalStock<'_>,
    max_space_height: u8,
    elastic_dragon_codes: &HashSet<String>,
    earliest_in_primary_theme: &HashSet<&str>,
    dict: &StockDictionary,
    registry: &ThemeRegistry,
    gene_memory: &GeneMemoryEngine,
) -> DragonRole {
    if st.continuous_boards == max_space_height && max_space_height >= 2 {
        return DragonRole::SpaceDragon;
    }
    if is_cutoff_dragon(idx, st, dict, registry, gene_memory) {
        return DragonRole::CutoffDragon;
    }
    if st.board.is_elastic() && elastic_dragon_codes.contains(st.code) {
        return DragonRole::ElasticDragon20;
    }
    if st.float_mkt_cap_yi >= 80.0 {
        return DragonRole::CapacityCore;
    }
    if earliest_in_primary_theme.contains(st.code) {
        return DragonRole::IntradayDragon;
    }
    DragonRole::Follower
}

fn is_cutoff_dragon(
    idx: usize,
    st: &EvalStock<'_>,
    dict: &StockDictionary,
    registry: &ThemeRegistry,
    gene_memory: &GeneMemoryEngine,
) -> bool {
    // Playbook §二.3: must seal before 10:00:00, seal_float_ratio > 2.0%, AND be the *earliest*
    // sealed stock in that shared theme today while usurping an unsealed yesterday front-runner.
    if st.first_seal_time.is_empty()
        || st.first_seal_time.as_str() > "10:00:00"
        || st.seal.seal_float_ratio_pct <= 2.0
    {
        return false;
    }

    let yest = gene_memory.yesterday_cohort();
    if yest.is_empty() {
        return false;
    }

    let my_yest = yest.get(st.code);
    let my_yest_boards = my_yest
        .filter(|y| y.closed_limit_up)
        .map_or(0, |y| y.continuous_boards.max(1));
    let my_yest_seal = my_yest.map_or(0.0, |y| y.seal_amount_yuan);
    let my_yest_first_ts = my_yest.and_then(|y| y.first_seal_ts_ms);

    let mut my_tags: SmallVec<[(TagId, bool); 36]> = SmallVec::new();
    let mut my_strs: SmallVec<[(&str, bool); 8]> = SmallVec::new();
    collect_stock_theme_keys(dict, st.profile, st.meta, &mut my_tags, &mut my_strs);

    let theme_usurps = |stats: &ThemeStats| -> bool {
        if !stats.is_thematic || stats.earliest_sealed_today_idx != Some(idx) {
            return false;
        }
        if stats.failed_yest_max_boards > my_yest_boards
            && (stats.failed_yest_max_boards >= 2 || my_yest_boards >= 1)
        {
            return true;
        }
        if my_yest_boards >= 1 {
            if let Some(&(_, max_seal, min_ts_opt)) = stats
                .failed_yest_tiers
                .iter()
                .find(|t| t.0 == my_yest_boards)
            {
                if max_seal > my_yest_seal && max_seal > 0.0 {
                    return true;
                }
                if let (Some(t_other), Some(t_me)) = (min_ts_opt, my_yest_first_ts) {
                    if t_other < t_me {
                        return true;
                    }
                }
            }
        }
        false
    };

    for &(tid, _) in &my_tags {
        if dict.is_tag_noise(tid) {
            continue;
        }
        if let Some(stats) = registry.by_tag.get(usize::from(tid)) {
            if theme_usurps(stats) {
                return true;
            }
        }
    }
    for &(ms, _) in &my_strs {
        if dict.stopword_filter().is_noise(ms) {
            continue;
        }
        if let Some(stats) = registry.by_extra_str.get(ms) {
            if theme_usurps(stats) {
                return true;
            }
        }
    }

    false
}

fn build_board_ladder(
    limit_up_cards: &[LimitUpGeneCard],
    gene_memory: &GeneMemoryEngine,
) -> Vec<BoardLadderTier> {
    if limit_up_cards.is_empty() {
        return Vec::new();
    }

    let mut by_height: HashMap<u8, Vec<LimitUpGeneCard>> = HashMap::new();
    for card in limit_up_cards {
        by_height
            .entry(card.continuous_boards.max(1))
            .or_default()
            .push(card.clone());
    }

    let yest = gene_memory.yesterday_cohort();
    let mut tiers: Vec<BoardLadderTier> = by_height
        .into_iter()
        .map(|(height, mut cards)| {
            cards.sort_unstable_by(|a, b| {
                a.first_seal_time
                    .cmp(&b.first_seal_time)
                    .then_with(|| b.seal_amount_yuan.total_cmp(&a.seal_amount_yuan))
                    .then_with(|| a.code.cmp(&b.code))
            });
            let promotion_rate_pct = if height >= 2 {
                let prev_cnt = yest.count_at_board_height(height - 1);
                if prev_cnt > 0 {
                    (cards.len() as f32 / prev_cnt as f32) * 100.0
                } else {
                    0.0
                }
            } else {
                0.0
            };
            BoardLadderTier {
                board_height: height,
                promotion_rate_pct,
                stocks: cards,
            }
        })
        .collect();

    tiers.sort_unstable_by(|a, b| b.board_height.cmp(&a.board_height));
    tiers
}

fn compute_market_sentiment(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    registry: &ThemeRegistry,
    gene_memory: &GeneMemoryEngine,
    max_space_height: u8,
    space_dragon_name: String,
    est_turnover_diff_pct: f32,
) -> MarketSentimentSummary {
    let mut limit_up_count: u32 = 0;
    let mut broken_board_count: u32 = 0;
    let mut limit_down_count: u32 = 0;
    let mut nuke_count: u32 = 0;

    let yest = gene_memory.yesterday_cohort();

    let mut yest_zt_obs_count: u32 = 0;
    let mut yest_zt_sum_chg: f64 = 0.0;
    let mut yest_zt_promoted: u32 = 0;

    let mut yest_cont_obs_count: u32 = 0;
    let mut yest_cont_sum_chg: f64 = 0.0;
    let mut yest_cont_promoted: u32 = 0;

    for st in stocks {
        if st.seal.is_sealed {
            limit_up_count += 1;
        } else if st.is_broken {
            broken_board_count += 1;
        }
        if st.is_limit_down {
            limit_down_count += 1;
        }

        let drawdown_pct = if st.prev_close_cents > 0 && st.high_cents > st.last_cents {
            ((st.high_cents - st.last_cents) as f32 / (st.prev_close_cents as f32)) * 100.0
        } else {
            0.0
        };

        let yest_entry = yest.get(st.code);
        let was_yest_zt = yest_entry.map_or(false, |y| y.closed_limit_up);
        if was_yest_zt {
            yest_zt_obs_count += 1;
            yest_zt_sum_chg += f64::from(st.change_pct);
            if st.seal.is_sealed {
                yest_zt_promoted += 1;
            }
            if yest_entry.filter(|y| y.continuous_boards >= 2).is_some() {
                yest_cont_obs_count += 1;
                yest_cont_sum_chg += f64::from(st.change_pct);
                if st.seal.is_sealed {
                    yest_cont_promoted += 1;
                }
            }
        }

        if st.is_limit_down || (was_yest_zt && st.change_pct <= -5.0) || drawdown_pct >= 7.0 {
            nuke_count += 1;
        }
    }

    let total_touched = limit_up_count + broken_board_count;
    let broken_rate_pct = if total_touched > 0 {
        (broken_board_count as f32 / total_touched as f32) * 100.0
    } else {
        0.0
    };

    let prev_zt_premium_pct = if yest_zt_obs_count > 0 {
        (yest_zt_sum_chg / f64::from(yest_zt_obs_count)) as f32
    } else {
        0.0
    };

    let prev_continuous_premium_pct = if yest_cont_obs_count > 0 {
        (yest_cont_sum_chg / f64::from(yest_cont_obs_count)) as f32
    } else {
        0.0
    };

    // Playbook §三: promotion_rate_pct (`连板晋级率`) measures yesterday's `>=2板` continuous cohort advancing today,
    // falling back to all yesterday limit-ups only when yesterday had zero `>=2板` stocks.
    let yest_cont_total = yest.continuous_entries().count() as u32;
    let promotion_rate_pct = if yest_cont_total > 0 {
        let denom_cont = yest_cont_total.max(yest_cont_obs_count);
        (yest_cont_promoted as f32 / denom_cont as f32) * 100.0
    } else {
        let yest_zt_total = yest.limit_up_entries().count() as u32;
        let denom_zt = yest_zt_total.max(yest_zt_obs_count);
        if denom_zt > 0 {
            (yest_zt_promoted as f32 / denom_zt as f32) * 100.0
        } else {
            0.0
        }
    };

    let defensive_active = DEFENSIVE_SECTOR_NAMES.iter().any(|&sec| {
        matches!(
            registry.lookup_lifecycle(dict, sec).0,
            SectorLifecycleState::Accumulation
                | SectorLifecycleState::Ignition
                | SectorLifecycleState::Dominance
        )
    });
    let defensive_seesaw_warning =
        defensive_active && (broken_rate_pct >= 30.0 || prev_zt_premium_pct < 0.0);

    let cycle_phase = classify_market_cycle_phase(
        limit_up_count,
        broken_rate_pct,
        prev_zt_premium_pct,
        promotion_rate_pct,
        max_space_height,
        nuke_count,
        defensive_seesaw_warning,
    );

    MarketSentimentSummary {
        cycle_phase,
        est_turnover_diff_pct,
        limit_up_count,
        broken_board_count,
        broken_rate_pct,
        limit_down_count,
        prev_zt_premium_pct,
        prev_continuous_premium_pct,
        promotion_rate_pct,
        max_space_height,
        space_dragon_name,
        defensive_seesaw_warning,
    }
}

fn classify_market_cycle_phase(
    limit_up_count: u32,
    broken_rate_pct: f32,
    prev_zt_premium_pct: f32,
    promotion_rate_pct: f32,
    max_space_height: u8,
    nuke_count: u32,
    defensive_seesaw_warning: bool,
) -> MarketCyclePhase {
    // ⑤ Retreat (`分歧退潮期` evaluated BEFORE Climax so high-volume divergence days with negative premium never classify as Climax)
    if (broken_rate_pct >= 35.0 && prev_zt_premium_pct < -0.5)
        || (defensive_seesaw_warning && broken_rate_pct >= 30.0 && prev_zt_premium_pct < -0.5)
    {
        return MarketCyclePhase::Retreat;
    }

    // ④ Climax (`高潮亢奋期`): limit-up surge (>90 with non-negative premium, or >=60 with >=45% promotion & >=2.5% premium)
    if (limit_up_count > 90 && prev_zt_premium_pct >= 0.0 && broken_rate_pct < 35.0)
        || (limit_up_count >= 60 && promotion_rate_pct >= 45.0 && prev_zt_premium_pct >= 2.5)
    {
        return MarketCyclePhase::Climax;
    }

    // ③ Fermentation (`发酵主升期`): prev_zt_premium >= +2.0% & broken_rate < 25% & max_space_height >= 4
    if prev_zt_premium_pct >= 2.0 && broken_rate_pct < 25.0 && max_space_height >= 4 {
        return MarketCyclePhase::Fermentation;
    }

    // ① IcePoint (`冰点期`): max_space_height <= 2 & prev_zt_premium < 0% & (nuke_count >= 2 or promotion < 15% or limit_up <= 15)
    if max_space_height <= 2
        && prev_zt_premium_pct < 0.0
        && (nuke_count >= 2 || promotion_rate_pct < 15.0 || limit_up_count <= 15)
    {
        return MarketCyclePhase::IcePoint;
    }

    // ② Trial (`试错破局期`)
    MarketCyclePhase::Trial
}

fn link_telegraphs_internal(
    items: &mut [TelegraphItem],
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    registry: &ThemeRegistry,
) {
    if items.is_empty() {
        return;
    }

    // Collect ONLY thematic non-noise tags (>= 2 chars) and index by first 2 Unicode chars for O(text_len) lookup!
    let mut candidates: Vec<(&str, usize, u32, Option<usize>)> = Vec::new();
    let mut prefix_index: HashMap<[char; 2], SmallVec<[usize; 4]>> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();

    for (id_usize, st) in registry.by_tag.iter().enumerate() {
        if !st.is_thematic {
            continue;
        }
        let tid = id_usize as TagId;
        if dict.is_tag_noise(tid) {
            continue;
        }
        let Some(tag) = dict.tag_str(tid) else {
            continue;
        };
        let mut ch_it = tag.chars();
        let (Some(c0), Some(c1)) = (ch_it.next(), ch_it.next()) else {
            continue;
        };
        if seen.insert(tag) {
            let char_len = 2 + ch_it.count();
            let activity = st.sealed_count * 10 + st.active_count;
            let best_idx = st.best_sealed_idx.or(st.best_any_idx);
            let cand_idx = candidates.len();
            candidates.push((tag, char_len, activity, best_idx));
            prefix_index.entry([c0, c1]).or_default().push(cand_idx);
        }
    }

    for (tag, st) in &registry.by_extra_str {
        if !st.is_thematic || dict.stopword_filter().is_noise(tag) {
            continue;
        }
        let mut ch_it = tag.chars();
        let (Some(c0), Some(c1)) = (ch_it.next(), ch_it.next()) else {
            continue;
        };
        if seen.insert(tag.as_str()) {
            let char_len = 2 + ch_it.count();
            let activity = st.sealed_count * 10 + st.active_count;
            let best_idx = st.best_sealed_idx.or(st.best_any_idx);
            let cand_idx = candidates.len();
            candidates.push((tag.as_str(), char_len, activity, best_idx));
            prefix_index.entry([c0, c1]).or_default().push(cand_idx);
        }
    }

    if prefix_index.is_empty() {
        return;
    }

    let mut matched_cand_set: HashSet<usize> = HashSet::new();
    for item in items.iter_mut() {
        matched_cand_set.clear();
        for text in [item.title.as_str(), item.content.as_str()] {
            let mut prev_opt: Option<(usize, char)> = None;
            for (byte_pos, ch) in text.char_indices() {
                if let Some((prev_byte_pos, prev_ch)) = prev_opt {
                    if let Some(bucket) = prefix_index.get(&[prev_ch, ch]) {
                        let tail = &text[prev_byte_pos..];
                        for &cand_idx in bucket {
                            let (tag, _, _, _) = candidates[cand_idx];
                            if tail.starts_with(tag) {
                                matched_cand_set.insert(cand_idx);
                            }
                        }
                    }
                }
                prev_opt = Some((byte_pos, ch));
            }
        }

        let mut hits: Vec<(&str, u32, usize, Option<usize>)> = matched_cand_set
            .iter()
            .map(|&ci| {
                let (tag, char_len, activity, best_idx) = candidates[ci];
                (tag, activity, char_len, best_idx)
            })
            .collect();
        hits.sort_unstable_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(b.0))
        });

        let mut matched_themes: Vec<String> = item.matched_themes.clone();
        let mut matched_dragons: Vec<(String, String, f32)> = item.matched_dragons.clone();

        for (tag, _, _, best_idx) in hits.into_iter().take(8) {
            if !matched_themes.iter().any(|t| t == tag) {
                matched_themes.push(tag.to_string());
            }
            if let Some(s_idx) = best_idx {
                let d = &stocks[s_idx];
                if !matched_dragons.iter().any(|(c, _, _)| c == d.code) && matched_dragons.len() < 5
                {
                    matched_dragons.push((d.code.to_string(), d.name.to_string(), d.change_pct));
                }
            }
        }

        item.matched_themes = matched_themes;
        item.matched_dragons = matched_dragons;
    }
}

fn compare_sealed_dragon_priority(a: &EvalStock<'_>, b: &EvalStock<'_>) -> std::cmp::Ordering {
    let a_clean = a.open_count <= 2;
    let b_clean = b.open_count <= 2;
    b_clean
        .cmp(&a_clean)
        .then_with(|| a.first_seal_time.cmp(&b.first_seal_time))
        .then_with(|| b.continuous_boards.cmp(&a.continuous_boards))
        .then_with(|| b.seal.seal_amount_yuan.total_cmp(&a.seal.seal_amount_yuan))
        .then_with(|| a.code.cmp(b.code))
}

fn compare_elastic_candidate(a: &EvalStock<'_>, b: &EvalStock<'_>) -> std::cmp::Ordering {
    // Playbook §二.4: rank 20cm/30cm elastic leaders by intraday gain + 1-min velocity momentum
    let a_score = a.change_pct + a.v60 * 1.5;
    let b_score = b.change_pct + b.v60 * 1.5;
    b_score
        .total_cmp(&a_score)
        .then_with(|| b.change_pct.total_cmp(&a.change_pct))
        .then_with(|| b.v60.total_cmp(&a.v60))
        .then_with(|| a.code.cmp(b.code))
}

fn materialize_static_tags(
    dict: &StockDictionary,
    profile: Option<&StockStaticProfile>,
) -> (String, Vec<String>, String, String) {
    let Some(p) = profile else {
        return (String::new(), Vec::new(), String::new(), String::new());
    };
    let industry_l3 = p
        .industry_l3_id
        .and_then(|id| dict.tag_str(id))
        .unwrap_or("")
        .to_string();
    let concepts = p
        .concept_ids
        .iter()
        .filter_map(|&id| dict.tag_str(id).map(str::to_string))
        .collect();
    let province = p
        .province_id
        .and_then(|id| dict.tag_str(id))
        .unwrap_or("")
        .to_string();
    let city = p
        .city_id
        .and_then(|id| dict.tag_str(id))
        .unwrap_or("")
        .to_string();
    (industry_l3, concepts, province, city)
}

#[inline]
fn record_concept_agg(
    aggs: &mut [ConceptAgg],
    gen: u64,
    cid: TagId,
    change_pct: f64,
    is_sealed: bool,
) {
    if let Some(slot) = aggs.get_mut(usize::from(cid)) {
        if slot.gen != gen {
            slot.gen = gen;
            slot.sum_change_pct = change_pct;
            slot.count = 1;
            slot.limit_up_count = u16::from(is_sealed);
        } else {
            slot.sum_change_pct += change_pct;
            slot.count += 1;
            if is_sealed {
                slot.limit_up_count = slot.limit_up_count.saturating_add(1);
            }
        }
    }
}

fn compute_concept_aggs_from_stocks(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    aggs: &mut Vec<ConceptAgg>,
    gen: u64,
) {
    let intern_len = dict.interner().len();
    if aggs.len() < intern_len {
        aggs.resize(intern_len, ConceptAgg::default());
    }
    for st in stocks {
        if st.is_st {
            continue;
        }
        let Some(p) = st.profile else {
            continue;
        };
        let chg = f64::from(st.change_pct);
        let is_sealed = st.seal.is_sealed;
        for &cid in &p.concept_ids {
            record_concept_agg(aggs, gen, cid, chg, is_sealed);
        }
    }
}

fn compute_concept_aggs_from_buffers(
    dict: &StockDictionary,
    buffers: &HashMap<String, TickRingBuffer>,
    aggs: &mut Vec<ConceptAgg>,
    gen: u64,
) {
    let intern_len = dict.interner().len();
    if aggs.len() < intern_len {
        aggs.resize(intern_len, ConceptAgg::default());
    }
    for (raw_key, buf) in buffers {
        let Some(latest) = buf.latest_slot() else {
            continue;
        };
        if latest.last_cents == 0 {
            continue;
        }
        let norm_code = normalize_stock_code(if buf.code().is_empty() {
            raw_key.as_str()
        } else {
            buf.code()
        });
        let Some(p) = dict.get(norm_code) else {
            continue;
        };
        if p.is_st || buf.is_st() {
            continue;
        }
        let chg = f64::from(buf.change_pct());
        let is_sealed = buf.seal_metrics().is_sealed;
        for &cid in &p.concept_ids {
            record_concept_agg(aggs, gen, cid, chg, is_sealed);
        }
    }
}

#[inline]
fn has_at_least_2_chars(s: &str) -> bool {
    s.chars().nth(1).is_some()
}

fn matches_any_reason(concept_name: &str, reasons: &[String]) -> bool {
    let concept_ge2 = has_at_least_2_chars(concept_name);
    for raw_r in reasons {
        let part = raw_r.trim();
        if part.is_empty() {
            continue;
        }
        if concept_name == part {
            return true;
        }
        if concept_ge2
            && has_at_least_2_chars(part)
            && (concept_name.contains(part) || part.contains(concept_name))
        {
            return true;
        }
    }
    false
}

/// Ranks a stock's concepts by `is_reason` desc -> sample sufficiency (`count >= 3`) desc ->
/// `change_pct` desc -> `limit_up_count` desc -> `name` asc, dropping stopwords and §3.4 noise concepts.
fn rank_concepts_for_stock(
    dict: &StockDictionary,
    profile: Option<&StockStaticProfile>,
    reasons: &[String],
    concept_aggs: &[ConceptAgg],
    concept_gen: u64,
    extra_stopwords: &[String],
    cap: usize,
) -> Vec<ConceptTag> {
    let Some(p) = profile else {
        return Vec::new();
    };
    if p.concept_ids.is_empty() || cap == 0 {
        return Vec::new();
    }

    struct RankedConcept {
        has_enough_samples: bool,
        tag: ConceptTag,
    }

    let mut ranked: Vec<RankedConcept> = Vec::with_capacity(p.concept_ids.len());
    for &cid in &p.concept_ids {
        let Some(raw_name) = dict.tag_str(cid) else {
            continue;
        };
        let name = raw_name.trim();
        if name.is_empty()
            || dict.is_tag_noise(cid)
            || is_builtin_noise_concept(name)
            || extra_stopwords.iter().any(|s| s.trim() == name)
        {
            continue;
        }

        let agg = concept_aggs
            .get(usize::from(cid))
            .filter(|a| a.gen == concept_gen);
        let count = agg.map_or(0, |a| a.count);
        let has_enough_samples = count >= MIN_CONCEPT_SAMPLE_STOCKS;
        let change_pct = if has_enough_samples {
            (agg.unwrap().sum_change_pct / f64::from(count)) as f32
        } else {
            0.0
        };
        let limit_up_count = agg.map_or(0, |a| a.limit_up_count);
        let is_reason = matches_any_reason(name, reasons);

        ranked.push(RankedConcept {
            has_enough_samples,
            tag: ConceptTag {
                name: name.to_string(),
                change_pct,
                limit_up_count,
                is_reason,
            },
        });
    }

    ranked.sort_unstable_by(|a, b| {
        b.tag
            .is_reason
            .cmp(&a.tag.is_reason)
            .then_with(|| b.has_enough_samples.cmp(&a.has_enough_samples))
            .then_with(|| b.tag.change_pct.total_cmp(&a.tag.change_pct))
            .then_with(|| b.tag.limit_up_count.cmp(&a.tag.limit_up_count))
            .then_with(|| a.tag.name.cmp(&b.tag.name))
    });
    ranked.truncate(cap);
    ranked.into_iter().map(|r| r.tag).collect()
}

fn dedupe_industry_from_reasons(reasons: &mut Vec<String>, industry_l3: &str) {
    let trimmed = industry_l3.trim();
    if trimmed.is_empty() {
        return;
    }
    reasons.retain(|r| r.trim() != trimmed);
}

fn resolve_reasons_for_stock(
    dict: &StockDictionary,
    profile: Option<&StockStaticProfile>,
    meta: Option<&IntradayPoolMeta>,
    fallback_hist: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(m) = meta {
        for raw_r in &m.reasons {
            for part in split_plus_reasons(raw_r) {
                if !out.iter().any(|existing| existing == part) {
                    out.push(part.to_string());
                }
            }
        }
    }
    if let Some(p) = profile {
        for &rid in &p.intraday_reason_ids {
            if let Some(s) = dict.tag_str(rid) {
                if !out.iter().any(|existing| existing == s) {
                    out.push(s.to_string());
                }
            }
        }
        if out.is_empty() && fallback_hist {
            for &hid in &p.hist_reason_ids {
                if let Some(s) = dict.tag_str(hid) {
                    if !out.iter().any(|existing| existing == s) {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

fn short_industry_4chars(profile: Option<&StockStaticProfile>, industry_l3: &str) -> String {
    let src = if !industry_l3.is_empty() {
        industry_l3
    } else if let Some(p) = profile {
        if !p.industry_l2.is_empty() {
            p.industry_l2.as_str()
        } else {
            p.industry_l1.as_str()
        }
    } else {
        ""
    };
    src.chars().take(4).collect()
}

fn normalize_hhmmss(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.len() == 8 && trimmed.as_bytes()[2] == b':' && trimmed.as_bytes()[5] == b':' {
        return trimmed.to_string();
    }
    if trimmed.len() == 5 && trimmed.as_bytes()[2] == b':' {
        return format!("{trimmed}:00");
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        if trimmed.len() == 6 {
            return format!("{}:{}:{}", &trimmed[0..2], &trimmed[2..4], &trimmed[4..6]);
        } else if trimmed.len() == 5 {
            return format!("0{}:{}:{}", &trimmed[0..1], &trimmed[1..3], &trimmed[3..5]);
        }
    }
    let parts: SmallVec<[&str; 3]> = trimmed.split(':').collect();
    if parts.len() == 3 {
        return format!(
            "{:0>2}:{:0>2}:{:0>2}",
            parts[0].trim(),
            parts[1].trim(),
            parts[2].trim()
        );
    } else if parts.len() == 2 {
        return format!("{:0>2}:{:0>2}:00", parts[0].trim(), parts[1].trim());
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::shanghai_ts_ms;
    use crate::gene_memory::{DailyStockHistoryRecord, YesterdayCohort, YesterdayStockEntry};
    use piranha_proto::{FiveLevelBook, StaticStockDictEntry, StockTickSnapshot};

    #[allow(clippy::too_many_arguments)]
    fn push_stock_state(
        dict: &mut StockDictionary,
        buffers: &mut HashMap<String, TickRingBuffer>,
        entry: StaticStockDictEntry,
        prev_close_cents: u32,
        open_cents: u32,
        price_60s_ago_cents: u32,
        last_cents: u32,
        high_cents: u32,
        vwap_cents: u32,
        turnover_yuan: f64,
        bid1_seal_lots: u64,
        ts_ms: i64,
    ) {
        let code = entry.code.clone();
        let name = entry.name.clone();
        let board = entry.board;
        let is_st = entry.is_st;
        dict.upsert_static_entry(entry);
        dict.set_prev_close_cents(&code, prev_close_cents);
        let profile = dict.get(&code).unwrap();
        let mut buf = TickRingBuffer::from_profile(profile);

        // Push 60s-earlier baseline tick
        buf.push_tick(&StockTickSnapshot {
            code: code.clone(),
            name: name.clone(),
            board,
            is_st,
            ts_ms: ts_ms - 60_000,
            prev_close_cents,
            open_cents,
            high_cents: price_60s_ago_cents.max(open_cents),
            low_cents: price_60s_ago_cents.min(open_cents),
            last_cents: price_60s_ago_cents,
            volume_lots: 20_000,
            turnover_yuan: turnover_yuan * 0.6,
            vwap_cents,
            book: FiveLevelBook::default(),
        });

        let book = if bid1_seal_lots > 0 {
            FiveLevelBook {
                bid_prices_cents: [last_cents, last_cents.saturating_sub(1), 0, 0, 0],
                bid_vols_lots: [bid1_seal_lots, 2_000, 0, 0, 0],
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            }
        } else {
            FiveLevelBook {
                bid_prices_cents: [last_cents.saturating_sub(1), 0, 0, 0, 0],
                bid_vols_lots: [1_500, 0, 0, 0, 0],
                ask_prices_cents: [last_cents.saturating_add(1), 0, 0, 0, 0],
                ask_vols_lots: [1_800, 0, 0, 0, 0],
            }
        };

        buf.push_tick(&StockTickSnapshot {
            code: code.clone(),
            name,
            board,
            is_st,
            ts_ms,
            prev_close_cents,
            open_cents,
            high_cents: high_cents.max(last_cents),
            low_cents: open_cents.min(last_cents),
            last_cents,
            volume_lots: 40_000,
            turnover_yuan,
            vwap_cents,
            book,
        });

        buffers.insert(code, buf);
    }

    #[test]
    fn reproduces_reference_images_1_2_3_six_dims_lifecycle_arbitrage_and_mini_hud() {
        let strategy = StrategyConfig::default();
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let mut pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();

        let now_ts = shanghai_ts_ms(2026, 12, 1, 9, 40, 0, 0).unwrap();

        // 1. 兵装重组 / 国防军工 Main10 sealed trio: 长城军工 (earliest 09:31:00), 建设工业 (09:33:00, 容量中军 98.4亿), 中光学 (09:35:00)
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "601606".to_string(),
                name: "长城军工".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "地面兵装Ⅱ".to_string(),
                industry_l3: "国防军工".to_string(),
                concepts: vec!["兵装重组".to_string(), "央企改革".to_string()],
                province: "安徽".to_string(),
                city: "合肥".to_string(),
                float_mkt_cap_yi: 72.0,
            },
            1000,
            1020,
            1040,
            1100, // +10% limit up
            1100,
            1065,
            120_000_000.0,
            220_000, // 2.42亿 seal (3.36% seal_float_ratio)
            now_ts,
        );
        pool_meta.insert(
            "601606".to_string(),
            IntradayPoolMeta {
                code: "601606".to_string(),
                continuous_boards: 2,
                first_seal_time: "09:31:00".to_string(),
                last_seal_time: "09:31:00".to_string(),
                open_count: 0,
                reasons: vec!["兵装重组+地面兵装+央企".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002265".to_string(),
                name: "建设工业".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "地面兵装Ⅱ".to_string(),
                industry_l3: "国防军工".to_string(),
                concepts: vec!["兵装重组".to_string(), "机器人概念".to_string()],
                province: "云南".to_string(),
                city: "昆明".to_string(),
                float_mkt_cap_yi: 98.4,
            },
            2000,
            2040,
            2100,
            2200, // +10% limit up
            2200,
            2120,
            180_000_000.0,
            100_000, // 2.20亿 seal
            now_ts,
        );
        pool_meta.insert(
            "002265".to_string(),
            IntradayPoolMeta {
                code: "002265".to_string(),
                continuous_boards: 1,
                first_seal_time: "09:33:00".to_string(),
                last_seal_time: "09:33:00".to_string(),
                open_count: 0,
                reasons: vec!["兵装重组+轻武器+机器人".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002189".to_string(),
                name: "中光学".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "光学光电子".to_string(),
                industry_l3: "国防军工".to_string(),
                concepts: vec!["兵装重组".to_string(), "智能眼镜".to_string()],
                province: "河南".to_string(),
                city: "南阳".to_string(),
                float_mkt_cap_yi: 50.1,
            },
            1736,
            1780,
            1830,
            1910, // +10% limit up
            1910,
            1860,
            95_000_000.0,
            98_000, // ~1.87亿 seal
            now_ts,
        );
        pool_meta.insert(
            "002189".to_string(),
            IntradayPoolMeta {
                code: "002189".to_string(),
                continuous_boards: 1,
                first_seal_time: "09:35:00".to_string(),
                last_seal_time: "09:35:00".to_string(),
                open_count: 0,
                reasons: vec!["兵装重组+汽车光电+智能眼镜+央企".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        // 2. 间接投资长鑫科技 sealed duo: 合肥城建 (earliest 09:32:10) & 朗迪集团 (09:36:20)
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002208".to_string(),
                name: "合肥城建".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "房地产".to_string(),
                industry_l2: "房地产开发".to_string(),
                industry_l3: "住宅开发".to_string(),
                concepts: vec!["存储芯片".to_string()],
                province: "安徽".to_string(),
                city: "合肥".to_string(),
                float_mkt_cap_yi: 62.0,
            },
            1000,
            1030,
            1050,
            1100,
            1100,
            1070,
            90_000_000.0,
            140_000,
            now_ts,
        );
        pool_meta.insert(
            "002208".to_string(),
            IntradayPoolMeta {
                code: "002208".to_string(),
                continuous_boards: 1,
                first_seal_time: "09:32:10".to_string(),
                last_seal_time: "09:32:10".to_string(),
                open_count: 0,
                reasons: vec!["间接投资长鑫科技+合肥国资".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "603726".to_string(),
                name: "朗迪集团".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "家用电器".to_string(),
                industry_l2: "家电零部件Ⅱ".to_string(),
                industry_l3: "家电零部件Ⅲ".to_string(),
                concepts: vec!["存储芯片".to_string()],
                province: "浙江".to_string(),
                city: "宁波".to_string(),
                float_mkt_cap_yi: 38.0,
            },
            1500,
            1520,
            1580,
            1650,
            1650,
            1600,
            70_000_000.0,
            80_000,
            now_ts,
        );
        pool_meta.insert(
            "603726".to_string(),
            IntradayPoolMeta {
                code: "603726".to_string(),
                continuous_boards: 1,
                first_seal_time: "09:36:20".to_string(),
                last_seal_time: "09:36:20".to_string(),
                open_count: 0,
                reasons: vec!["间接投资长鑫科技+半导体投资".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        // 3. 20cm elastic dragon surging +14.5%: 300414 中光防雷 (unsealed, shares 兵装重组 & 国防军工 & 2-gram 中光!)
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "300414".to_string(),
                name: "中光防雷".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "军工电子Ⅱ".to_string(),
                industry_l3: "国防军工".to_string(),
                concepts: vec!["兵装重组".to_string(), "电磁防护".to_string()],
                province: "四川".to_string(),
                city: "成都".to_string(),
                float_mkt_cap_yi: 35.8,
            },
            1000,
            1030,
            1075,
            1145, // +14.5% surge, 1m velocity ~ +6.51%
            1150,
            1100,
            110_000_000.0,
            0, // unsealed actionable 20cm target!
            now_ts,
        );

        // 4. Broken-board stock with "股份" suffix (tests broken_pool AND 2-gram `股份` is_noise = true)
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002246".to_string(),
                name: "北化股份".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".to_string(),
                industry_l2: "航海装备Ⅱ".to_string(),
                industry_l3: "民爆用品".to_string(),
                concepts: vec!["央企改革".to_string()],
                province: "甘肃".to_string(),
                city: "兰州".to_string(),
                float_mkt_cap_yi: 55.0,
            },
            1000,
            1040,
            1090,
            1060, // broke from 1100 limit-up down to +6.0%
            1100, // touched limit-up 1100!
            1075,
            140_000_000.0,
            0,
            now_ts,
        );
        pool_meta.insert(
            "002246".to_string(),
            IntradayPoolMeta {
                code: "002246".to_string(),
                continuous_boards: 0,
                first_seal_time: String::new(),
                last_seal_time: String::new(),
                open_count: 2,
                reasons: Vec::new(),
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        // 5. Yesterday's limit-up 电力 stocks: 粤电力A (000539) & 华电辽能 (600396) dropping -5.5% below VWAP!
        for (code, name, prov, city) in [
            ("000539", "粤电力A", "广东", "广州"),
            ("600396", "华电辽能", "辽宁", "沈阳"),
        ] {
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code: code.to_string(),
                    name: name.to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "公用事业".to_string(),
                    industry_l2: "电力".to_string(),
                    industry_l3: "电力".to_string(),
                    concepts: vec!["绿色电力".to_string()],
                    province: prov.to_string(),
                    city: city.to_string(),
                    float_mkt_cap_yi: 120.0,
                },
                1000,
                985,
                965,
                945, // -5.5% below VWAP (970)
                990,
                970,
                160_000_000.0,
                0,
                now_ts,
            );
        }

        let gene_memory = GeneMemoryEngine::from_records([
            DailyStockHistoryRecord {
                trading_date: "2026-11-30".to_string(),
                code: "601606".to_string(),
                prev_close_cents: 909,
                open_cents: 930,
                high_cents: 1000,
                close_cents: 1000,
                index_change_pct: 0.3,
                touched_limit_up: true,
                closed_limit_up: true,
                continuous_boards: 1,
                first_seal_ts_ms: Some(now_ts - 86_400_000),
                was_sector_first_dragon: true,
            },
            DailyStockHistoryRecord {
                trading_date: "2026-11-30".to_string(),
                code: "000539".to_string(),
                prev_close_cents: 909,
                open_cents: 920,
                high_cents: 1000,
                close_cents: 1000,
                index_change_pct: 0.3,
                touched_limit_up: true,
                closed_limit_up: true,
                continuous_boards: 1,
                first_seal_ts_ms: Some(now_ts - 86_400_000),
                was_sector_first_dragon: false,
            },
            DailyStockHistoryRecord {
                trading_date: "2026-11-30".to_string(),
                code: "600396".to_string(),
                prev_close_cents: 909,
                open_cents: 925,
                high_cents: 1000,
                close_cents: 1000,
                index_change_pct: 0.3,
                touched_limit_up: true,
                closed_limit_up: true,
                continuous_boards: 1,
                first_seal_ts_ms: Some(now_ts - 86_400_000),
                was_sector_first_dragon: false,
            },
        ]);

        let telegraphs = vec![TelegraphItem {
            id: "cls-001".to_string(),
            ts_ms: now_ts,
            time_str: "09:39:50".to_string(),
            title: "兵装重组与国防军工资产整合加速推进".to_string(),
            content: "多家央企公布智能眼镜及光电配套进展".to_string(),
            is_red_alert: true,
            source: "财联社".to_string(),
            matched_themes: Vec::new(),
            matched_dragons: Vec::new(),
        }];

        let mut aggregator = MarketAggregator::new();
        let t_start = std::time::Instant::now();
        let frame = aggregator.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &telegraphs,
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );
        let elapsed = t_start.elapsed();
        let budget_ms: u128 = if cfg!(debug_assertions) { 500 } else { 150 };
        assert!(
            elapsed.as_millis() < budget_ms,
            "build_frame must stay within {budget_ms}ms budget (took {:?})",
            elapsed
        );

        // A. Verify `+` dark themes in limit_up_col:
        //    `兵装重组: 3 = 长城军工` and `间接投资长鑫科技: 2 = 合肥城建`
        let bz_dark = frame
            .limit_up_col
            .dark_themes_plus
            .iter()
            .find(|c| c.dimension_key == "兵装重组")
            .expect("兵装重组 dark theme cluster");
        assert_eq!(bz_dark.hit_count, 3);
        assert_eq!(bz_dark.dragon_name, "长城军工");
        assert_eq!(bz_dark.lifecycle, SectorLifecycleState::Dominance);

        let cx_dark = frame
            .limit_up_col
            .dark_themes_plus
            .iter()
            .find(|c| c.dimension_key == "间接投资长鑫科技")
            .expect("间接投资长鑫科技 dark theme cluster");
        assert_eq!(cx_dark.hit_count, 2);
        assert_eq!(cx_dark.dragon_name, "合肥城建");

        // B. Verify regions count BOTH province and city (安徽: 2 from 长城军工 + 合肥城建, 合肥: 2)
        let anhui = frame
            .limit_up_col
            .regions
            .iter()
            .find(|c| c.dimension_key == "安徽")
            .expect("安徽 province cluster");
        let hefei = frame
            .limit_up_col
            .regions
            .iter()
            .find(|c| c.dimension_key == "合肥")
            .expect("合肥 city cluster");
        assert_eq!(anhui.hit_count, 2);
        assert_eq!(hefei.hit_count, 2);

        // C. Verify 2-grams in velocity_col: `中光` (hit=2: 中光学 + 中光防雷, is_noise=false),
        //    `建设` (is_noise=false), vs `股份` (from 北化股份, is_noise=true)!
        let zg_2g = frame
            .velocity_col
            .ngrams_2
            .iter()
            .find(|c| c.dimension_key == "中光")
            .expect("2-gram 中光");
        assert_eq!(zg_2g.hit_count, 2);
        assert!(!zg_2g.is_noise);

        let js_2g = frame
            .velocity_col
            .ngrams_2
            .iter()
            .find(|c| c.dimension_key == "建设")
            .expect("2-gram 建设");
        assert!(!js_2g.is_noise);

        let gf_2g = frame
            .velocity_col
            .ngrams_2
            .iter()
            .find(|c| c.dimension_key == "股份")
            .expect("2-gram 股份");
        assert!(gf_2g.is_noise);

        // D. Verify SectorLifecycleState: `电力` == Retreat, `国防军工` == Dominance
        let power_cluster = frame
            .velocity_col
            .industries_l3
            .iter()
            .find(|c| c.dimension_key == "电力")
            .expect("电力 industry cluster");
        assert_eq!(power_cluster.lifecycle, SectorLifecycleState::Retreat);

        let defense_cluster = frame
            .limit_up_col
            .industries_l3
            .iter()
            .find(|c| c.dimension_key == "国防军工")
            .expect("国防军工 industry cluster");
        assert_eq!(defense_cluster.lifecycle, SectorLifecycleState::Dominance);

        // E. Verify 10cm -> 20cm ElasticArbitragePair pairs 3 Main10 stocks with 300414 中光防雷
        let bz_pair = frame
            .elastic_pairs
            .iter()
            .find(|p| p.theme_name == "兵装重组")
            .expect("兵装重组 10cm->20cm arbitrage pair");
        assert_eq!(bz_pair.main_board_sealed_count, 3);
        assert_eq!(bz_pair.main_dragon_name, "长城军工");
        assert_eq!(bz_pair.elastic_dragon_code, "300414");
        assert_eq!(bz_pair.elastic_dragon_name, "中光防雷");
        assert_eq!(bz_pair.elastic_board, BoardType::ChiNext20);

        // F. Verify limit_up_cards order (last_seal_time DESC: 朗迪集团 09:36:20 first, 长城军工 09:31:00 last) & DragonRole
        assert_eq!(frame.limit_up_cards.len(), 5);
        assert_eq!(frame.limit_up_cards[0].name, "朗迪集团");
        assert_eq!(frame.limit_up_cards[4].name, "长城军工");

        let role_of = |code: &str| {
            frame
                .limit_up_cards
                .iter()
                .find(|c| c.code == code)
                .unwrap()
                .dragon_role
        };
        assert_eq!(role_of("601606"), DragonRole::SpaceDragon); // 2板 highest space
        assert_eq!(role_of("002265"), DragonRole::CapacityCore); // 98.4亿 >= 80亿
        assert_eq!(role_of("002208"), DragonRole::IntradayDragon); // earliest in 间接投资长鑫科技
        assert_eq!(role_of("002189"), DragonRole::Follower);

        // G. Verify BoardLadder (2板 -> 1板) & MiniHudSnapshot 3 pools!
        assert_eq!(frame.board_ladder.len(), 2);
        assert_eq!(frame.board_ladder[0].board_height, 2);
        assert!((frame.board_ladder[0].promotion_rate_pct - (100.0 / 3.0)).abs() < 0.05);
        assert_eq!(frame.board_ladder[1].board_height, 1);
        assert_eq!(frame.board_ladder[1].stocks.len(), 4);

        assert_eq!(frame.mini_hud.sealed_pool.len(), 5);
        assert_eq!(frame.mini_hud.broken_pool.len(), 1);
        assert_eq!(frame.mini_hud.broken_pool[0].code, "002246");
        assert_eq!(frame.mini_hud.retreat_pool.len(), 2);
        assert_eq!(frame.mini_hud.retreat_pool[0].code, "000539"); // sorted by code ASC!
        assert_eq!(frame.mini_hud.retreat_pool[1].code, "600396");

        // H. Verify Telegraph keyword linker & StockInspectorDetail
        assert!(frame.telegraphs[0]
            .matched_themes
            .contains(&"兵装重组".to_string()));
        assert!(frame.telegraphs[0]
            .matched_dragons
            .iter()
            .any(|(c, n, _)| c == "601606" && n == "长城军工"));

        let detail = MarketAggregator::build_stock_inspector_detail(
            "002189",
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
        )
        .expect("inspector detail for 002189");
        assert_eq!(detail.province_city, "河南·南阳");
        assert!(detail.reasons.contains(&"兵装重组".to_string()));
        assert_eq!(detail.points.len(), 2); // 09:39 and 09:40
    }

    #[test]
    fn cutoff_dragon_defensive_seesaw_and_cycle_phases_work_accurately() {
        let strategy = StrategyConfig::default();
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let mut pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();
        let now_ts = shanghai_ts_ms(2026, 12, 1, 9, 45, 0, 0).unwrap();

        // Yesterday's 2-board leader A ("600100") in 商业航天 broke/dropped -6% today,
        // while stock B ("002085") in 商业航天 sealed 1板 before 10:00 (09:38:00) with seal_float_ratio >= 2.0% -> CutoffDragon!
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "600100".to_string(),
                name: "同方测试".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "计算机".to_string(),
                industry_l2: "IT服务".to_string(),
                industry_l3: "商业航天".to_string(),
                concepts: vec!["商业航天".to_string()],
                province: "北京".to_string(),
                city: "北京".to_string(),
                float_mkt_cap_yi: 45.0,
            },
            1000,
            980,
            960,
            940, // -6.0% failed today
            1100, // touched limit-up & broke!
            970,
            150_000_000.0,
            0,
            now_ts,
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002085".to_string(),
                name: "万丰测试".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "汽车".to_string(),
                industry_l2: "通用航空".to_string(),
                industry_l3: "商业航天".to_string(),
                concepts: vec!["商业航天".to_string()],
                province: "浙江".to_string(),
                city: "绍兴".to_string(),
                float_mkt_cap_yi: 40.0,
            },
            1000,
            1020,
            1060,
            1100,
            1100,
            1070,
            80_000_000.0,
            120_000, // 1.32亿 / 40亿 = 3.3% seal_float_ratio >= 2.0%
            now_ts,
        );
        pool_meta.insert(
            "002085".to_string(),
            IntradayPoolMeta {
                code: "002085".to_string(),
                continuous_boards: 1,
                first_seal_time: "09:38:00".to_string(),
                last_seal_time: "09:38:00".to_string(),
                open_count: 0,
                reasons: vec!["商业航天".to_string()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        // Add 3 igniting 银行 defensive stocks so `银行` enters `Ignition` while market broken_rate >= 35% & prev_zt < -0.5% -> Retreat + defensive_seesaw_warning!
        for (i, code, name) in [
            (0u64, "601398", "工商测试"),
            (1, "601288", "农业测试"),
            (2, "601988", "中行测试"),
        ] {
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code: code.to_string(),
                    name: name.to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "银行".to_string(),
                    industry_l2: "国有大型银行".to_string(),
                    industry_l3: "银行".to_string(),
                    concepts: vec!["高股息".to_string()],
                    province: "北京".to_string(),
                    city: "北京".to_string(),
                    float_mkt_cap_yi: 60.0,
                },
                1000,
                1010,
                1030,
                if i == 0 { 1100 } else { 1065 },
                if i == 0 { 1100 } else { 1065 },
                1045,
                90_000_000.0,
                if i == 0 { 150_000 } else { 0 },
                now_ts,
            );
        }

        // Add 2 more broken-board stocks so broken_rate = 3 / (2 + 3) = 60% >= 35%
        for (code, name) in [("002600", "领益测试"), ("002601", "龙佰测试")] {
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code: code.to_string(),
                    name: name.to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "电子".to_string(),
                    industry_l2: "消费电子".to_string(),
                    industry_l3: "消费电子".to_string(),
                    concepts: Vec::new(),
                    province: "广东".to_string(),
                    city: "深圳".to_string(),
                    float_mkt_cap_yi: 50.0,
                },
                1000,
                1030,
                1080,
                1010,
                1100, // touched limit-up & broke!
                1050,
                100_000_000.0,
                0,
                now_ts,
            );
        }

        let mut yest = YesterdayCohort::new("2026-11-30");
        yest.upsert_entry(YesterdayStockEntry {
            code: "600100".to_string(),
            close_cents: 1000,
            touched_limit_up: true,
            closed_limit_up: true,
            continuous_boards: 2,
            open_count: 0,
            seal_amount_yuan: 200_000_000.0,
            first_seal_ts_ms: Some(now_ts - 86_400_000),
            prev_was_weak: false,
        });
        let mut gene_memory = GeneMemoryEngine::new();
        gene_memory.set_yesterday_cohort(yest);

        let mut agg = MarketAggregator::new();
        let frame = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );

        let cutoff_card = frame
            .limit_up_cards
            .iter()
            .find(|c| c.code == "002085")
            .expect("002085 card");
        assert_eq!(cutoff_card.dragon_role, DragonRole::CutoffDragon);

        assert!(frame.sentiment.defensive_seesaw_warning);
        assert_eq!(frame.sentiment.cycle_phase, MarketCyclePhase::Retreat);
    }

    #[test]
    fn accumulation_lifecycle_elastic_dragon20_st_filtering_and_1000_stock_sub_ms_perf() {
        let mut strategy = StrategyConfig::default();
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();

        // 1. Test 09:22:00 Call Auction `Accumulation` (`资金抢筹`) with 3 stocks exhibiting `竞价抢筹`
        let auction_ts = shanghai_ts_ms(2026, 12, 1, 9, 22, 0, 0).unwrap();
        for (code, name) in [
            ("002400", "省广测试"),
            ("002401", "中远测试"),
            ("002402", "和而测试"),
        ] {
            dict.upsert_static_entry(StaticStockDictEntry {
                code: code.to_string(),
                name: name.to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "传媒".to_string(),
                industry_l2: "广告营销".to_string(),
                industry_l3: "智能体应用".to_string(),
                concepts: vec!["多模态模型".to_string()],
                province: "广东".to_string(),
                city: "广州".to_string(),
                float_mkt_cap_yi: 45.0,
            });
            dict.set_prev_close_cents(code, 1000);
            let mut buf = TickRingBuffer::from_profile(dict.get(code).unwrap());
            buf.push_tick(&StockTickSnapshot {
                code: code.to_string(),
                name: name.to_string(),
                board: BoardType::Main10,
                is_st: false,
                ts_ms: auction_ts,
                prev_close_cents: 1000,
                open_cents: 1050,
                high_cents: 1050,
                low_cents: 1050,
                last_cents: 1050,
                volume_lots: 5_000,
                turnover_yuan: 0.0,
                vwap_cents: 1050,
                book: FiveLevelBook {
                    bid_prices_cents: [1050, 0, 0, 0, 0],
                    bid_vols_lots: [5_000, 20_000, 0, 0, 0], // ~21M unmatched bid, ask=0 -> 竞价抢筹
                    ask_prices_cents: [1050, 0, 0, 0, 0],
                    ask_vols_lots: [5_000, 0, 0, 0, 0],
                },
            });
            buffers.insert(code.to_string(), buf);
        }

        let gene_memory = GeneMemoryEngine::new();
        let (accum_state, _) = MarketAggregator::evaluate_sector_lifecycle(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            "智能体应用",
            auction_ts,
        );
        assert_eq!(accum_state, SectorLifecycleState::Accumulation);

        // 2. Test sealed 20cm `DragonRole::ElasticDragon20` + ST filtering toggle + 1,000-stock performance
        let cont_ts = shanghai_ts_ms(2026, 12, 1, 10, 15, 0, 0).unwrap();
        buffers.clear();

        // Two Main10 sealed + one ChiNext20 sealed in `低空经济`, plus one ST stock (`ST康美`)
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "000099".to_string(),
                name: "中信海直".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "交通运输".to_string(),
                industry_l2: "航空运输".to_string(),
                industry_l3: "低空经济".to_string(),
                concepts: vec!["低空经济".to_string()],
                province: "广东".to_string(),
                city: "深圳".to_string(),
                float_mkt_cap_yi: 65.0,
            },
            1000,
            1020,
            1050,
            1100,
            1100,
            1060,
            90_000_000.0,
            150_000,
            cont_ts,
        );
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002097".to_string(),
                name: "山河智能".to_string(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "机械设备".to_string(),
                industry_l2: "工程机械".to_string(),
                industry_l3: "低空经济".to_string(),
                concepts: vec!["低空经济".to_string()],
                province: "湖南".to_string(),
                city: "长沙".to_string(),
                float_mkt_cap_yi: 52.0,
            },
            1000,
            1015,
            1060,
            1100,
            1100,
            1065,
            80_000_000.0,
            120_000,
            cont_ts,
        );
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "300847".to_string(),
                name: "中船汉光".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "计算机".to_string(),
                industry_l2: "计算机设备".to_string(),
                industry_l3: "低空经济".to_string(),
                concepts: vec!["低空经济".to_string()],
                province: "河北".to_string(),
                city: "邯郸".to_string(),
                float_mkt_cap_yi: 48.0,
            },
            1000,
            1040,
            1120,
            1200, // +20% ChiNext20 sealed!
            1200,
            1140,
            110_000_000.0,
            130_000,
            cont_ts,
        );
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "600518".to_string(),
                name: "ST康美".to_string(),
                board: BoardType::Main10,
                is_st: true,
                industry_l1: "医药生物".to_string(),
                industry_l2: "中药Ⅱ".to_string(),
                industry_l3: "中药Ⅲ".to_string(),
                concepts: vec!["中药".to_string()],
                province: "广东".to_string(),
                city: "揭阳".to_string(),
                float_mkt_cap_yi: 180.0,
            },
            200,
            205,
            210,
            220, // +10% ST limit up
            220,
            215,
            50_000_000.0,
            200_000,
            cont_ts,
        );

        // Populate 1,000 regular background stocks to benchmark linear O(N) aggregation
        for n in 0..1000u32 {
            let code = format!("60{:04}", 5000 + n);
            let name = format!("沪市样本{}", n % 10);
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code,
                    name,
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "机械设备".to_string(),
                    industry_l2: "通用设备".to_string(),
                    industry_l3: "工业母机".to_string(),
                    concepts: vec!["新型工业化".to_string()],
                    province: "江苏".to_string(),
                    city: "苏州".to_string(),
                    float_mkt_cap_yi: 30.0,
                },
                1000,
                1000,
                1002,
                1005 + (n % 15),
                1020,
                1008,
                25_000_000.0,
                0,
                cont_ts,
            );
        }

        let mut agg = MarketAggregator::new();
        let f_filtered = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            cont_ts,
        );
        assert_eq!(f_filtered.velocity_stocks.len(), VELOCITY_TOP_LIMIT);
        assert!(!f_filtered.limit_up_cards.iter().any(|c| c.code == "600518"));
        let elastic_card = f_filtered
            .limit_up_cards
            .iter()
            .find(|c| c.code == "300847")
            .expect("300847 sealed 20cm card");
        assert_eq!(elastic_card.dragon_role, DragonRole::ElasticDragon20);

        // Disable ST filter -> ST康美 appears with is_st == true
        strategy.filter_st_default = false;
        let f_unfiltered = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            cont_ts,
        );
        let st_card = f_unfiltered
            .limit_up_cards
            .iter()
            .find(|c| c.code == "600518")
            .expect("ST康美 included when filter_st_default == false");
        assert!(st_card.is_st);
    }

    #[test]
    fn review_regressions_thematic_isolation_playbook_rules_and_5300_scale() {
        let mut strategy = StrategyConfig::default();
        strategy.velocity_window_secs = 10; // Verify Ignition uses v60 even when UI window is 10s!
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();
        let now_ts = shanghai_ts_ms(2026, 12, 1, 14, 40, 0, 0).unwrap();

        // 1. Add 3 Main10 limit-ups + 1 ChiNext20 stock in `广东` across DIFFERENT industries/concepts
        //    -> `广东` must NEVER appear in `elastic_pairs`, and 2-grams (`广测`) must NEVER match `telegraphs`!
        for (code, name, ind) in [
            ("000101", "广测一号", "纺织制造"),
            ("000102", "广测二号", "造纸Ⅲ"),
            ("000103", "广测三号", "水产养殖"),
        ] {
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code: code.to_string(),
                    name: name.to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: ind.to_string(),
                    industry_l2: ind.to_string(),
                    industry_l3: ind.to_string(),
                    concepts: vec![ind.to_string()],
                    province: "广东".to_string(),
                    city: "深圳".to_string(),
                    float_mkt_cap_yi: 18.0, // micro-cap < 50亿
                },
                1000,
                1020,
                1050,
                1100,
                1100,
                1060,
                50_000_000.0,
                80_000,
                now_ts,
            );
        }
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "300991".to_string(),
                name: "深创弹性".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "环保".to_string(),
                industry_l2: "水务".to_string(),
                industry_l3: "水务治理".to_string(),
                concepts: vec!["水务治理".to_string()],
                province: "广东".to_string(),
                city: "深圳".to_string(),
                float_mkt_cap_yi: 25.0,
            },
            1000,
            1020,
            1060,
            1150,
            1150,
            1080,
            60_000_000.0,
            0,
            now_ts,
        );

        // 2. Micro-cap 3x first-board sector (`微盘首板`) without >=50亿 core or >=2板 height must NOT get `Dominance`
        for (i, code) in ["000211", "000212", "000213"].iter().enumerate() {
            push_stock_state(
                &mut dict,
                &mut buffers,
                StaticStockDictEntry {
                    code: code.to_string(),
                    name: format!("微盘测试{i}"),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "轻工".to_string(),
                    industry_l2: "包装".to_string(),
                    industry_l3: "微盘首板".to_string(),
                    concepts: vec!["微盘首板".to_string()],
                    province: "江苏".to_string(),
                    city: "苏州".to_string(),
                    float_mkt_cap_yi: 15.0, // < 50亿!
                },
                1000,
                1020,
                1060,
                1100,
                1100,
                1070,
                40_000_000.0,
                90_000,
                now_ts,
            );
        }

        // 3. Populate up to 5,300 total active stocks + 40 telegraphs for full-market scale test!
        for n in 0..5_290u32 {
            let code = format!("{:06}", 600_000 + n);
            if buffers.contains_key(&code) {
                continue;
            }
            let ind = format!("细分行业{}", n % 80);
            let conc = format!("概念主题{}", n % 120);
            dict.upsert_static_entry(StaticStockDictEntry {
                code: code.clone(),
                name: format!("样本股{}", n % 900),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "机械".to_string(),
                industry_l2: "通用".to_string(),
                industry_l3: ind,
                concepts: vec![conc],
                province: "浙江".to_string(),
                city: "杭州".to_string(),
                float_mkt_cap_yi: 35.0,
            });
            dict.set_prev_close_cents(&code, 1000);
            let mut buf = TickRingBuffer::from_profile(dict.get(&code).unwrap());
            buf.push_tick(&StockTickSnapshot {
                code: code.clone(),
                name: format!("样本股{}", n % 900),
                board: BoardType::Main10,
                is_st: false,
                ts_ms: now_ts,
                prev_close_cents: 1000,
                open_cents: 1000,
                high_cents: 1015,
                low_cents: 995,
                last_cents: 1000 + (n % 25),
                volume_lots: 10_000,
                turnover_yuan: 10_000_000.0,
                vwap_cents: 1005,
                book: FiveLevelBook::default(),
            });
            buffers.insert(code, buf);
        }

        let telegraphs: Vec<TelegraphItem> = (0..40)
            .map(|i| TelegraphItem {
                id: format!("t-{i}"),
                ts_ms: now_ts,
                time_str: "14:40:00".to_string(),
                title: format!("广东深圳广测市场快讯第{i}条：概念主题5产业政策落地"),
                content: "多家企业推进产线升级".to_string(),
                is_red_alert: i % 5 == 0,
                source: "财联社".to_string(),
                matched_themes: Vec::new(),
                matched_dragons: Vec::new(),
            })
            .collect();

        let gene_memory = GeneMemoryEngine::new();
        let mut agg = MarketAggregator::new();
        let t0 = std::time::Instant::now();
        let frame = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &telegraphs,
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );
        let dt = t0.elapsed();
        let budget_ms: u128 = if cfg!(debug_assertions) { 500 } else { 150 };
        assert!(
            dt.as_millis() < budget_ms,
            "5,300-stock build_frame must stay within {budget_ms}ms budget (took {:?})",
            dt
        );

        // Verify `广东` / `深圳` NEVER leaked into `elastic_pairs` or `telegraphs[0].matched_themes`!
        assert!(
            !frame
                .elastic_pairs
                .iter()
                .any(|p| p.theme_name == "广东" || p.theme_name == "深圳"),
            "provinces/cities must never pollute elastic_pairs"
        );
        assert!(
            !frame.telegraphs[0]
                .matched_themes
                .iter()
                .any(|t| t == "广东" || t == "深圳" || t == "广测"),
            "regions and 2-gram stock-name substrings must never pollute telegraph matching"
        );
        assert!(
            frame.telegraphs[0]
                .matched_themes
                .contains(&"概念主题5".to_string()),
            "thematic concept must match telegraph cleanly"
        );

        // Verify micro-cap 1st-board cluster did NOT receive Dominance (`强势主升`)
        let micro_cluster = frame
            .limit_up_col
            .industries_l3
            .iter()
            .find(|c| c.dimension_key == "微盘首板")
            .expect("微盘首板 cluster");
        assert_ne!(micro_cluster.lifecycle, SectorLifecycleState::Dominance);
    }

    #[test]
    fn regulatory_watch_and_inspector_headroom_populated_and_sorted_accurately() {
        let strategy = StrategyConfig::default();
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let mut pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();
        let now_ts = shanghai_ts_ms(2026, 12, 1, 10, 15, 0, 0).unwrap();

        let make_hist = |code: &str, closes: &[(u32, u32)]| -> Vec<DailyStockHistoryRecord> {
            closes
                .iter()
                .enumerate()
                .map(|(idx, &(prev, close))| DailyStockHistoryRecord {
                    trading_date: format!("2026-11-{:02}", idx + 2),
                    code: code.to_string(),
                    prev_close_cents: prev,
                    open_cents: prev,
                    high_cents: close.max(prev),
                    close_cents: close,
                    index_change_pct: 0.0,
                    touched_limit_up: close > prev,
                    closed_limit_up: close > prev,
                    continuous_boards: 0,
                    first_seal_ts_ms: None,
                    was_sector_first_dragon: false,
                })
                .collect()
        };

        let mut records = Vec::new();
        // 1. Triggered Main10 stock ("600888"): already +108% over 8 days -> Triggered (top priority)
        records.extend(make_hist(
            "600888",
            &[
                (1000, 1100),
                (1100, 1210),
                (1210, 1331),
                (1331, 1464),
                (1464, 1610),
                (1610, 1771),
                (1771, 1948),
                (1948, 2080),
            ],
        ));
        // 2. Main10 LimitUpTriggers stock ("601606"): +85% prior (1000 -> 1850), today 1920 -> trigger 2000 (+4.17%)
        records.extend(make_hist(
            "601606",
            &[
                (1000, 1100),
                (1100, 1210),
                (1210, 1331),
                (1331, 1464),
                (1464, 1550),
                (1550, 1690),
                (1690, 1850),
            ],
        ));
        // 3. ChiNext20 Rule A (2/3) LimitUpTriggers stock ("300414"): trigger 1724 (+4.48% from 1650)
        records.extend(make_hist(
            "300414",
            &[
                (1000, 1200),
                (1200, 1440),
                (1440, 1152),
                (1152, 1382),
                (1382, 1658),
                (1658, 1326),
                (1326, 1565),
            ],
        ));
        // 4. BSE30 +135% LimitUpTriggers stock ("835185"): trigger 2500 (+6.38% from 2350, NOT Triggered!)
        records.extend(make_hist(
            "835185",
            &[
                (1000, 1100),
                (1100, 1210),
                (1210, 1331),
                (1331, 1464),
                (1464, 1610),
                (1610, 1771),
                (1771, 1948),
                (1948, 2143),
                (2143, 2350),
            ],
        ));
        // 5. Safe 2-board stock ("002189") with only +10% prior + 10% today (+21%, Safe, continuous_boards = 2)
        records.extend(make_hist("002189", &[(1000, 1100)]));

        let gene_memory = GeneMemoryEngine::from_records(records);

        // Register all 5 stocks + 1 quiet stock ("600001") that should NOT enter regulatory_watch
        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "600888".into(),
                name: "天龙八板".into(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".into(),
                industry_l2: "地面兵装".into(),
                industry_l3: "地面兵装".into(),
                concepts: vec!["兵装重组".into()],
                province: "北京".into(),
                city: "北京".into(),
                float_mkt_cap_yi: 45.0,
            },
            2080,
            2100,
            2150,
            2288,
            2288,
            2200,
            300_000_000.0,
            80_000,
            now_ts,
        );
        pool_meta.insert(
            "600888".into(),
            IntradayPoolMeta {
                code: "600888".into(),
                continuous_boards: 9,
                first_seal_time: "09:30:05".into(),
                last_seal_time: "09:30:05".into(),
                open_count: 0,
                reasons: vec!["兵装重组".into()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "601606".into(),
                name: "长城军工".into(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "国防军工".into(),
                industry_l2: "地面兵装".into(),
                industry_l3: "地面兵装".into(),
                concepts: vec!["兵装重组".into()],
                province: "安徽".into(),
                city: "合肥".into(),
                float_mkt_cap_yi: 60.0,
            },
            1850,
            1860,
            1900,
            1920,
            1930,
            1895,
            240_000_000.0,
            0,
            now_ts,
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "300414".into(),
                name: "中光防雷".into(),
                board: BoardType::ChiNext20,
                is_st: false,
                industry_l1: "国防军工".into(),
                industry_l2: "军工电子".into(),
                industry_l3: "军工电子".into(),
                concepts: vec!["兵装重组".into()],
                province: "四川".into(),
                city: "成都".into(),
                float_mkt_cap_yi: 35.0,
            },
            1565,
            1580,
            1620,
            1650,
            1660,
            1615,
            180_000_000.0,
            0,
            now_ts,
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "835185".into(),
                name: "贝特瑞".into(),
                board: BoardType::Bse30,
                is_st: false,
                industry_l1: "电力设备".into(),
                industry_l2: "电池".into(),
                industry_l3: "电池".into(),
                concepts: vec!["固态电池".into()],
                province: "广东".into(),
                city: "深圳".into(),
                float_mkt_cap_yi: 120.0,
            },
            2350,
            2350,
            2350,
            2350,
            2380,
            2350,
            110_000_000.0,
            0,
            now_ts,
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "002189".into(),
                name: "中光学".into(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "电子".into(),
                industry_l2: "光学光电子".into(),
                industry_l3: "光学元件".into(),
                concepts: vec!["兵装重组".into()],
                province: "河南".into(),
                city: "南阳".into(),
                float_mkt_cap_yi: 50.0,
            },
            1100,
            1120,
            1180,
            1210,
            1210,
            1185,
            95_000_000.0,
            60_000,
            now_ts,
        );
        pool_meta.insert(
            "002189".into(),
            IntradayPoolMeta {
                code: "002189".into(),
                continuous_boards: 2,
                first_seal_time: "09:35:00".into(),
                last_seal_time: "09:35:00".into(),
                open_count: 0,
                reasons: vec!["兵装重组".into()],
                reason_detail: String::new(),
                ever_touched_limit_up: true,
            },
        );

        push_stock_state(
            &mut dict,
            &mut buffers,
            StaticStockDictEntry {
                code: "600001".into(),
                name: "平稳测试".into(),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "银行".into(),
                industry_l2: "银行".into(),
                industry_l3: "银行".into(),
                concepts: vec![],
                province: "上海".into(),
                city: "上海".into(),
                float_mkt_cap_yi: 500.0,
            },
            1000,
            1000,
            1002,
            1005,
            1006,
            1003,
            20_000_000.0,
            0,
            now_ts,
        );

        let mut agg = MarketAggregator::new();
        let frame = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );

        // Expect 5 watched stocks (600001 excluded), sorted by risk_level DESC then headroom_from_last_pct ASC:
        // 0: 600888 (Triggered)
        // 1: 601606 (LimitUpTriggers, headroom +4.17%)
        // 2: 300414 (LimitUpTriggers, Rule A 2/3, headroom +4.48%)
        // 3: 835185 (LimitUpTriggers, BSE 150%, headroom +6.38%)
        // 4: 002189 (Safe, 2-board)
        let codes: Vec<&str> = frame
            .regulatory_watch
            .iter()
            .map(|r| r.code.as_str())
            .collect();
        assert_eq!(codes, vec!["600888", "601606", "300414", "835185", "002189"]);

        assert_eq!(frame.regulatory_watch[0].risk_level, RegulatoryRiskLevel::Triggered);
        assert_eq!(frame.regulatory_watch[1].risk_level, RegulatoryRiskLevel::LimitUpTriggers);
        assert_eq!(frame.regulatory_watch[1].trigger_price_cents, 2000);
        assert!(frame.regulatory_watch[1].triggers_if_limit_up_today);
        assert_eq!(frame.regulatory_watch[2].bottleneck_rule, "10日第3次异动(2/3)");
        assert_eq!(frame.regulatory_watch[2].trigger_price_cents, 1724);
        assert_eq!(frame.regulatory_watch[3].risk_level, RegulatoryRiskLevel::LimitUpTriggers);
        assert_eq!(frame.regulatory_watch[3].threshold_10d_pct, 150.0);
        assert_eq!(frame.regulatory_watch[3].bottleneck_rule, "10日+150%北证偏离");
        assert_eq!(frame.regulatory_watch[4].risk_level, RegulatoryRiskLevel::Safe);
        assert_eq!(frame.regulatory_watch[4].continuous_boards, 2);

        // Verify StockInspectorDetail::regulatory_headroom matches exactly for 601606 and 300414
        let detail_main = MarketAggregator::build_stock_inspector_detail(
            "601606",
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
        )
        .expect("inspector detail for 601606");
        let reg_main = detail_main
            .regulatory_headroom
            .expect("regulatory_headroom populated");
        assert_eq!(reg_main.trigger_price_cents, 2000);
        assert_eq!(reg_main.risk_level, RegulatoryRiskLevel::LimitUpTriggers);
        assert!(reg_main.triggers_if_limit_up_today);

        let detail_cy = MarketAggregator::build_stock_inspector_detail(
            "300414",
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
        )
        .expect("inspector detail for 300414");
        let reg_cy = detail_cy
            .regulatory_headroom
            .expect("regulatory_headroom populated for 300414");
        assert_eq!(reg_cy.bottleneck_rule, "10日第3次异动(2/3)");
        assert_eq!(reg_cy.trigger_price_cents, 1724);
    }

    #[test]
    fn concept_ranking_window_amount_reason_detail_industry_dedupe_and_auction_enrichment() {
        let mut strategy = StrategyConfig::default();
        strategy.filter_st_default = false; // ensure ST is STILL skipped in concept_aggs even when ST filter is off
        strategy.stopwords.push("自定义停用概念".to_string());
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let mut pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();

        let now_ts = shanghai_ts_ms(2026, 12, 1, 10, 0, 0, 0).unwrap();

        // Target stock 002500: IT服务Ⅱ industry, also appears in pool reasons (must be deduped!).
        // Has:
        // - "人形机器人" (3 non-ST members: +10%, +4%, +1% => avg +5.0%, 1 sealed, matches reason "机器人" via containment)
        // - "算力" (3 non-ST members: +10%, +2%, +3% => avg +5.0% -> Wait: let's make 算力 avg +6.0%, NOT reason)
        // - "低空经济" (3 non-ST members: +10%, -15%, -10% => avg -5.0%, NOT reason)
        // - "小众概念" (only 2 non-ST members => count < 3 => change_pct 0.0, MUST rank AFTER "低空经济" (-5.0%)!)
        // - "融资融券" (built-in noise §3.4 -> dropped)
        // - "自定义停用概念" (StrategyConfig.stopwords -> dropped)
        // Plus an ST stock carrying "算力" at -10% that MUST be excluded from concept average!
        let make_tick_snap = |code: &str, name: &str, is_st: bool, ts: i64, last: u32, turnover: f64, sealed: bool| {
            let book = if sealed {
                FiveLevelBook {
                    bid_prices_cents: [last, 0, 0, 0, 0],
                    bid_vols_lots: [80_000, 0, 0, 0, 0],
                    ask_prices_cents: [0, 0, 0, 0, 0],
                    ask_vols_lots: [0, 0, 0, 0, 0],
                }
            } else {
                FiveLevelBook {
                    bid_prices_cents: [last.saturating_sub(1), 0, 0, 0, 0],
                    bid_vols_lots: [1_000, 0, 0, 0, 0],
                    ask_prices_cents: [last + 1, 0, 0, 0, 0],
                    ask_vols_lots: [1_000, 0, 0, 0, 0],
                }
            };
            StockTickSnapshot {
                code: code.to_string(),
                name: name.to_string(),
                board: BoardType::Main10,
                is_st,
                ts_ms: ts,
                prev_close_cents: 1000,
                open_cents: 1000,
                high_cents: last,
                low_cents: last.min(1000),
                last_cents: last,
                volume_lots: 10_000,
                turnover_yuan: turnover,
                vwap_cents: last,
                book,
            }
        };

        // 002500 has auction tick at 09:22, plus 60s ago, 10s ago, and now ticks for window_amount_yuan test
        let entry_002500 = StaticStockDictEntry {
            code: "002500".into(),
            name: "智元测试".into(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "计算机".into(),
            industry_l2: "IT服务".into(),
            industry_l3: "IT服务Ⅱ".into(),
            concepts: vec![
                "小众概念".into(),
                "低空经济".into(),
                "算力".into(),
                "人形机器人".into(),
                "融资融券".into(),
                "自定义停用概念".into(),
            ],
            province: "上海".into(),
            city: "上海".into(),
            float_mkt_cap_yi: 40.0,
        };
        dict.upsert_static_entry(entry_002500);
        dict.set_prev_close_cents("002500", 1000);
        let mut buf0 = TickRingBuffer::from_profile(dict.get("002500").unwrap());
        let auc_ts = shanghai_ts_ms(2026, 12, 1, 9, 22, 0, 0).unwrap();
        buf0.push_tick(&StockTickSnapshot {
            code: "002500".into(),
            name: "智元测试".into(),
            board: BoardType::Main10,
            is_st: false,
            ts_ms: auc_ts,
            prev_close_cents: 1000,
            open_cents: 1050,
            high_cents: 1050,
            low_cents: 1050,
            last_cents: 1050,
            volume_lots: 4_000,
            turnover_yuan: 0.0,
            vwap_cents: 1050,
            book: FiveLevelBook {
                bid_prices_cents: [1050, 0, 0, 0, 0],
                bid_vols_lots: [4_000, 18_000, 0, 0, 0],
                ask_prices_cents: [1050, 0, 0, 0, 0],
                ask_vols_lots: [4_000, 0, 0, 0, 0],
            },
        });
        buf0.push_tick(&make_tick_snap("002500", "智元测试", false, now_ts - 60_000, 1020, 40_000_000.0, false));
        buf0.push_tick(&make_tick_snap("002500", "智元测试", false, now_ts - 10_000, 1060, 75_000_000.0, false));
        buf0.push_tick(&make_tick_snap("002500", "智元测试", false, now_ts, 1100, 100_000_000.0, true));
        buffers.insert("002500".into(), buf0);
        pool_meta.insert(
            "002500".into(),
            IntradayPoolMeta {
                code: "002500".into(),
                continuous_boards: 2,
                first_seal_time: "09:59:00".into(),
                last_seal_time: "10:00:00".into(),
                open_count: 0,
                reasons: vec!["机器人".into(), "IT服务Ⅱ".into()],
                reason_detail: "公司发布人形机器人关节模组新品".into(),
                ever_touched_limit_up: true,
            },
        );

        // Helper to insert concept peer stocks
        let mut add_peer = |code: &str, is_st: bool, last: u32, concepts: Vec<&str>| {
            dict.upsert_static_entry(StaticStockDictEntry {
                code: code.into(),
                name: format!("样本{code}"),
                board: BoardType::Main10,
                is_st,
                industry_l1: "机械".into(),
                industry_l2: "自动化".into(),
                industry_l3: "自动化设备".into(),
                concepts: concepts.into_iter().map(str::to_string).collect(),
                province: "浙江".into(),
                city: "杭州".into(),
                float_mkt_cap_yi: 30.0,
            });
            dict.set_prev_close_cents(code, 1000);
            let mut b = TickRingBuffer::from_profile(dict.get(code).unwrap());
            b.push_tick(&make_tick_snap(code, &format!("样本{code}"), is_st, now_ts - 60_000, 1000, 10_000_000.0, false));
            b.push_tick(&make_tick_snap(code, &format!("样本{code}"), is_st, now_ts, last, 20_000_000.0, false));
            buffers.insert(code.into(), b);
        };

        // 人形机器人: 002500 (+10%, sealed), 002501 (+4%), 002502 (+1%) -> avg = +5.0%, limit_up = 1
        // 算力: 002500 (+10%, sealed), 002501 (+6%), 002503 (+2%) -> avg = +6.0%, limit_up = 1
        // 低空经济: 002500 (+10%), 002504 (-15% -> 850), 002505 (-10% -> 900) -> avg = -5.0%
        // 小众概念: 002500 (+10%), 002501 (+4%) -> count = 2 (<3) -> change_pct = 0.0, ranks LAST
        add_peer("002501", false, 1040, vec!["人形机器人", "小众概念"]);
        add_peer("002502", false, 1010, vec!["人形机器人"]);
        add_peer("002503", false, 1060, vec!["算力"]);
        add_peer("002506", false, 1020, vec!["算力"]);
        add_peer("002504", false, 850, vec!["低空经济"]);
        add_peer("002505", false, 900, vec!["低空经济"]);
        // ST stock carrying 算力 at -10% -> MUST be ignored in 算力 average!
        add_peer("600999", true, 900, vec!["算力"]);

        // Empty-concepts stock 002599: must return empty lead_concepts (never invent from industry_l3)
        add_peer("002599", false, 1030, vec![]);

        let gene_memory = GeneMemoryEngine::new();
        let mut agg = MarketAggregator::new();

        // Frame 1: 60s velocity window -> 002500 window_amount_yuan = 100M - 40M = 60M
        let frame60 = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );
        let vel0 = frame60
            .velocity_stocks
            .iter()
            .find(|r| r.code == "002500")
            .expect("002500 velocity row");
        assert!((vel0.window_amount_yuan - 60_000_000.0).abs() < 1e-3);
        assert!((vel0.turnover_yuan - 100_000_000.0).abs() < 1e-3);

        // Verify lead_concepts top 3 order:
        // 1. 人形机器人 (is_reason=true, +5.0%, limit_up=1)
        // 2. 算力 (is_reason=false, +6.0%, limit_up=1 — ST stock excluded!)
        // 3. 低空经济 (is_reason=false, -5.0%, count=3 -> beats 小众概念 with count=2!)
        assert_eq!(vel0.lead_concepts.len(), 3);
        assert_eq!(vel0.lead_concepts[0].name, "人形机器人");
        assert!(vel0.lead_concepts[0].is_reason);
        assert!((vel0.lead_concepts[0].change_pct - 5.0).abs() < 0.05);
        assert_eq!(vel0.lead_concepts[0].limit_up_count, 1);

        assert_eq!(vel0.lead_concepts[1].name, "算力");
        assert!(!vel0.lead_concepts[1].is_reason);
        assert!((vel0.lead_concepts[1].change_pct - 6.0).abs() < 0.05);

        assert_eq!(vel0.lead_concepts[2].name, "低空经济");
        assert!((vel0.lead_concepts[2].change_pct - (-5.0)).abs() < 0.05);

        // Empty concepts stock never gets invented concepts
        let vel_empty = frame60
            .velocity_stocks
            .iter()
            .find(|r| r.code == "002599")
            .expect("002599 velocity row");
        assert!(vel_empty.lead_concepts.is_empty());

        // SealStrengthRow & LimitUpGeneCard: IT服务Ⅱ deduped out of reasons, reason_detail carried
        let seal0 = frame60
            .seal_stocks
            .iter()
            .find(|r| r.code == "002500")
            .expect("002500 seal row");
        assert_eq!(seal0.industry_l3, "IT服务Ⅱ");
        assert_eq!(seal0.reasons, vec!["机器人"]);
        assert_eq!(seal0.lead_concepts, vel0.lead_concepts);

        let card0 = frame60
            .limit_up_cards
            .iter()
            .find(|c| c.code == "002500")
            .expect("002500 limit up card");
        assert_eq!(card0.reasons, vec!["机器人"]);
        assert_eq!(card0.reason_detail, "公司发布人形机器人关节模组新品");
        assert_eq!(card0.lead_concepts, vel0.lead_concepts);

        // CallAuctionRow enriched with industry_l3 and lead_concepts
        let auc0 = frame60
            .auction_rows
            .iter()
            .find(|r| r.code == "002500")
            .expect("002500 auction row");
        assert_eq!(auc0.industry_l3, "IT服务Ⅱ");
        assert_eq!(auc0.lead_concepts, vel0.lead_concepts);

        // Inspector detail returns ALL non-noise concepts (4 of them, capped at 24), with 小众概念 last (0.0%)
        let detail0 = MarketAggregator::build_stock_inspector_detail(
            "002500",
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
        )
        .expect("002500 inspector");
        let tag_names: Vec<&str> = detail0.concept_tags.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(tag_names, vec!["人形机器人", "算力", "低空经济", "小众概念"]);
        assert_eq!(detail0.concept_tags[3].change_pct, 0.0);

        // Frame 2: Switch velocity_window_secs to 10s -> window_amount_yuan becomes 100M - 75M = 25M
        strategy.velocity_window_secs = 10;
        let frame10 = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );
        let vel0_10s = frame10
            .velocity_stocks
            .iter()
            .find(|r| r.code == "002500")
            .unwrap();
        assert!((vel0_10s.window_amount_yuan - 25_000_000.0).abs() < 1e-3);
        assert!((vel0_10s.turnover_yuan - 100_000_000.0).abs() < 1e-3);
    }

    #[test]
    fn inspector_concept_tags_capped_at_24_and_5300_x_24_concepts_perf() {
        let strategy = StrategyConfig::default();
        let mut dict = StockDictionary::with_strategy(&strategy);
        let mut buffers: HashMap<String, TickRingBuffer> = HashMap::new();
        let pool_meta: HashMap<String, IntradayPoolMeta> = HashMap::new();
        let now_ts = shanghai_ts_ms(2026, 12, 1, 14, 15, 0, 0).unwrap();

        let concept_pool: Vec<String> = (0..240).map(|i| format!("主题概念{i:03}")).collect();
        for n in 0..5_300u32 {
            let code = format!("{:06}", 600_000 + n);
            let mut concepts = Vec::with_capacity(if n == 0 { 30 } else { 24 });
            let count = if n == 0 { 30 } else { 24 };
            for j in 0..count {
                concepts.push(concept_pool[(n as usize * 7 + j) % concept_pool.len()].clone());
            }
            dict.upsert_static_entry(StaticStockDictEntry {
                code: code.clone(),
                name: format!("压测股{n}"),
                board: BoardType::Main10,
                is_st: false,
                industry_l1: "工业".into(),
                industry_l2: "制造".into(),
                industry_l3: format!("行业{}", n % 60),
                concepts,
                province: "广东".into(),
                city: "深圳".into(),
                float_mkt_cap_yi: 40.0,
            });
            dict.set_prev_close_cents(&code, 1000);
            let mut buf = TickRingBuffer::from_profile(dict.get(&code).unwrap());
            buf.push_tick(&StockTickSnapshot {
                code: code.clone(),
                name: format!("压测股{n}"),
                board: BoardType::Main10,
                is_st: false,
                ts_ms: now_ts - 60_000,
                prev_close_cents: 1000,
                open_cents: 1000,
                high_cents: 1010,
                low_cents: 995,
                last_cents: 1005,
                volume_lots: 10_000,
                turnover_yuan: 10_000_000.0,
                vwap_cents: 1002,
                book: FiveLevelBook::default(),
            });
            buf.push_tick(&StockTickSnapshot {
                code: code.clone(),
                name: format!("压测股{n}"),
                board: BoardType::Main10,
                is_st: false,
                ts_ms: now_ts,
                prev_close_cents: 1000,
                open_cents: 1000,
                high_cents: 1030,
                low_cents: 995,
                last_cents: 1000 + (n % 30),
                volume_lots: 20_000,
                turnover_yuan: 22_000_000.0,
                vwap_cents: 1010,
                book: FiveLevelBook::default(),
            });
            buffers.insert(code, buf);
        }

        let gene_memory = GeneMemoryEngine::new();
        let mut agg = MarketAggregator::new();
        // Warm up scratch buffers once
        let _ = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );

        let t0 = std::time::Instant::now();
        let frame = agg.build_frame(
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
            &strategy,
            &[],
            &[],
            EngineSourceBadge::LocalStandalone,
            now_ts,
        );
        let dt = t0.elapsed();
        let budget_ms: u128 = if cfg!(debug_assertions) { 500 } else { 150 };
        assert!(
            dt.as_millis() < budget_ms,
            "5,300-stock x 24-concept build_frame exceeded {budget_ms}ms budget (took {:?})",
            dt
        );
        assert_eq!(frame.velocity_stocks.len(), VELOCITY_TOP_LIMIT);
        assert!(frame.velocity_stocks.iter().all(|r| r.lead_concepts.len() <= 3));

        let detail = MarketAggregator::build_stock_inspector_detail(
            "600000",
            &dict,
            &buffers,
            &pool_meta,
            &gene_memory,
        )
        .expect("600000 inspector");
        assert_eq!(detail.concept_tags.len(), 24);
    }
}
