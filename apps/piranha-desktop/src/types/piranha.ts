// Exact TypeScript mirror of `crates/piranha-proto/src/{market.rs,admin.rs}` and
// `apps/piranha-desktop/src-tauri/src/{router.rs,cloud_client.rs,os_bridge.rs}`.

export type BoardType =
  | 'Main10'
  | 'ChiNext20'
  | 'Star20'
  | 'Bse30'
  | 'UnlimitedNew';

export type MarketCyclePhase =
  | 'IcePoint'
  | 'Trial'
  | 'Fermentation'
  | 'Climax'
  | 'Retreat';

export type SectorLifecycleState =
  | 'Neutral'
  | 'Accumulation'
  | 'Ignition'
  | 'Dominance'
  | 'Retreat';

export type DragonRole =
  | 'SpaceDragon'
  | 'IntradayDragon'
  | 'CutoffDragon'
  | 'ElasticDragon20'
  | 'CapacityCore'
  | 'Follower';

export type SealQualityGrade = 'GradeS' | 'GradeA' | 'GradeB' | 'GradeC';

export type RegulatoryRiskLevel =
  | 'Safe'
  | 'Approaching'
  | 'LimitUpTriggers'
  | 'Triggered';

export type RunMode = 'CloudPreferred' | 'LocalOnly' | 'CloudOnly';

export type EngineWorkMode = 'Auto' | 'ForceWake' | 'ForceSleep';

export type ExternalTerminalTarget =
  | 'Tdx'
  | 'Ths'
  | 'Eastmoney'
  | 'BrowserEastmoney'
  | 'Clipboard';

export type EngineSourceBadge =
  | { CloudConnected: { latency_ms: number; node_name: string } }
  | { LocalFailoverActive: { reason: string } }
  | 'LocalStandalone';

export interface RegulatoryMonitorRow {
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  last_cents: number;
  change_pct: number;
  continuous_boards: number;
  dev_10d_pct: number;
  threshold_10d_pct: number;
  dev_30d_pct: number;
  threshold_30d_pct: number;
  abnormal_count_10d: number;
  abnormal_count_limit: number;
  bottleneck_rule: string;
  trigger_price_cents: number;
  headroom_from_last_pct: number;
  headroom_from_prev_close_pct: number;
  triggers_if_limit_up_today: boolean;
  risk_level: RegulatoryRiskLevel;
  industry_l3: string;
  reasons: string[];
}

export interface StockGeneBadges {
  dragon_lead_count_90d: number;
  seal_win_rate_pct: number;
  next_day_premium_avg_pct: number;
  is_frequent_breaker: boolean;
  is_negative_premium_trap: boolean;
  severe_abnormal_warning: boolean;
}

export interface FiveLevelBook {
  bid_prices_cents: [number, number, number, number, number];
  bid_vols_lots: [number, number, number, number, number];
  ask_prices_cents: [number, number, number, number, number];
  ask_vols_lots: [number, number, number, number, number];
}

export interface ClusterEntry {
  dimension_key: string;
  hit_count: number;
  dragon_code: string;
  dragon_name: string;
  dragon_change_pct: number;
  lifecycle: SectorLifecycleState;
  lifecycle_score: number;
  is_noise: boolean;
}

export interface ColumnClusters {
  industries_l3: ClusterEntry[];
  concepts: ClusterEntry[];
  dark_themes_plus: ClusterEntry[];
  regions: ClusterEntry[];
  ngrams_2: ClusterEntry[];
  ngrams_1: ClusterEntry[];
}

export interface ConceptTag {
  name: string;
  change_pct: number;
  limit_up_count: number;
  is_reason: boolean;
}

export interface VelocityStockRow {
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  last_cents: number;
  change_pct: number;
  velocity_10s_pct: number;
  velocity_30s_pct: number;
  velocity_1m_pct: number;
  velocity_3m_pct: number;
  window_amount_yuan: number;
  turnover_yuan: number;
  industry_l3: string;
  concepts: string[];
  lead_concepts: ConceptTag[];
  province: string;
  city: string;
  highlight_reasons: string[];
  gene: StockGeneBadges;
}

