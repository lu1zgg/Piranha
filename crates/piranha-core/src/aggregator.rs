//! Six-dimensional real-time inverted-index cluster aggregator, Playbook §四
//! `SectorLifecycleState` 4-state engine, Playbook §三 `MarketCyclePhase`
//! emotion thermometer, 10cm -> 20cm/30cm `ElasticArbitragePair` matcher,
//! 7x24 `TelegraphItem` keyword linker, and sub-millisecond `RadarFrame` builder.

use std::collections::{HashMap, HashSet};

use piranha_proto::{
    BoardLadderTier, BoardType, CallAuctionRow, ClusterEntry, ColumnClusters, DragonRole,
    ElasticArbitragePair, EngineSourceBadge, IntradayPoint, LimitUpGeneCard, MarketCyclePhase,
    MarketSentimentSummary, MiniHudEntry, MiniHudSnapshot, RadarFrame, SealStrengthRow,
    SealWithdrawAlert, SectorLifecycleState, StockInspectorDetail, TelegraphItem, VelocityStockRow,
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
use crate::gene_memory::GeneMemoryEngine;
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

/// Defensive sectors monitored for Playbook §三 seesaw risk warning.
pub const DEFENSIVE_SECTOR_NAMES: &[&str] = &["电力", "银行", "公用事业", "煤炭", "高速公路"];

/// Upstream limit-up / broken-board pool enrichment metadata (THS / Eastmoney).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct IntradayPoolMeta {
    pub code: String,
    pub continuous_boards: u8,
    pub first_seal_time: String,
    pub last_seal_time: String,
    pub open_count: u8,
    pub reasons: Vec<String>,
    pub ever_touched_limit_up: bool,
}

/// Stateful sub-millisecond market aggregator producing `RadarFrame` snapshots.
#[derive(Debug, Clone, Default)]
pub struct MarketAggregator {
    seq: u64,
    est_turnover_diff_pct: f32,
    intraday_index_change_pct: f32,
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
    v10: f32,
    v30: f32,
    v60: f32,
    v180: f32,
    configured_vel: f32,
    seal: SealMetricsSnapshot,
    is_broken: bool,
    is_limit_down: bool,
    in_vel_top50: bool,
    continuous_boards: u8,
    open_count: u8,
    first_seal_time: String,
    last_seal_time: String,
    auction_signal: Option<CallAuctionRow>,
}

#[derive(Clone)]
struct ThemeStats {
    is_dark_theme: bool,
    active_count: u32,
    sealed_count: u32,
    main10_sealed_count: u32,
    broken_count: u32,
    vel_ignition_count: u32,
    pullback_below_vwap_count: u32,
    auction_rush_or_wts_count: u32,
    late_vwap_surge_count: u32,
    has_deep_water_reversal: bool,
    positive_follower_count: u32,
    max_dragon_seal_float_pct: f32,
    max_dragon_seal_turnover_ratio: f32,
    max_change_pct: f32,
    max_elastic_vel_1m_pct: f32,
    best_sealed_idx: Option<usize>,
    best_main10_sealed_idx: Option<usize>,
    best_sealed_elastic_idx: Option<usize>,
    best_elastic_idx: Option<usize>,
    best_any_idx: Option<usize>,
    top3_caps: [(f32, usize); 3],
    yest_zt_count: u32,
    yest_zt_sum_change_pct: f64,
    yest_zt_promoted_count: u32,
}

impl Default for ThemeStats {
    fn default() -> Self {
        Self {
            is_dark_theme: false,
            active_count: 0,
            sealed_count: 0,
            main10_sealed_count: 0,
            broken_count: 0,
            vel_ignition_count: 0,
            pullback_below_vwap_count: 0,
            auction_rush_or_wts_count: 0,
            late_vwap_surge_count: 0,
            has_deep_water_reversal: false,
            positive_follower_count: 0,
            max_dragon_seal_float_pct: 0.0,
            max_dragon_seal_turnover_ratio: 0.0,
            max_change_pct: f32::NEG_INFINITY,
            max_elastic_vel_1m_pct: f32::NEG_INFINITY,
            best_sealed_idx: None,
            best_main10_sealed_idx: None,
            best_sealed_elastic_idx: None,
            best_elastic_idx: None,
            best_any_idx: None,
            top3_caps: [(-1.0, usize::MAX); 3],
            yest_zt_count: 0,
            yest_zt_sum_change_pct: 0.0,
            yest_zt_promoted_count: 0,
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

        // 2. Rank Velocity Top 50 in O(N) via select_nth_unstable_by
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
        for &idx in &vel_indices {
            stocks[idx].in_vel_top50 = true;
        }

        // 3. Build unified ThemeRegistry + SectorLifecycleState across all interned & dynamic themes
        let registry = build_theme_registry(
            dict,
            &stocks,
            gene_memory,
            now_ts_ms,
        );

        // 4. Build VelocityStockRow list & 6-dimensional velocity_col
        let idx_chg_opt = Some(self.intraday_index_change_pct);
        let mut velocity_stocks = Vec::with_capacity(vel_indices.len());
        for &idx in &vel_indices {
            let st = &stocks[idx];
            let (industry_l3, concepts, province, city) = materialize_static_tags(dict, st.profile);
            let highlight_reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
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
                velocity_10s_pct: st.v10,
                velocity_30s_pct: st.v30,
                velocity_1m_pct: st.v60,
                velocity_3m_pct: st.v180,
                industry_l3,
                concepts,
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
            let reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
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

        let mut code_to_idx: HashMap<&str, usize> = HashMap::with_capacity(stocks.len());
        for (i, s) in stocks.iter().enumerate() {
            code_to_idx.insert(s.code, i);
        }

        let mut limit_up_cards = Vec::with_capacity(sealed_indices.len());
        let mut hud_sealed_pool = Vec::with_capacity(sealed_indices.len());

        for (rank_idx, &idx) in sealed_indices.iter().enumerate() {
            let st = &stocks[idx];
            let (industry_l3, concepts, province, city) = materialize_static_tags(dict, st.profile);
            let reasons = resolve_reasons_for_stock(dict, st.profile, st.meta, true);
            let dragon_role = classify_dragon_role(
                idx,
                st,
                max_space_height,
                &elastic_dragon_codes,
                &earliest_in_primary_theme,
                dict,
                &stocks,
                &code_to_idx,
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
                province,
                city,
                reasons,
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

        // 8. Build CallAuctionRow list
        let mut auction_rows: Vec<CallAuctionRow> = stocks
            .iter()
            .filter_map(|s| s.auction_signal.clone())
            .collect();
        auction_rows.sort_unstable_by(|a, b| {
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
        auction_rows.truncate(MAX_AUCTION_ROWS);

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
        let mut vel_indices: Vec<usize> = (0..stocks.len()).collect();
        vel_indices.sort_unstable_by(|&a, &b| {
            stocks[b]
                .configured_vel
                .total_cmp(&stocks[a].configured_vel)
                .then_with(|| stocks[a].code.cmp(stocks[b].code))
        });
        vel_indices.truncate(VELOCITY_TOP_LIMIT);
        for &idx in &vel_indices {
            stocks[idx].in_vel_top50 = true;
        }
        let registry = build_theme_registry(dict, &stocks, gene_memory, now_ts_ms);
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
        let mut vel_indices: Vec<usize> = (0..stocks.len()).collect();
        vel_indices.sort_unstable_by(|&a, &b| {
            stocks[b]
                .configured_vel
                .total_cmp(&stocks[a].configured_vel)
                .then_with(|| stocks[a].code.cmp(stocks[b].code))
        });
        vel_indices.truncate(VELOCITY_TOP_LIMIT);
        for &idx in &vel_indices {
            stocks[idx].in_vel_top50 = true;
        }
        let registry = build_theme_registry(dict, &stocks, gene_memory, now_ts_ms);
        link_telegraphs_internal(std::slice::from_mut(item), dict, &stocks, &registry);
    }

    /// Builds `StockInspectorDetail` for `code` (including sampled per-minute `IntradayPoint`s
    /// and 5-level `FiveLevelBook` from `TickRingBuffer`).
    pub fn build_stock_inspector_detail(
        code: &str,
        dict: &StockDictionary,
        buffers: &HashMap<String, TickRingBuffer>,
        pool_meta: &HashMap<String, IntradayPoolMeta>,
        gene_memory: &GeneMemoryEngine,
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
        let change_pct = buf.change_pct();
        let board = profile.map(|p| p.board).unwrap_or_else(|| buf.board());
        let is_st = profile.map(|p| p.is_st).unwrap_or(false) || buf.is_st();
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
        let gene = gene_memory.badges_with_intraday(norm, Some(board), Some(change_pct), None);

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
            name: profile
                .map(|p| p.name.clone())
                .unwrap_or_else(|| buf.name().to_string()),
            board,
            is_st,
            last_cents,
            change_pct,
            float_mkt_cap_yi,
            industry_l3,
            province_city,
            reasons,
            concepts,
            book: buf.latest_book().clone(),
            gene,
            points,
        })
    }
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
        let (v10, v30, v60, v180) = buf.velocities_all();
        let configured_vel = match strategy.velocity_window_secs {
            0..=15 => v10,
            16..=45 => v30,
            46..=120 => v60,
            _ => v180,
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
            v10,
            v30,
            v60,
            v180,
            configured_vel,
            seal,
            is_broken,
            is_limit_down,
            in_vel_top50: false,
            continuous_boards,
            open_count,
            first_seal_time,
            last_seal_time,
            auction_signal: buf.call_auction_row(),
        });
    }

    out
}

fn build_theme_registry(
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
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
        let is_vel_igniting = (st.in_vel_top50 && st.v60 >= 1.0) || st.v60 >= 2.0;
        let pullback_pct = if st.prev_close_cents > 0 && st.high_cents > st.last_cents {
            ((st.high_cents - st.last_cents) as f32 / (st.prev_close_cents as f32)) * 100.0
        } else {
            0.0
        };
        let is_pullback_below_vwap = pullback_pct >= 3.5 && st.last_cents < st.vwap_cents;

        let low_change_pct = if st.prev_close_cents > 0 && st.low_cents > 0 {
            ((f64::from(st.low_cents) - f64::from(st.prev_close_cents))
                / f64::from(st.prev_close_cents)
                * 100.0) as f32
        } else {
            0.0
        };
        let is_deep_water_reversal = low_change_pct <= -4.0 && st.change_pct > 0.0;

        let is_auction_accum = in_auction_accum_window
            && st.auction_signal.as_ref().map_or(false, |r| {
                r.signal_tag == "竞价抢筹" || r.signal_tag == "弱转强"
            });

        let is_late_vwap_surge =
            in_late_accum_window && st.last_cents >= st.vwap_cents && st.change_pct > 0.0 && {
                has_late_volume_surge(st.buf, eff_elapsed_sec, st.v180, st.change_pct)
            };

        let yest_closed_zt = yest_cohort
            .get(st.code)
            .map_or(false, |y| y.closed_limit_up);

        // Collect deduplicated TagIds and extra string themes for this stock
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
                    is_pullback_below_vwap,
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
                is_pullback_below_vwap,
                is_deep_water_reversal,
                is_auction_accum,
                is_late_vwap_surge,
                yest_closed_zt,
            );
        }
    }

    let mut lifecycle_by_tag = Vec::with_capacity(intern_len);
    for stats in &by_tag {
        lifecycle_by_tag.push(classify_theme_lifecycle(stats, stocks));
    }
    let mut lifecycle_by_str = HashMap::with_capacity(by_extra_str.len());
    for (k, stats) in &by_extra_str {
        lifecycle_by_str.insert(k.clone(), classify_theme_lifecycle(stats, stocks));
    }

    ThemeRegistry {
        by_tag,
        by_extra_str,
        lifecycle_by_tag,
        lifecycle_by_str,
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
        if let Some(id) = p.province_id {
            push_unique_tid(unique_tag_ids, id, false);
        }
        if let Some(id) = p.city_id {
            push_unique_tid(unique_tag_ids, id, false);
        }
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
    is_pullback_below_vwap: bool,
    is_deep_water_reversal: bool,
    is_auction_accum: bool,
    is_late_vwap_surge: bool,
    yest_closed_zt: bool,
) {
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
        if st.seal.seal_float_ratio_pct > entry.max_dragon_seal_float_pct {
            entry.max_dragon_seal_float_pct = st.seal.seal_float_ratio_pct;
        }
        if st.seal.seal_turnover_ratio > entry.max_dragon_seal_turnover_ratio {
            entry.max_dragon_seal_turnover_ratio = st.seal.seal_turnover_ratio;
        }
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

    if is_vel_igniting {
        entry.vel_ignition_count += 1;
    }
    if is_pullback_below_vwap {
        entry.pullback_below_vwap_count += 1;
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
) -> (SectorLifecycleState, f32) {
    if stats.active_count == 0 && stats.yest_zt_count == 0 {
        return (SectorLifecycleState::Neutral, 0.0);
    }

    let touched_total = stats.sealed_count + stats.broken_count;
    let broken_rate_pct = if touched_total > 0 {
        (stats.broken_count as f32 / touched_total as f32) * 100.0
    } else {
        0.0
    };

    // 1. Dominance (`强势主升` - Playbook §四.3):
    //    sealed >= 3, broken_rate <= 25%, top capacity stocks (>= 50亿 or top-3 in theme) avg change > 3.5% above VWAP,
    //    and dragon seal_float_ratio >= 2.0% or seal_turnover_ratio >= 1.5
    if stats.sealed_count >= 3
        && broken_rate_pct <= 25.0
        && (stats.max_dragon_seal_float_pct >= 2.0 || stats.max_dragon_seal_turnover_ratio >= 1.5)
    {
        let has_50yi = stats.top3_caps[0].0 >= 50.0;
        let mut cap_cnt = 0u32;
        let mut cap_chg_sum = 0.0f32;
        let mut cap_above_vwap = 0u32;
        for &(cap, s_idx) in &stats.top3_caps {
            if s_idx == usize::MAX {
                continue;
            }
            if has_50yi && cap < 50.0 {
                continue;
            }
            let st = &stocks[s_idx];
            cap_cnt += 1;
            cap_chg_sum += st.change_pct;
            if st.last_cents >= st.vwap_cents {
                cap_above_vwap += 1;
            }
        }
        let avg_cap_chg = if cap_cnt > 0 {
            cap_chg_sum / (cap_cnt as f32)
        } else {
            0.0
        };
        let cap_vwap_ok = cap_cnt > 0 && (cap_above_vwap == cap_cnt || (cap_cnt == 3 && cap_above_vwap >= 2));
        if avg_cap_chg > 3.5 && cap_vwap_ok {
            let score = (85.0 + (stats.sealed_count as f32) * 2.0).min(99.0);
            return (SectorLifecycleState::Dominance, score);
        }
    }

    // 2. Retreat (`资金撤退` - Playbook §四.4):
    //    yesterday limit-up stocks in sector (>= 2) avg change < -1.5% (with promotion < 50%),
    //    OR sector broken rate >= 40% with > 50% active stocks pulling back >= 3.5% from high and below VWAP.
    let yest_nuke = if stats.yest_zt_count >= 2 {
        let yest_avg = (stats.yest_zt_sum_change_pct / f64::from(stats.yest_zt_count)) as f32;
        let promo_pct = (stats.yest_zt_promoted_count as f32 / stats.yest_zt_count as f32) * 100.0;
        yest_avg < -1.5 && promo_pct < 50.0
    } else {
        false
    };
    let intraday_trap = stats.active_count >= 2
        && broken_rate_pct >= 40.0
        && stats.pullback_below_vwap_count * 2 > stats.active_count;
    if yest_nuke || intraday_trap {
        let score = (72.0 + broken_rate_pct * 0.2).min(95.0);
        return (SectorLifecycleState::Retreat, score);
    }

    // 3. Ignition (`异动点火` - Playbook §四.2):
    //    >= 3 stocks in 1-min velocity Top 50 (or velocity_1m >= 2.0%) AND
    //    dragon either sealed (seal_float_ratio >= 1.5%) or 20cm/30cm velocity_1m >= 4.0%
    let dragon_confirmed =
        stats.max_dragon_seal_float_pct >= 1.5 || stats.max_elastic_vel_1m_pct >= 4.0;
    if stats.vel_ignition_count >= 3 && dragon_confirmed {
        let score = (70.0 + (stats.vel_ignition_count as f32) * 2.5).min(84.5);
        return (SectorLifecycleState::Ignition, score);
    }

    // 4. Accumulation (`资金抢筹` - Playbook §四.1):
    //    09:20-09:30 >= 3 stocks with 竞价抢筹/弱转强, OR 14:30-14:57 >= 3 stocks above VWAP with volume surge,
    //    OR deep-water reversal (low <= -4% and change > 0%)
    if stats.auction_rush_or_wts_count >= 3
        || stats.late_vwap_surge_count >= 3
        || (stats.has_deep_water_reversal && stats.positive_follower_count >= 1)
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

fn has_late_volume_surge(
    buf: &TickRingBuffer,
    eff_elapsed_sec: f64,
    v180: f32,
    change_pct: f32,
) -> bool {
    let Some(latest) = buf.latest_slot() else {
        return false;
    };
    if buf.len() < 2 {
        return v180 >= 1.0 || change_pct >= 2.0;
    }
    let Some(oldest) = buf.slot_from_latest(buf.len() - 1) else {
        return false;
    };
    let dt_sec = ((latest.ts_ms - oldest.ts_ms) as f64 / 1_000.0).max(1.0);
    if latest.volume_lots <= oldest.volume_lots || latest.volume_lots == 0 {
        return v180 >= 1.5;
    }
    let recent_lots_per_sec = (latest.volume_lots - oldest.volume_lots) as f64 / dt_sec;
    let day_avg_lots_per_sec = (latest.volume_lots as f64) / eff_elapsed_sec.max(60.0);
    day_avg_lots_per_sec > 0.0 && (recent_lots_per_sec / day_avg_lots_per_sec) >= 2.0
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
        if dict.is_tag_noise(tid) || stats.main10_sealed_count < 2 {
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
        if dict.stopword_filter().is_noise(theme_name) || stats.main10_sealed_count < 2 {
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
    _idx: usize,
    st: &EvalStock<'_>,
    max_space_height: u8,
    elastic_dragon_codes: &HashSet<String>,
    earliest_in_primary_theme: &HashSet<&str>,
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    code_to_idx: &HashMap<&str, usize>,
    gene_memory: &GeneMemoryEngine,
) -> DragonRole {
    if st.continuous_boards == max_space_height && max_space_height >= 2 {
        return DragonRole::SpaceDragon;
    }
    if is_cutoff_dragon(st, dict, stocks, code_to_idx, gene_memory) {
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
    st: &EvalStock<'_>,
    dict: &StockDictionary,
    stocks: &[EvalStock<'_>],
    code_to_idx: &HashMap<&str, usize>,
    gene_memory: &GeneMemoryEngine,
) -> bool {
    if st.first_seal_time.is_empty()
        || st.first_seal_time.as_str() > "10:00:00"
        || st.seal.seal_float_ratio_pct < 2.0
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
        .map_or(0, |y| y.continuous_boards);
    let my_yest_seal = my_yest.map_or(0.0, |y| y.seal_amount_yuan);
    let my_yest_first_ts = my_yest.and_then(|y| y.first_seal_ts_ms);

    let mut my_tags: SmallVec<[(TagId, bool); 36]> = SmallVec::new();
    let mut my_strs: SmallVec<[(&str, bool); 8]> = SmallVec::new();
    collect_stock_theme_keys(dict, st.profile, st.meta, &mut my_tags, &mut my_strs);

    for (other_code, y_entry) in yest.iter() {
        if other_code == st.code || !y_entry.closed_limit_up {
            continue;
        }

        let other_eval = code_to_idx
            .get(other_code.as_str())
            .and_then(|&idx| stocks.get(idx));
        if other_eval.map_or(false, |s| s.seal.is_sealed) {
            continue;
        }

        let was_superior_yesterday = (y_entry.continuous_boards > my_yest_boards
            && (y_entry.continuous_boards >= 2 || my_yest_boards >= 1))
            || (y_entry.seal_amount_yuan > my_yest_seal && y_entry.seal_amount_yuan > 0.0)
            || (y_entry.continuous_boards == my_yest_boards
                && my_yest_boards >= 1
                && match (y_entry.first_seal_ts_ms, my_yest_first_ts) {
                    (Some(t_other), Some(t_me)) => t_other < t_me,
                    _ => false,
                });

        if !was_superior_yesterday {
            continue;
        }

        let other_profile = dict.get(other_code);
        let other_meta = other_eval.and_then(|s| s.meta);
        let mut other_tags: SmallVec<[(TagId, bool); 36]> = SmallVec::new();
        let mut other_strs: SmallVec<[(&str, bool); 8]> = SmallVec::new();
        collect_stock_theme_keys(dict, other_profile, other_meta, &mut other_tags, &mut other_strs);

        let shares_tag = my_tags.iter().any(|&(tid, _)| {
            !dict.is_tag_noise(tid)
                && st.profile.map_or(true, |p| p.province_id != Some(tid) && p.city_id != Some(tid))
                && other_tags.iter().any(|&(otid, _)| otid == tid)
        }) || my_strs.iter().any(|&(ms, _)| {
            !dict.stopword_filter().is_noise(ms) && other_strs.iter().any(|&(os, _)| os == ms)
        });

        if shares_tag {
            return true;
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
            if let Some(y) = yest_entry.filter(|y| y.continuous_boards >= 2) {
                let _ = y;
                yest_cont_obs_count += 1;
                yest_cont_sum_chg += f64::from(st.change_pct);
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

    let yest_zt_total = yest.limit_up_entries().count() as u32;
    let denom_zt = yest_zt_total.max(yest_zt_obs_count);
    let promotion_rate_pct = if denom_zt > 0 {
        (yest_zt_promoted as f32 / denom_zt as f32) * 100.0
    } else {
        0.0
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
    // ④ Climax (`高潮亢奋期`): limit-up surge (>90 or >=60 with >=45% promotion & >=2.5% premium)
    if limit_up_count > 90
        || (limit_up_count >= 60 && promotion_rate_pct >= 45.0 && prev_zt_premium_pct >= 2.5)
    {
        return MarketCyclePhase::Climax;
    }

    // ⑤ Retreat (`分歧退潮期`): broken_rate >= 35% & prev_zt_premium < -0.5% (or defensive seesaw under high broken/nuke)
    if (broken_rate_pct >= 35.0 && prev_zt_premium_pct < -0.5)
        || (defensive_seesaw_warning && broken_rate_pct >= 30.0 && prev_zt_premium_pct < -0.5)
    {
        return MarketCyclePhase::Retreat;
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

    // Collect candidate non-noise themes (>= 2 chars) from interned dictionary + dynamic themes
    let mut candidates: Vec<(&str, u32, Option<usize>)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();

    for id_usize in 0..dict.interner().len() {
        let tid = id_usize as TagId;
        if dict.is_tag_noise(tid) {
            continue;
        }
        let Some(tag) = dict.tag_str(tid) else {
            continue;
        };
        if tag.chars().count() < 2 {
            continue;
        }
        if seen.insert(tag) {
            let st = &registry.by_tag[id_usize];
            let activity = st.sealed_count * 10 + st.active_count;
            let best_idx = st.best_sealed_idx.or(st.best_any_idx);
            candidates.push((tag, activity, best_idx));
        }
    }

    for (tag, st) in &registry.by_extra_str {
        if dict.stopword_filter().is_noise(tag) || tag.chars().count() < 2 {
            continue;
        }
        if seen.insert(tag.as_str()) {
            let activity = st.sealed_count * 10 + st.active_count;
            let best_idx = st.best_sealed_idx.or(st.best_any_idx);
            candidates.push((tag.as_str(), activity, best_idx));
        }
    }

    for item in items.iter_mut() {
        let mut hits: Vec<(&str, u32, usize, Option<usize>)> = Vec::new();
        for &(tag, activity, best_idx) in &candidates {
            if item.title.contains(tag) || item.content.contains(tag) {
                hits.push((tag, activity, tag.chars().count(), best_idx));
            }
        }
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
    // Prefer actionable unsealed (or freshly igniting v60 >= 1.5%) elastic surges, then combined momentum
    let a_actionable = !a.seal.is_sealed || a.v60 >= 1.5;
    let b_actionable = !b.seal.is_sealed || b.v60 >= 1.5;
    let a_score = a.change_pct + a.v60 * 1.5;
    let b_score = b.change_pct + b.v60 * 1.5;
    b_actionable
        .cmp(&a_actionable)
        .then_with(|| b_score.total_cmp(&a_score))
        .then_with(|| b.change_pct.total_cmp(&a.change_pct))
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
        assert!(
            elapsed.as_micros() < 10_000,
            "build_frame must be ultra-fast (took {:?})",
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
}