export interface SealStrengthRow {
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  seal_amount_yuan: number;
  seal_float_ratio_pct: number;
  seal_turnover_ratio: number;
  withdraw_3s_pct: number;
  grade: SealQualityGrade;
  industry_l3: string;
  concepts: string[];
  lead_concepts: ConceptTag[];
  province: string;
  city: string;
  reasons: string[];
}

export interface LimitUpGeneCard {
  seq_rank: number;
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  dragon_role: DragonRole;
  continuous_boards: number;
  first_seal_time: string;
  last_seal_time: string;
  open_count: number;
  price_cents: number;
  float_mkt_cap_yi: number;
  seal_amount_yuan: number;
  seal_float_ratio_pct: number;
  grade: SealQualityGrade;
  industry_l3: string;
  concepts: string[];
  lead_concepts: ConceptTag[];
  province: string;
  city: string;
  reasons: string[];
  reason_detail: string;
  gene: StockGeneBadges;
}

export interface ElasticArbitragePair {
  theme_name: string;
  main_board_sealed_count: number;
  main_dragon_code: string;
  main_dragon_name: string;
  elastic_dragon_code: string;
  elastic_dragon_name: string;
  elastic_board: BoardType;
  elastic_change_pct: number;
  elastic_velocity_1m_pct: number;
}

export interface CallAuctionRow {
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  industry_l3: string;
  lead_concepts: ConceptTag[];
  match_price_cents: number;
  open_change_pct: number;
  matched_yuan: number;
  unmatched_bid_yuan: number;
  unmatched_ask_yuan: number;
  retention_after_0920_pct: number;
  signal_tag: string;
}

export interface BoardLadderTier {
  board_height: number;
  promotion_rate_pct: number;
  stocks: LimitUpGeneCard[];
}

export interface TelegraphItem {
  id: string;
  ts_ms: number;
  time_str: string;
  title: string;
  content: string;
  is_red_alert: boolean;
  source: string;
  matched_themes: string[];
  matched_dragons: [string, string, number][];
}

export interface SealWithdrawAlert {
  id: string;
  ts_ms: number;
  time_str: string;
  code: string;
  name: string;
  prev_seal_yuan: number;
  curr_seal_yuan: number;
  drop_pct: number;
  message: string;
}

export interface MarketSentimentSummary {
  cycle_phase: MarketCyclePhase;
  est_turnover_diff_pct: number;
  limit_up_count: number;
  broken_board_count: number;
  broken_rate_pct: number;
  limit_down_count: number;
  prev_zt_premium_pct: number;
  prev_continuous_premium_pct: number;
  promotion_rate_pct: number;
  max_space_height: number;
  space_dragon_name: string;
  defensive_seesaw_warning: boolean;
}

export interface MiniHudEntry {
  code: string;
  name: string;
  industry_short: string;
  board: BoardType;
  is_st: boolean;
  change_pct: number;
  tag: string;
}

export interface MiniHudSnapshot {
  sealed_pool: MiniHudEntry[];
  broken_pool: MiniHudEntry[];
  retreat_pool: MiniHudEntry[];
}

export interface IntradayPoint {
  minute_hhmm: string;
  price_cents: number;
  vwap_cents: number;
  vol_lots: number;
}

export interface StockInspectorDetail {
  code: string;
  name: string;
  board: BoardType;
  is_st: boolean;
  last_cents: number;
  change_pct: number;
  float_mkt_cap_yi: number;
  industry_l3: string;
  province_city: string;
  reasons: string[];
  concepts: string[];
  concept_tags: ConceptTag[];
  book: FiveLevelBook;
  gene: StockGeneBadges;
  points: IntradayPoint[];
  regulatory_headroom: RegulatoryMonitorRow | null;
}

export interface RadarFrame {
  seq: number;
  ts_ms: number;
  trading_date: string;
  time_str: string;
  session_phase: string;
  source_badge: EngineSourceBadge;
  sentiment: MarketSentimentSummary;
  alerts: SealWithdrawAlert[];
  velocity_col: ColumnClusters;
  velocity_stocks: VelocityStockRow[];
  seal_col: ColumnClusters;
  seal_stocks: SealStrengthRow[];
  limit_up_col: ColumnClusters;
  limit_up_cards: LimitUpGeneCard[];
  elastic_pairs: ElasticArbitragePair[];
  auction_rows: CallAuctionRow[];
  board_ladder: BoardLadderTier[];
  mini_hud: MiniHudSnapshot;
  telegraphs: TelegraphItem[];
  regulatory_watch: RegulatoryMonitorRow[];
}

export interface SessionClientInfo {
  session_id: string;
  username: string;
  device_name: string;
  remote_ip: string;
  connected_at_ms: number;
  latency_ms: number;
}

export interface ProviderHealthStatus {
  provider_id: string;
  category: string;
  name: string;
  enabled: boolean;
  is_active_primary: boolean;
  healthy: boolean;
  latency_ms: number;
  error_count: number;
  last_ok_time: string;
}

export interface StaticDictStatus {
  last_sync_date: string;
  last_sync_time: string;
  stock_count: number;
  industry_l3_count: number;
  concept_count: number;
  ths_cookie_configured: boolean;
  ths_cookie_valid: boolean;
  ths_concept_stock_count: number;
  ths_concept_last_sync: string;
}

export interface ReplayDaySummary {
  trading_date: string;
  frame_count: number;
  compressed_bytes: number;
}

export interface StrategyConfig {
  stopwords: string[];
  holiday_dates: string[];
  seal_drop_ratio_threshold: number;
  seal_min_safe_yuan: number;
  filter_st_default: boolean;
  velocity_window_secs: number;
  replay_retention_days: number;
}

export interface AuditLogEntry {
  ts_ms: number;
  time_str: string;
  level: string;
  message: string;
}

export interface AdminOverview {
  cpu_usage_pct: number;
  mem_used_mb: number;
  mem_total_mb: number;
  disk_free_gb: number;
  uptime_secs: number;
  session_phase: string;
  engine_work_mode: EngineWorkMode;
  telegraph_enabled: boolean;
  sessions: SessionClientInfo[];
  providers: ProviderHealthStatus[];
  dict_status: StaticDictStatus;
  replay_days: ReplayDaySummary[];
  strategy: StrategyConfig;
  recent_logs: AuditLogEntry[];
}

export type AdminCommand =
  | 'GetOverview'
  | { KickSession: { session_id: string } }
  | { SetEngineWorkMode: { mode: EngineWorkMode } }
  | 'RunProviderSpeedtest'
  | { SwitchPrimaryProvider: { category: string; provider_id: string } }
  | { SetTelegraphEnabled: { enabled: boolean } }
  | 'TriggerStaticSync'
  | { UpdateThsCookie: { cookie: string } }
  | { UpdateStrategyConfig: StrategyConfig }
  | { DeleteReplayDay: { trading_date: string } }
  | { ExportReplayDay: { trading_date: string } }
  | {
      ChangePassword: {
        new_username: string | null;
        old_password: string;
        new_password: string;
      };
    }
  | 'ClearBannedIps'
  | 'SoftRestartEngine';

export type AdminResponse =
  | { Overview: AdminOverview }
  | { ReplayExportPayload: { trading_date: string; zstd_blob: number[] } }
  | { Ok: { message: string } }
  | { Err: { message: string } };

export interface CloudConnectionConfig {
  addr: string;
  username: string;
  password: string;
  device_name: string;
  expected_server_fingerprint?: string | null;
}

export interface SavedCloudConfig {
  addr: string;
  username: string;
  device_name: string;
  has_saved_password: boolean;
  auto_connect: boolean;
}

export interface ConnectionStatusSnapshot {
  run_mode: RunMode;
  source_badge: EngineSourceBadge;
  cloud_configured: boolean;
  cloud_addr: string | null;
  cloud_node_name: string | null;
  cloud_server_fingerprint: string | null;
  cloud_latency_ms: number | null;
  local_engine_active: boolean;
  last_error: string | null;
  credential_warning?: string | null;
}

export interface StaticDictSyncResult {
  accepted_count: number;
  message: string;
}

export interface LinkageDispatchResult {
  code: string;
  target: ExternalTerminalTarget;
  channel: string;
  message: string;
}

export type VelocityWindowSecs = 10 | 30 | 60 | 180;
export type WorkstationTab = 'radar' | 'ladder_reg' | 'admin';
export type SecondarySubTab = 'regulatory' | 'ladder' | 'auction';

export function boardShortLabel(board: BoardType): string {
  switch (board) {
    case 'Main10':
      return '10cm';
    case 'ChiNext20':
      return '20cm创';
    case 'Star20':
      return '20cm科';
    case 'Bse30':
      return '30cm北';
    case 'UnlimitedNew':
      return '无限制';
  }
}

export function cyclePhaseLabel(phase: MarketCyclePhase): string {
  switch (phase) {
    case 'IcePoint':
      return '冰点';
    case 'Trial':
      return '试错';
    case 'Fermentation':
      return '发酵';
    case 'Climax':
      return '高潮';
    case 'Retreat':
      return '退潮';
  }
}

export function lifecycleLabel(state: SectorLifecycleState): string {
  switch (state) {
    case 'Accumulation':
      return '抢筹';
    case 'Ignition':
      return '点火';
    case 'Dominance':
      return '强势';
    case 'Retreat':
      return '撤退';
    case 'Neutral':
      return '观察';
  }
}

export function dragonRoleLabel(role: DragonRole): string {
  switch (role) {
    case 'SpaceDragon':
      return '空间龙头';
    case 'IntradayDragon':
      return '日内龙头';
    case 'CutoffDragon':
      return '卡位龙头';
    case 'ElasticDragon20':
      return '20cm弹性龙头';
    case 'CapacityCore':
      return '容量中军';
    case 'Follower':
      return '跟风助攻';
  }
}

export function sealGradeLabel(grade: SealQualityGrade): string {
  switch (grade) {
    case 'GradeS':
      return 'S';
    case 'GradeA':
      return 'A';
    case 'GradeB':
      return 'B';
    case 'GradeC':
      return 'C';
  }
}

export function regulatoryRiskLabel(level: RegulatoryRiskLevel): string {
  switch (level) {
    case 'Triggered':
      return '已触发监管';
    case 'LimitUpTriggers':
      return '涨停必触发';
    case 'Approaching':
      return '临近红线';
    case 'Safe':
      return '安全';
  }
}

export function formatYuan(yuan: number): string {
  if (!Number.isFinite(yuan)) return '--';
  const abs = Math.abs(yuan);
  if (abs >= 1e8) {
    return `${(yuan / 1e8).toFixed(2)}亿`;
  }
  if (abs >= 1e4) {
    return `${(yuan / 1e4).toFixed(0)}万`;
  }
  return `${yuan.toFixed(0)}元`;
}

export function formatPriceCents(cents: number): string {
  if (!Number.isFinite(cents) || cents <= 0 || cents >= 4_294_967_295) return '--';
  return (cents / 100).toFixed(2);
}

export function formatSignedPct(pct: number, digits = 2): string {
  if (!Number.isFinite(pct)) return '--';
  const sign = pct > 0 ? '+' : '';
  return `${sign}${pct.toFixed(digits)}%`;
}
