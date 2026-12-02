import type {
  AdminCommand,
  AdminOverview,
  AdminResponse,
  CloudConnectionConfig,
  ConceptTag,
  ConnectionStatusSnapshot,
  IntradayPoint,
  LinkageDispatchResult,
  RadarFrame,
  RegulatoryMonitorRow,
  ReplayDaySummary,
  RunMode,
  StaticDictSyncResult,
  StockInspectorDetail,
  ExternalTerminalTarget,
} from '../types/piranha';

const MOCK_CONCEPT_STATS: Record<string, { change_pct: number; limit_up_count: number }> = {
  兵装重组: { change_pct: 6.48, limit_up_count: 8 },
  间接投资长鑫科技: { change_pct: 5.82, limit_up_count: 5 },
  雷电防护: { change_pct: 5.4, limit_up_count: 2 },
  军工信息化: { change_pct: 4.92, limit_up_count: 7 },
  存储芯片: { change_pct: 4.35, limit_up_count: 6 },
  冷喷涂增材: { change_pct: 3.9, limit_up_count: 1 },
  先进封装: { change_pct: 3.68, limit_up_count: 3 },
  汽车光电: { change_pct: 3.55, limit_up_count: 2 },
  合肥国资: { change_pct: 3.24, limit_up_count: 4 },
  智能眼镜: { change_pct: 3.15, limit_up_count: 3 },
  算力液冷: { change_pct: 2.84, limit_up_count: 2 },
  大飞机: { change_pct: 2.45, limit_up_count: 2 },
  央企改革: { change_pct: 2.32, limit_up_count: 5 },
  机器视觉: { change_pct: 2.18, limit_up_count: 2 },
  ST摘帽预期: { change_pct: 2.1, limit_up_count: 2 },
  汽车零部件: { change_pct: 1.92, limit_up_count: 3 },
  商业航天: { change_pct: 1.76, limit_up_count: 2 },
  ARVR: { change_pct: 1.64, limit_up_count: 1 },
  华为概念: { change_pct: 1.52, limit_up_count: 3 },
  电子元器件分销: { change_pct: 1.45, limit_up_count: 1 },
  低空经济: { change_pct: 1.38, limit_up_count: 2 },
  国企改革: { change_pct: 1.18, limit_up_count: 4 },
  无人驾驶: { change_pct: 1.05, limit_up_count: 1 },
  中医药: { change_pct: 0.85, limit_up_count: 1 },
  京津冀: { change_pct: 0.76, limit_up_count: 2 },
  虚拟电厂: { change_pct: -0.92, limit_up_count: 1 },
  东北振兴: { change_pct: -1.45, limit_up_count: 0 },
  绿色电力: { change_pct: -1.84, limit_up_count: 0 },
};

function makeConceptTags(
  names: string[],
  reasons: string[],
  cap = 3,
): ConceptTag[] {
  const tags: ConceptTag[] = names.map((name) => {
    const stat = MOCK_CONCEPT_STATS[name] ?? { change_pct: 1.25, limit_up_count: 1 };
    const is_reason = reasons.some(
      (r) =>
        r === name ||
        (r.length >= 2 && name.length >= 2 && (r.includes(name) || name.includes(r))),
    );
    return {
      name,
      change_pct: stat.change_pct,
      limit_up_count: stat.limit_up_count,
      is_reason,
    };
  });
  tags.sort((a, b) => {
    if (a.is_reason !== b.is_reason) return a.is_reason ? -1 : 1;
    if (b.change_pct !== a.change_pct) return b.change_pct - a.change_pct;
    if (b.limit_up_count !== a.limit_up_count) return b.limit_up_count - a.limit_up_count;
    return a.name.localeCompare(b.name, 'zh-Hans-CN');
  });
  return tags.slice(0, cap);
}

export const MOCK_REGULATORY_WATCH: RegulatoryMonitorRow[] = [
  {
    code: '002189',
    name: '中光学',
    board: 'Main10',
    is_st: false,
    last_cents: 2486,
    change_pct: 10.0,
    continuous_boards: 5,
    dev_10d_pct: 94.6,
    threshold_10d_pct: 100.0,
    dev_30d_pct: 142.3,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 3,
    abnormal_count_limit: 4,
    bottleneck_rule: '10日偏离+100%红线',
    trigger_price_cents: 2562,
    headroom_from_last_pct: 3.06,
    headroom_from_prev_close_pct: 13.36,
    triggers_if_limit_up_today: true,
    risk_level: 'LimitUpTriggers',
    industry_l3: '光学元件',
    reasons: ['兵装重组', '汽车光电', '智能眼镜'],
  },
  {
    code: '601606',
    name: '长城军工',
    board: 'Main10',
    is_st: false,
    last_cents: 2145,
    change_pct: 10.0,
    continuous_boards: 4,
    dev_10d_pct: 103.4,
    threshold_10d_pct: 100.0,
    dev_30d_pct: 168.5,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 4,
    abnormal_count_limit: 4,
    bottleneck_rule: '10日偏离+100%已触及',
    trigger_price_cents: 2098,
    headroom_from_last_pct: -2.19,
    headroom_from_prev_close_pct: 7.59,
    triggers_if_limit_up_today: true,
    risk_level: 'Triggered',
    industry_l3: '地面兵装',
    reasons: ['兵装重组', '军工信息化'],
  },
  {
    code: '830799',
    name: '艾融软件',
    board: 'Bse30',
    is_st: false,
    last_cents: 4280,
    change_pct: 18.23,
    continuous_boards: 2,
    dev_10d_pct: 135.2,
    threshold_10d_pct: 150.0,
    dev_30d_pct: 174.0,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 2,
    abnormal_count_limit: 3,
    bottleneck_rule: '北证10日+150%偏离',
    trigger_price_cents: 4549,
    headroom_from_last_pct: 6.29,
    headroom_from_prev_close_pct: 25.66,
    triggers_if_limit_up_today: true,
    risk_level: 'LimitUpTriggers',
    industry_l3: '垂直应用软件',
    reasons: ['北证30cm弹性龙头', '鸿蒙金融'],
  },
  {
    code: '002265',
    name: '建设工业',
    board: 'Main10',
    is_st: false,
    last_cents: 1793,
    change_pct: 10.0,
    continuous_boards: 3,
    dev_10d_pct: 84.5,
    threshold_10d_pct: 100.0,
    dev_30d_pct: 118.2,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 2,
    abnormal_count_limit: 4,
    bottleneck_rule: '10日偏离+100%红线',
    trigger_price_cents: 1943,
    headroom_from_last_pct: 8.37,
    headroom_from_prev_close_pct: 19.2,
    triggers_if_limit_up_today: false,
    risk_level: 'Approaching',
    industry_l3: '地面兵装',
    reasons: ['兵装重组', '汽车零部件'],
  },
  {
    code: '300414',
    name: '中光防雷',
    board: 'ChiNext20',
    is_st: false,
    last_cents: 1384,
    change_pct: 20.03,
    continuous_boards: 2,
    dev_10d_pct: 79.4,
    threshold_10d_pct: 100.0,
    dev_30d_pct: 95.1,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 2,
    abnormal_count_limit: 3,
    bottleneck_rule: '10日3次同向异动',
    trigger_price_cents: 1543,
    headroom_from_last_pct: 11.49,
    headroom_from_prev_close_pct: 33.82,
    triggers_if_limit_up_today: false,
    risk_level: 'Approaching',
    industry_l3: '军工电子',
    reasons: ['兵装重组', '20cm弹性龙头', '雷电防护'],
  },
  {
    code: '002208',
    name: '合肥城建',
    board: 'Main10',
    is_st: false,
    last_cents: 968,
    change_pct: 10.0,
    continuous_boards: 2,
    dev_10d_pct: 48.2,
    threshold_10d_pct: 100.0,
    dev_30d_pct: 66.8,
    threshold_30d_pct: 200.0,
    abnormal_count_10d: 1,
    abnormal_count_limit: 4,
    bottleneck_rule: '10日偏离+100%红线',
    trigger_price_cents: 1306,
    headroom_from_last_pct: 34.92,
    headroom_from_prev_close_pct: 48.41,
    triggers_if_limit_up_today: false,
    risk_level: 'Safe',
    industry_l3: '住宅开发',
    reasons: ['间接投资长鑫科技', '合肥国资'],
  },
];

export function createMockRadarFrame(
  timeStr = '10:18:42',
  tradingDate = '2026-12-01',
  seq = 1042,
): RadarFrame {
  const tsMs = 1796091522000;
  return {
    seq,
    ts_ms: tsMs,
    trading_date: tradingDate,
    time_str: timeStr,
    session_phase: '连续竞价·上午',
    source_badge: {
      CloudConnected: { latency_ms: 14, node_name: 'cn-shanghai-ecs01' },
    },
    sentiment: {
      cycle_phase: 'Fermentation',
      est_turnover_diff_pct: 14.8,
      limit_up_count: 68,
      broken_board_count: 14,
      broken_rate_pct: 17.1,
      limit_down_count: 3,
      prev_zt_premium_pct: 2.86,
      prev_continuous_premium_pct: 4.15,
      promotion_rate_pct: 38.5,
      max_space_height: 5,
      space_dragon_name: '中光学',
      defensive_seesaw_warning: false,
    },
    alerts: [
      {
        id: 'alrt-1',
        ts_ms: tsMs - 2000,
        time_str: '10:18:40',
        code: '000668',
        name: '荣丰控股',
        prev_seal_yuan: 68_000_000,
        curr_seal_yuan: 29_500_000,
        drop_pct: 56.6,
        message: '买一封单3秒撤单56.6%（0.68亿 -> 0.30亿），警惕炸板',
      },
      {
        id: 'alrt-2',
        ts_ms: tsMs - 14000,
        time_str: '10:18:28',
        code: '000670',
        name: '盈方微',
        prev_seal_yuan: 112_000_000,
        curr_seal_yuan: 61_000_000,
        drop_pct: 45.5,
        message: '买一封单3秒衰减45.5%（1.12亿 -> 0.61亿）',
      },
    ],
    velocity_col: {
      industries_l3: [
        {
          dimension_key: '地面兵装',
          hit_count: 6,
          dragon_code: '601606',
          dragon_name: '长城军工',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 94.2,
          is_noise: false,
        },
        {
          dimension_key: '集成电路封测',
          hit_count: 5,
          dragon_code: '002156',
          dragon_name: '通富微电',
          dragon_change_pct: 8.64,
          lifecycle: 'Ignition',
          lifecycle_score: 86.5,
          is_noise: false,
        },
        {
          dimension_key: '光学元件',
          hit_count: 4,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 82.0,
          is_noise: false,
        },
        {
          dimension_key: '火力发电',
          hit_count: 3,
          dragon_code: '000539',
          dragon_name: '粤电力A',
          dragon_change_pct: -6.42,
          lifecycle: 'Retreat',
          lifecycle_score: 21.0,
          is_noise: false,
        },
      ],
      concepts: [
        {
          dimension_key: '军工信息化',
          hit_count: 9,
          dragon_code: '300414',
          dragon_name: '中光防雷',
          dragon_change_pct: 20.03,
          lifecycle: 'Dominance',
          lifecycle_score: 92.0,
          is_noise: false,
        },
        {
          dimension_key: '存储芯片',
          hit_count: 7,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 84.3,
          is_noise: false,
        },
        {
          dimension_key: '智能眼镜',
          hit_count: 4,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 76.1,
          is_noise: false,
        },
      ],
      dark_themes_plus: [
        {
          dimension_key: '兵装重组',
          hit_count: 8,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 96.4,
          is_noise: false,
        },
        {
          dimension_key: '间接投资长鑫科技',
          hit_count: 5,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 88.2,
          is_noise: false,
        },
      ],
      regions: [
        {
          dimension_key: '安徽·合肥',
          hit_count: 5,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 81.0,
          is_noise: false,
        },
        {
          dimension_key: '重庆',
          hit_count: 4,
          dragon_code: '002265',
          dragon_name: '建设工业',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 74.5,
          is_noise: false,
        },
      ],
      ngrams_2: [
        {
          dimension_key: '中光',
          hit_count: 3,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 90.0,
          is_noise: false,
        },
        {
          dimension_key: '建设',
          hit_count: 3,
          dragon_code: '002265',
          dragon_name: '建设工业',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 78.0,
          is_noise: false,
        },
        {
          dimension_key: '股份',
          hit_count: 14,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 5.42,
          lifecycle: 'Neutral',
          lifecycle_score: 12.0,
          is_noise: true,
        },
      ],
      ngrams_1: [
        {
          dimension_key: '光',
          hit_count: 6,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 87.0,
          is_noise: false,
        },
        {
          dimension_key: '股',
          hit_count: 18,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 5.42,
          lifecycle: 'Neutral',
          lifecycle_score: 10.0,
          is_noise: true,
        },
        {
          dimension_key: '份',
          hit_count: 18,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 5.42,
          lifecycle: 'Neutral',
          lifecycle_score: 9.0,
          is_noise: true,
        },
      ],
    },
    velocity_stocks: [
      {
        code: '300414',
        name: '中光防雷',
        board: 'ChiNext20',
        is_st: false,
        last_cents: 1384,
        change_pct: 20.03,
        velocity_10s_pct: 2.45,
        velocity_30s_pct: 5.18,
        velocity_1m_pct: 7.42,
        velocity_3m_pct: 11.86,
        window_amount_yuan: 142_000_000,
        turnover_yuan: 864_000_000,
        industry_l3: '军工电子',
        concepts: ['兵装重组', '军工信息化', '雷电防护'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化', '雷电防护'],
          ['兵装重组', '20cm弹性龙头'],
        ),
        province: '四川',
        city: '成都',
        highlight_reasons: ['兵装重组', '20cm弹性龙头'],
        gene: {
          dragon_lead_count_90d: 4,
          seal_win_rate_pct: 84.0,
          next_day_premium_avg_pct: 4.8,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        code: '688237',
        name: '超卓航科',
        board: 'Star20',
        is_st: false,
        last_cents: 3648,
        change_pct: 15.62,
        velocity_10s_pct: 1.94,
        velocity_30s_pct: 4.12,
        velocity_1m_pct: 6.28,
        velocity_3m_pct: 8.95,
        window_amount_yuan: 98_500_000,
        turnover_yuan: 612_000_000,
        industry_l3: '航空装备',
        concepts: ['军工信息化', '冷喷涂增材', '大飞机'],
        lead_concepts: makeConceptTags(
          ['军工信息化', '冷喷涂增材', '大飞机'],
          ['兵装重组', '20cm弹性龙头'],
        ),
        province: '湖北',
        city: '襄阳',
        highlight_reasons: ['兵装重组', '20cm弹性龙头'],
        gene: {
          dragon_lead_count_90d: 2,
          seal_win_rate_pct: 72.0,
          next_day_premium_avg_pct: 2.9,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        code: '002156',
        name: '通富微电',
        board: 'Main10',
        is_st: false,
        last_cents: 3182,
        change_pct: 8.64,
        velocity_10s_pct: 1.38,
        velocity_30s_pct: 2.94,
        velocity_1m_pct: 4.85,
        velocity_3m_pct: 6.42,
        window_amount_yuan: 215_000_000,
        turnover_yuan: 3_280_000_000,
        industry_l3: '集成电路封测',
        concepts: ['存储芯片', '间接投资长鑫科技', '先进封装'],
        lead_concepts: makeConceptTags(
          ['存储芯片', '间接投资长鑫科技', '先进封装'],
          ['间接投资长鑫科技', '容量中军'],
        ),
        province: '江苏',
        city: '南通',
        highlight_reasons: ['间接投资长鑫科技', '容量中军'],
        gene: {
          dragon_lead_count_90d: 5,
          seal_win_rate_pct: 78.0,
          next_day_premium_avg_pct: 3.1,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        code: '603726',
        name: '朗迪集团',
        board: 'Main10',
        is_st: false,
        last_cents: 1854,
        change_pct: 9.96,
        velocity_10s_pct: 1.12,
        velocity_30s_pct: 2.65,
        velocity_1m_pct: 4.32,
        velocity_3m_pct: 5.9,
        window_amount_yuan: 46_800_000,
        turnover_yuan: 495_000_000,
        industry_l3: '家电零部件',
        concepts: ['间接投资长鑫科技', '存储芯片', '算力液冷'],
        lead_concepts: makeConceptTags(
          ['间接投资长鑫科技', '存储芯片', '算力液冷'],
          ['间接投资长鑫科技', '首板放量'],
        ),
        province: '浙江',
        city: '宁波',
        highlight_reasons: ['间接投资长鑫科技', '首板放量'],
        gene: {
          dragon_lead_count_90d: 1,
          seal_win_rate_pct: 66.7,
          next_day_premium_avg_pct: 1.4,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        code: '000670',
        name: '盈方微',
        board: 'Main10',
        is_st: false,
        last_cents: 765,
        change_pct: 8.2,
        velocity_10s_pct: 0.92,
        velocity_30s_pct: 2.15,
        velocity_1m_pct: 3.84,
        velocity_3m_pct: 5.1,
        window_amount_yuan: 38_200_000,
        turnover_yuan: 720_000_000,
        industry_l3: '集成电路封测',
        concepts: ['存储芯片', '电子元器件分销'],
        lead_concepts: makeConceptTags(
          ['存储芯片', '电子元器件分销'],
          ['存储芯片', '回封分歧'],
        ),
        province: '湖北',
        city: '荆州',
        highlight_reasons: ['存储芯片', '回封分歧'],
        gene: {
          dragon_lead_count_90d: 0,
          seal_win_rate_pct: 41.0,
          next_day_premium_avg_pct: -2.4,
          is_frequent_breaker: true,
          is_negative_premium_trap: true,
          severe_abnormal_warning: false,
        },
      },
      {
        code: '002189',
        name: '中光学',
        board: 'Main10',
        is_st: false,
        last_cents: 2486,
        change_pct: 10.0,
        velocity_10s_pct: 0.85,
        velocity_30s_pct: 1.98,
        velocity_1m_pct: 3.45,
        velocity_3m_pct: 6.2,
        window_amount_yuan: 64_500_000,
        turnover_yuan: 1_180_000_000,
        industry_l3: '光学元件',
        concepts: ['兵装重组', '智能眼镜', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '智能眼镜', '军工信息化'],
          ['兵装重组', '汽车光电'],
        ),
        province: '河南',
        city: '南阳',
        highlight_reasons: ['兵装重组', '汽车光电'],
        gene: {
          dragon_lead_count_90d: 6,
          seal_win_rate_pct: 91.2,
          next_day_premium_avg_pct: 5.4,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: true,
        },
      },
      {
        code: '600518',
        name: 'ST康美',
        board: 'Main10',
        is_st: true,
        last_cents: 242,
        change_pct: 9.95,
        velocity_10s_pct: 0.72,
        velocity_30s_pct: 1.68,
        velocity_1m_pct: 2.95,
        velocity_3m_pct: 4.12,
        window_amount_yuan: 12_400_000,
        turnover_yuan: 185_000_000,
        industry_l3: '中药',
        concepts: ['中医药', 'ST摘帽预期'],
        lead_concepts: makeConceptTags(
          ['中医药', 'ST摘帽预期'],
          ['ST风险警示'],
        ),
        province: '广东',
        city: '揭阳',
        highlight_reasons: ['ST风险警示'],
        gene: {
          dragon_lead_count_90d: 0,
          seal_win_rate_pct: 52.0,
          next_day_premium_avg_pct: -1.1,
          is_frequent_breaker: true,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
    ],
    seal_col: {
      industries_l3: [
        {
          dimension_key: '地面兵装',
          hit_count: 5,
          dragon_code: '601606',
          dragon_name: '长城军工',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 95.0,
          is_noise: false,
        },
        {
          dimension_key: '光学元件',
          hit_count: 3,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 91.5,
          is_noise: false,
        },
      ],
      concepts: [
        {
          dimension_key: '军工信息化',
          hit_count: 7,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 93.0,
          is_noise: false,
        },
      ],
      dark_themes_plus: [
        {
          dimension_key: '兵装重组',
          hit_count: 6,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 96.0,
          is_noise: false,
        },
      ],
      regions: [
        {
          dimension_key: '安徽·合肥',
          hit_count: 4,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 82.0,
          is_noise: false,
        },
      ],
      ngrams_2: [
        {
          dimension_key: '中光',
          hit_count: 3,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 90.2,
          is_noise: false,
        },
        {
          dimension_key: '建设',
          hit_count: 2,
          dragon_code: '002265',
          dragon_name: '建设工业',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 79.4,
          is_noise: false,
        },
        {
          dimension_key: '股份',
          hit_count: 11,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Neutral',
          lifecycle_score: 11.0,
          is_noise: true,
        },
      ],
      ngrams_1: [
        {
          dimension_key: '光',
          hit_count: 5,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 88.0,
          is_noise: false,
        },
        {
          dimension_key: '股',
          hit_count: 13,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Neutral',
          lifecycle_score: 9.0,
          is_noise: true,
        },
      ],
    },
    seal_stocks: [
      {
        code: '002189',
        name: '中光学',
        board: 'Main10',
        is_st: false,
        seal_amount_yuan: 468_000_000,
        seal_float_ratio_pct: 7.42,
        seal_turnover_ratio: 2.38,
        withdraw_3s_pct: -0.4,
        grade: 'GradeS',
        industry_l3: '光学元件',
        concepts: ['兵装重组', '智能眼镜', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '智能眼镜', '军工信息化'],
          ['兵装重组', '汽车光电'],
        ),
        province: '河南',
        city: '南阳',
        reasons: ['兵装重组', '汽车光电'],
      },
      {
        code: '601606',
        name: '长城军工',
        board: 'Main10',
        is_st: false,
        seal_amount_yuan: 342_000_000,
        seal_float_ratio_pct: 4.86,
        seal_turnover_ratio: 1.72,
        withdraw_3s_pct: -1.2,
        grade: 'GradeS',
        industry_l3: '地面兵装',
        concepts: ['兵装重组', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化'],
          ['兵装重组', '弹药总装'],
        ),
        province: '安徽',
        city: '合肥',
        reasons: ['兵装重组', '弹药总装'],
      },
      {
        code: '002265',
        name: '建设工业',
        board: 'Main10',
        is_st: false,
        seal_amount_yuan: 256_000_000,
        seal_float_ratio_pct: 3.94,
        seal_turnover_ratio: 1.45,
        withdraw_3s_pct: -2.1,
        grade: 'GradeA',
        industry_l3: '地面兵装',
        concepts: ['兵装重组', '汽车零部件'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '汽车零部件'],
          ['兵装重组', '兵器集团核心平台'],
        ),
        province: '重庆',
        city: '重庆',
        reasons: ['兵装重组', '兵器集团核心平台'],
      },
      {
        code: '002208',
        name: '合肥城建',
        board: 'Main10',
        is_st: false,
        seal_amount_yuan: 214_000_000,
        seal_float_ratio_pct: 3.12,
        seal_turnover_ratio: 1.18,
        withdraw_3s_pct: -4.5,
        grade: 'GradeA',
        industry_l3: '住宅开发',
        concepts: ['间接投资长鑫科技', '存储芯片', '合肥国资'],
        lead_concepts: makeConceptTags(
          ['间接投资长鑫科技', '存储芯片', '合肥国资'],
          ['间接投资长鑫科技', '合肥国资'],
        ),
        province: '安徽',
        city: '合肥',
        reasons: ['间接投资长鑫科技', '合肥国资'],
      },
      {
        code: '300414',
        name: '中光防雷',
        board: 'ChiNext20',
        is_st: false,
        seal_amount_yuan: 148_000_000,
        seal_float_ratio_pct: 3.35,
        seal_turnover_ratio: 0.94,
        withdraw_3s_pct: -3.2,
        grade: 'GradeA',
        industry_l3: '军工电子',
        concepts: ['兵装重组', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化'],
          ['兵装重组', '20cm弹性龙头'],
        ),
        province: '四川',
        city: '成都',
        reasons: ['兵装重组', '20cm弹性龙头'],
      },
      {
        code: '000668',
        name: '荣丰控股',
        board: 'Main10',
        is_st: false,
        seal_amount_yuan: 29_500_000,
        seal_float_ratio_pct: 1.14,
        seal_turnover_ratio: 0.21,
        withdraw_3s_pct: -56.6,
        grade: 'GradeC',
        industry_l3: '住宅开发',
        concepts: ['国企改革', '京津冀'],
        lead_concepts: makeConceptTags(
          ['国企改革', '京津冀'],
          ['2连板分歧', '重组预期'],
        ),
        province: '上海',
        city: '上海',
        reasons: ['2连板分歧', '重组预期'],
      },
    ],
    limit_up_col: {
      industries_l3: [
        {
          dimension_key: '地面兵装',
          hit_count: 5,
          dragon_code: '601606',
          dragon_name: '长城军工',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 95.5,
          is_noise: false,
        },
        {
          dimension_key: '光学元件',
          hit_count: 4,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 92.8,
          is_noise: false,
        },
        {
          dimension_key: '线缆部件',
          hit_count: 3,
          dragon_code: '002498',
          dragon_name: '汉缆股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 77.2,
          is_noise: false,
        },
      ],
      concepts: [
        {
          dimension_key: '军工信息化',
          hit_count: 8,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 94.0,
          is_noise: false,
        },
        {
          dimension_key: '存储芯片',
          hit_count: 6,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 85.4,
          is_noise: false,
        },
      ],
      dark_themes_plus: [
        {
          dimension_key: '兵装重组',
          hit_count: 8,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 97.2,
          is_noise: false,
        },
        {
          dimension_key: '间接投资长鑫科技',
          hit_count: 5,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 89.0,
          is_noise: false,
        },
        {
          dimension_key: '特种线缆出海',
          hit_count: 3,
          dragon_code: '002498',
          dragon_name: '汉缆股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 74.6,
          is_noise: false,
        },
      ],
      regions: [
        {
          dimension_key: '安徽·合肥',
          hit_count: 4,
          dragon_code: '002208',
          dragon_name: '合肥城建',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 83.0,
          is_noise: false,
        },
      ],
      ngrams_2: [
        {
          dimension_key: '中光',
          hit_count: 3,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 91.0,
          is_noise: false,
        },
        {
          dimension_key: '建设',
          hit_count: 2,
          dragon_code: '002265',
          dragon_name: '建设工业',
          dragon_change_pct: 10.0,
          lifecycle: 'Ignition',
          lifecycle_score: 78.5,
          is_noise: false,
        },
        {
          dimension_key: '股份',
          hit_count: 12,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Neutral',
          lifecycle_score: 10.0,
          is_noise: true,
        },
      ],
      ngrams_1: [
        {
          dimension_key: '缆',
          hit_count: 4,
          dragon_code: '002498',
          dragon_name: '汉缆股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Accumulation',
          lifecycle_score: 79.0,
          is_noise: false,
        },
        {
          dimension_key: '光',
          hit_count: 5,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 89.2,
          is_noise: false,
        },
        {
          dimension_key: '中',
          hit_count: 7,
          dragon_code: '002189',
          dragon_name: '中光学',
          dragon_change_pct: 10.0,
          lifecycle: 'Dominance',
          lifecycle_score: 86.0,
          is_noise: false,
        },
        {
          dimension_key: '股',
          hit_count: 15,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Neutral',
          lifecycle_score: 8.5,
          is_noise: true,
        },
        {
          dimension_key: '份',
          hit_count: 15,
          dragon_code: '002246',
          dragon_name: '北化股份',
          dragon_change_pct: 10.0,
          lifecycle: 'Neutral',
          lifecycle_score: 8.0,
          is_noise: true,
        },
      ],
    },
    limit_up_cards: [
      {
        seq_rank: 1,
        code: '002189',
        name: '中光学',
        board: 'Main10',
        is_st: false,
        dragon_role: 'SpaceDragon',
        continuous_boards: 5,
        first_seal_time: '09:25:00',
        last_seal_time: '09:25:00',
        open_count: 0,
        price_cents: 2486,
        float_mkt_cap_yi: 63.1,
        seal_amount_yuan: 468_000_000,
        seal_float_ratio_pct: 7.42,
        grade: 'GradeS',
        industry_l3: '光学元件',
        concepts: ['兵装重组', '智能眼镜', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '智能眼镜', '军工信息化'],
          ['兵装重组', '汽车光电', '智能眼镜'],
        ),
        province: '河南',
        city: '南阳',
        reasons: ['兵装重组', '汽车光电', '智能眼镜'],
        reason_detail: '中国兵器装备集团旗下光学资产整合预期；AR/AI智能眼镜棱镜与车载HUD光学元件放量',
        gene: {
          dragon_lead_count_90d: 6,
          seal_win_rate_pct: 91.2,
          next_day_premium_avg_pct: 5.4,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: true,
        },
      },
      {
        seq_rank: 2,
        code: '601606',
        name: '长城军工',
        board: 'Main10',
        is_st: false,
        dragon_role: 'CutoffDragon',
        continuous_boards: 4,
        first_seal_time: '09:31:12',
        last_seal_time: '09:34:05',
        open_count: 1,
        price_cents: 2145,
        float_mkt_cap_yi: 70.4,
        seal_amount_yuan: 342_000_000,
        seal_float_ratio_pct: 4.86,
        grade: 'GradeS',
        industry_l3: '地面兵装',
        concepts: ['兵装重组', '军工信息化'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化'],
          ['兵装重组', '弹药总装'],
        ),
        province: '安徽',
        city: '合肥',
        reasons: ['兵装重组', '弹药总装'],
        reason_detail: '兵装集团地面军工与智能弹药核心上市平台，央企专业化整合提速',
        gene: {
          dragon_lead_count_90d: 4,
          seal_win_rate_pct: 86.0,
          next_day_premium_avg_pct: 4.1,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: true,
        },
      },
      {
        seq_rank: 3,
        code: '002265',
        name: '建设工业',
        board: 'Main10',
        is_st: false,
        dragon_role: 'IntradayDragon',
        continuous_boards: 3,
        first_seal_time: '09:32:44',
        last_seal_time: '09:32:44',
        open_count: 0,
        price_cents: 1793,
        float_mkt_cap_yi: 64.9,
        seal_amount_yuan: 256_000_000,
        seal_float_ratio_pct: 3.94,
        grade: 'GradeA',
        industry_l3: '地面兵装',
        concepts: ['兵装重组', '汽车零部件'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '汽车零部件'],
          ['兵装重组', '兵器集团核心平台'],
        ),
        province: '重庆',
        city: '重庆',
        reasons: ['兵装重组', '兵器集团核心平台'],
        reason_detail: '兵器装备集团重点军工特品与汽车底盘零部件整合平台',
        gene: {
          dragon_lead_count_90d: 3,
          seal_win_rate_pct: 80.5,
          next_day_premium_avg_pct: 3.4,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        seq_rank: 4,
        code: '300414',
        name: '中光防雷',
        board: 'ChiNext20',
        is_st: false,
        dragon_role: 'ElasticDragon20',
        continuous_boards: 2,
        first_seal_time: '09:41:18',
        last_seal_time: '09:41:18',
        open_count: 0,
        price_cents: 1384,
        float_mkt_cap_yi: 44.2,
        seal_amount_yuan: 148_000_000,
        seal_float_ratio_pct: 3.35,
        grade: 'GradeA',
        industry_l3: '军工电子',
        concepts: ['兵装重组', '军工信息化', '雷电防护'],
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化', '雷电防护'],
          ['兵装重组', '20cm弹性龙头'],
        ),
        province: '四川',
        city: '成都',
        reasons: ['兵装重组', '20cm弹性龙头'],
        reason_detail: '军工电磁防护及低空防雷配套，板块20cm弹性套利标杆',
        gene: {
          dragon_lead_count_90d: 4,
          seal_win_rate_pct: 84.0,
          next_day_premium_avg_pct: 4.8,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        seq_rank: 5,
        code: '002208',
        name: '合肥城建',
        board: 'Main10',
        is_st: false,
        dragon_role: 'IntradayDragon',
        continuous_boards: 2,
        first_seal_time: '09:35:08',
        last_seal_time: '09:35:08',
        open_count: 0,
        price_cents: 968,
        float_mkt_cap_yi: 68.5,
        seal_amount_yuan: 214_000_000,
        seal_float_ratio_pct: 3.12,
        grade: 'GradeA',
        industry_l3: '住宅开发',
        concepts: ['间接投资长鑫科技', '存储芯片', '合肥国资'],
        lead_concepts: makeConceptTags(
          ['间接投资长鑫科技', '存储芯片', '合肥国资'],
          ['间接投资长鑫科技', '合肥国资'],
        ),
        province: '安徽',
        city: '合肥',
        reasons: ['间接投资长鑫科技', '合肥国资'],
        reason_detail: '参股长鑫科技关联基金；合肥国资委旗下半导体产业链投资映射标的',
        gene: {
          dragon_lead_count_90d: 3,
          seal_win_rate_pct: 79.0,
          next_day_premium_avg_pct: 2.7,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        seq_rank: 6,
        code: '000668',
        name: '荣丰控股',
        board: 'Main10',
        is_st: false,
        dragon_role: 'Follower',
        continuous_boards: 2,
        first_seal_time: '09:47:20',
        last_seal_time: '10:08:11',
        open_count: 2,
        price_cents: 1124,
        float_mkt_cap_yi: 25.8,
        seal_amount_yuan: 29_500_000,
        seal_float_ratio_pct: 1.14,
        grade: 'GradeC',
        industry_l3: '住宅开发',
        concepts: ['国企改革', '京津冀'],
        lead_concepts: makeConceptTags(
          ['国企改革', '京津冀'],
          ['国企改革', '2连板换手'],
        ),
        province: '上海',
        city: '上海',
        reasons: ['国企改革', '2连板换手'],
        reason_detail: '',
        gene: {
          dragon_lead_count_90d: 1,
          seal_win_rate_pct: 55.0,
          next_day_premium_avg_pct: -0.6,
          is_frequent_breaker: true,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
      {
        seq_rank: 7,
        code: '603726',
        name: '朗迪集团',
        board: 'Main10',
        is_st: false,
        dragon_role: 'Follower',
        continuous_boards: 1,
        first_seal_time: '09:56:04',
        last_seal_time: '09:56:04',
        open_count: 0,
        price_cents: 1854,
        float_mkt_cap_yi: 34.4,
        seal_amount_yuan: 88_000_000,
        seal_float_ratio_pct: 2.56,
        grade: 'GradeB',
        industry_l3: '家电零部件',
        concepts: ['间接投资长鑫科技', '存储芯片'],
        lead_concepts: makeConceptTags(
          ['间接投资长鑫科技', '存储芯片'],
          ['间接投资长鑫科技', '存储芯片'],
        ),
        province: '浙江',
        city: '宁波',
        reasons: ['间接投资长鑫科技', '存储芯片'],
        reason_detail: '通过产业基金间接参股长鑫存储，叠加数据中心液冷风机配套',
        gene: {
          dragon_lead_count_90d: 1,
          seal_win_rate_pct: 66.7,
          next_day_premium_avg_pct: 1.4,
          is_frequent_breaker: false,
          is_negative_premium_trap: false,
          severe_abnormal_warning: false,
        },
      },
    ],
    elastic_pairs: [
      {
        theme_name: '兵装重组',
        main_board_sealed_count: 6,
        main_dragon_code: '002189',
        main_dragon_name: '中光学',
        elastic_dragon_code: '300414',
        elastic_dragon_name: '中光防雷',
        elastic_board: 'ChiNext20',
        elastic_change_pct: 20.03,
        elastic_velocity_1m_pct: 7.42,
      },
      {
        theme_name: '军工信息化',
        main_board_sealed_count: 5,
        main_dragon_code: '601606',
        main_dragon_name: '长城军工',
        elastic_dragon_code: '688237',
        elastic_dragon_name: '超卓航科',
        elastic_board: 'Star20',
        elastic_change_pct: 15.62,
        elastic_velocity_1m_pct: 6.28,
      },
      {
        theme_name: '间接投资长鑫科技',
        main_board_sealed_count: 4,
        main_dragon_code: '002208',
        main_dragon_name: '合肥城建',
        elastic_dragon_code: '830799',
        elastic_dragon_name: '艾融软件',
        elastic_board: 'Bse30',
        elastic_change_pct: 18.23,
        elastic_velocity_1m_pct: 5.14,
      },
    ],
    auction_rows: [
      {
        code: '002189',
        name: '中光学',
        board: 'Main10',
        is_st: false,
        industry_l3: '光学元件',
        lead_concepts: makeConceptTags(
          ['兵装重组', '智能眼镜', '军工信息化'],
          ['兵装重组', '汽车光电', '智能眼镜'],
        ),
        match_price_cents: 2486,
        open_change_pct: 10.0,
        matched_yuan: 98_500_000,
        unmatched_bid_yuan: 412_000_000,
        unmatched_ask_yuan: 0,
        retention_after_0920_pct: 98.4,
        signal_tag: '竞价抢筹',
      },
      {
        code: '601606',
        name: '长城军工',
        board: 'Main10',
        is_st: false,
        industry_l3: '地面兵装',
        lead_concepts: makeConceptTags(
          ['兵装重组', '军工信息化'],
          ['兵装重组', '弹药总装'],
        ),
        match_price_cents: 2075,
        open_change_pct: 6.41,
        matched_yuan: 145_000_000,
        unmatched_bid_yuan: 86_000_000,
        unmatched_ask_yuan: 0,
        retention_after_0920_pct: 91.2,
        signal_tag: '弱转强',
      },
      {
        code: '002208',
        name: '合肥城建',
        board: 'Main10',
        is_st: false,
        industry_l3: '住宅开发',
        lead_concepts: makeConceptTags(
          ['间接投资长鑫科技', '存储芯片', '合肥国资'],
          ['间接投资长鑫科技', '合肥国资'],
        ),
        match_price_cents: 942,
        open_change_pct: 7.05,
        matched_yuan: 88_200_000,
        unmatched_bid_yuan: 54_000_000,
        unmatched_ask_yuan: 0,
        retention_after_0920_pct: 89.6,
        signal_tag: '竞价抢筹',
      },
      {
        code: '000539',
        name: '粤电力A',
        board: 'Main10',
        is_st: false,
        industry_l3: '火力发电',
        lead_concepts: makeConceptTags(
          ['虚拟电厂', '绿色电力', '国企改革'],
          [],
        ),
        match_price_cents: 472,
        open_change_pct: -8.17,
        matched_yuan: 76_400_000,
        unmatched_bid_yuan: 0,
        unmatched_ask_yuan: 118_000_000,
        retention_after_0920_pct: 32.5,
        signal_tag: '核按钮',
      },
      {
        code: '600396',
        name: '华电辽能',
        board: 'Main10',
        is_st: false,
        industry_l3: '火力发电',
        lead_concepts: makeConceptTags(
          ['东北振兴', '绿色电力', '国企改革'],
          [],
        ),
        match_price_cents: 321,
        open_change_pct: -7.49,
        matched_yuan: 42_000_000,
        unmatched_bid_yuan: 0,
        unmatched_ask_yuan: 69_000_000,
        retention_after_0920_pct: 28.0,
        signal_tag: '核按钮',
      },
    ],
    board_ladder: [
      {
        board_height: 5,
        promotion_rate_pct: 100.0,
        stocks: [],
      },
      {
        board_height: 4,
        promotion_rate_pct: 50.0,
        stocks: [],
      },
      {
        board_height: 3,
        promotion_rate_pct: 33.3,
        stocks: [],
      },
      {
        board_height: 2,
        promotion_rate_pct: 42.9,
        stocks: [],
      },
      {
        board_height: 1,
        promotion_rate_pct: 24.0,
        stocks: [],
      },
    ],
    mini_hud: {
      sealed_pool: [
        {
          code: '002189',
          name: '中光学',
          industry_short: '光学',
          board: 'Main10',
          is_st: false,
          change_pct: 10.0,
          tag: '5板·S',
        },
        {
          code: '601606',
          name: '长城军工',
          industry_short: '兵装',
          board: 'Main10',
          is_st: false,
          change_pct: 10.0,
          tag: '4板·S',
        },
        {
          code: '002265',
          name: '建设工业',
          industry_short: '兵装',
          board: 'Main10',
          is_st: false,
          change_pct: 10.0,
          tag: '3板·A',
        },
        {
          code: '300414',
          name: '中光防雷',
          industry_short: '军电',
          board: 'ChiNext20',
          is_st: false,
          change_pct: 20.03,
          tag: '20cm·2板',
        },
        {
          code: '002208',
          name: '合肥城建',
          industry_short: '长鑫',
          board: 'Main10',
          is_st: false,
          change_pct: 10.0,
          tag: '2板·A',
        },
      ],
      broken_pool: [
        {
          code: '000670',
          name: '盈方微',
          industry_short: '封测',
          board: 'Main10',
          is_st: false,
          change_pct: 8.2,
          tag: '炸板·排雷',
        },
        {
          code: '000668',
          name: '荣丰控股',
          industry_short: '地产',
          board: 'Main10',
          is_st: false,
          change_pct: 7.45,
          tag: '撤单56%',
        },
        {
          code: '002246',
          name: '北化股份',
          industry_short: '军工',
          board: 'Main10',
          is_st: false,
          change_pct: 5.42,
          tag: '回落',
        },
      ],
      retreat_pool: [
        {
          code: '000539',
          name: '粤电力A',
          industry_short: '火电',
          board: 'Main10',
          is_st: false,
          change_pct: -6.42,
          tag: '断板退潮',
        },
        {
          code: '600396',
          name: '华电辽能',
          industry_short: '电力',
          board: 'Main10',
          is_st: false,
          change_pct: -7.85,
          tag: '核按钮',
        },
        {
          code: '600868',
          name: '梅雁吉祥',
          industry_short: '水电',
          board: 'Main10',
          is_st: false,
          change_pct: -5.12,
          tag: '断板',
        },
      ],
    },
    telegraphs: [
      {
        id: 'tel-101',
        ts_ms: tsMs - 30000,
        time_str: '10:18:12',
        title: '兵装集团旗下专业化整合提速，光电与地面装备资产注入预期升温',
        content:
          '相关部门披露军工央企资产证券化路线图，兵装系核心上市平台协同整合进入关键窗口期。',
        is_red_alert: true,
        source: '财联社',
        matched_themes: ['兵装重组', '军工信息化'],
        matched_dragons: [
          ['002189', '中光学', 10.0],
          ['601606', '长城军工', 10.0],
          ['300414', '中光防雷', 20.03],
        ],
      },
      {
        id: 'tel-102',
        ts_ms: tsMs - 180000,
        time_str: '10:15:40',
        title: '长鑫存储新一代 LPDDR5X 产能爬坡超预期，合肥产业链关注度攀升',
        content:
          '产业链调研显示国产 DRAM 良率持续提升，间接持股与封测配套企业迎来增量订单。',
        is_red_alert: true,
        source: '财联社',
        matched_themes: ['间接投资长鑫科技', '存储芯片'],
        matched_dragons: [
          ['002208', '合肥城建', 10.0],
          ['002156', '通富微电', 8.64],
          ['603726', '朗迪集团', 9.96],
        ],
      },
      {
        id: 'tel-103',
        ts_ms: tsMs - 420000,
        time_str: '10:11:05',
        title: '国网新一轮特高压与海风柔性直流海缆招标公示',
        content:
          '多家头部海缆及特种线缆企业入围标段，交付周期排至明年二季度。',
        is_red_alert: false,
        source: '东方财富',
        matched_themes: ['特种线缆出海', '线缆部件'],
        matched_dragons: [['002498', '汉缆股份', 10.0]],
      },
    ],
    regulatory_watch: MOCK_REGULATORY_WATCH,
  };
}

// Populate board_ladder tiers from limit_up_cards cleanly
export function buildPopulatedMockFrame(
  timeStr = '10:18:42',
  tradingDate = '2026-12-01',
  seq = 1042,
): RadarFrame {
  const frame = createMockRadarFrame(timeStr, tradingDate, seq);
  for (const tier of frame.board_ladder) {
    tier.stocks = frame.limit_up_cards.filter(
      (c) => c.continuous_boards === tier.board_height,
    );
  }
  return frame;
}

export function buildMockInspectorDetail(
  code: string,
  frame: RadarFrame,
): StockInspectorDetail {
  const card = frame.limit_up_cards.find((c) => c.code === code);
  const vel = frame.velocity_stocks.find((v) => v.code === code);
  const seal = frame.seal_stocks.find((s) => s.code === code);
  const auc = frame.auction_rows.find((a) => a.code === code);
  const reg = frame.regulatory_watch.find((r) => r.code === code) ?? null;

  const name = card?.name ?? vel?.name ?? seal?.name ?? auc?.name ?? reg?.name ?? '中光学';
  const board = card?.board ?? vel?.board ?? seal?.board ?? auc?.board ?? reg?.board ?? 'Main10';
  const is_st = card?.is_st ?? vel?.is_st ?? seal?.is_st ?? auc?.is_st ?? reg?.is_st ?? false;
  const last_cents =
    card?.price_cents ?? vel?.last_cents ?? auc?.match_price_cents ?? reg?.last_cents ?? 2486;
  const change_pct = vel?.change_pct ?? auc?.open_change_pct ?? reg?.change_pct ?? 10.0;
  const float_mkt_cap_yi = card?.float_mkt_cap_yi ?? 58.4;
  const industry_l3 =
    card?.industry_l3 ?? vel?.industry_l3 ?? seal?.industry_l3 ?? auc?.industry_l3 ?? reg?.industry_l3 ?? '光学元件';
  const province_city = card
    ? `${card.province}·${card.city}`
    : vel
      ? `${vel.province}·${vel.city}`
      : seal
        ? `${seal.province}·${seal.city}`
        : '河南·南阳';
  const reasons =
    card?.reasons ?? vel?.highlight_reasons ?? seal?.reasons ?? reg?.reasons ?? ['兵装重组'];
  const baseConcepts =
    card?.concepts ?? vel?.concepts ?? seal?.concepts ?? ['军工信息化', '兵装重组'];
  const expandedConcepts =
    code === '002189'
      ? Array.from(
          new Set([
            ...baseConcepts,
            '汽车光电',
            '央企改革',
            '机器视觉',
            '商业航天',
            'ARVR',
            '华为概念',
            '低空经济',
            '国企改革',
            '无人驾驶',
            '汽车零部件',
            '先进封装',
          ]),
        )
      : baseConcepts;
  const concepts = expandedConcepts;
  const concept_tags = makeConceptTags(expandedConcepts, reasons, 24);
  const gene = card?.gene ??
    vel?.gene ?? {
      dragon_lead_count_90d: 4,
      seal_win_rate_pct: 84.0,
      next_day_premium_avg_pct: 3.8,
      is_frequent_breaker: false,
      is_negative_premium_trap: false,
      severe_abnormal_warning: reg?.risk_level === 'Triggered' || reg?.risk_level === 'LimitUpTriggers',
    };

  const baseOpen = Math.round(last_cents / (1 + Math.max(change_pct, -9) / 100));
  const points: IntradayPoint[] = [];
  const minutes = [
    '09:30',
    '09:35',
    '09:40',
    '09:45',
    '09:50',
    '09:55',
    '10:00',
    '10:05',
    '10:10',
    '10:15',
    '10:18',
  ];
  minutes.forEach((m, idx) => {
    const progress = idx / (minutes.length - 1);
    const wave = Math.sin(idx * 0.85) * 0.012;
    const price = Math.round(
      baseOpen + (last_cents - baseOpen) * Math.min(1, progress * 1.12 + wave),
    );
    const vwap = Math.round(baseOpen + (price - baseOpen) * 0.68);
    points.push({
      minute_hhmm: m,
      price_cents: idx === minutes.length - 1 ? last_cents : price,
      vwap_cents: vwap,
      vol_lots: 12000 + idx * 4800,
    });
  });

  const isSealed = change_pct >= 9.9;
  const bidPrices: [number, number, number, number, number] = [
    last_cents,
    Math.max(1, last_cents - 1),
    Math.max(1, last_cents - 2),
    Math.max(1, last_cents - 3),
    Math.max(1, last_cents - 4),
  ];
  const askPrices: [number, number, number, number, number] = isSealed
    ? [0, 0, 0, 0, 0]
    : [
        last_cents + 1,
        last_cents + 2,
        last_cents + 3,
        last_cents + 4,
        last_cents + 5,
      ];

  return {
    code,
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
    book: {
      bid_prices_cents: bidPrices,
      bid_vols_lots: isSealed
        ? [188240, 26400, 14100, 9800, 6200]
        : [14200, 9600, 8100, 6400, 5300],
      ask_prices_cents: askPrices,
      ask_vols_lots: isSealed ? [0, 0, 0, 0, 0] : [8400, 7200, 6500, 5100, 4800],
    },
    gene,
    points,
    regulatory_headroom: reg,
  };
}

export function createInitialMockAdminOverview(): AdminOverview {
  return {
    cpu_usage_pct: 12.4,
    mem_used_mb: 318,
    mem_total_mb: 2048,
    disk_free_gb: 34.6,
    uptime_secs: 412_980,
    session_phase: '连续竞价·上午',
    engine_work_mode: 'Auto',
    telegraph_enabled: true,
    sessions: [
      {
        session_id: 'sess-sh-01',
        username: 'admin',
        device_name: 'MacBook-Pro-M4',
        remote_ip: '116.228.42.19',
        connected_at_ms: 1796088600000,
        latency_ms: 14,
      },
      {
        session_id: 'sess-win-02',
        username: 'admin',
        device_name: 'Desk-Win11-TDX',
        remote_ip: '116.228.42.88',
        connected_at_ms: 1796089200000,
        latency_ms: 19,
      },
    ],
    providers: [
      {
        provider_id: 'tdx-sh-01',
        category: 'quote',
        name: '通达信上海主站 TCP',
        enabled: true,
        is_active_primary: true,
        healthy: true,
        latency_ms: 18,
        error_count: 0,
        last_ok_time: '10:18:42',
      },
      {
        provider_id: 'tdx-sz-02',
        category: 'quote',
        name: '通达信深圳双线 TCP',
        enabled: true,
        is_active_primary: false,
        healthy: true,
        latency_ms: 26,
        error_count: 1,
        last_ok_time: '10:18:41',
      },
      {
        provider_id: 'em-http-01',
        category: 'quote',
        name: '东方财富极速 HTTP',
        enabled: true,
        is_active_primary: false,
        healthy: true,
        latency_ms: 41,
        error_count: 0,
        last_ok_time: '10:18:40',
      },
      {
        provider_id: 'sina-http-01',
        category: 'quote',
        name: '新浪财经 HTTP 兜底',
        enabled: true,
        is_active_primary: false,
        healthy: true,
        latency_ms: 54,
        error_count: 2,
        last_ok_time: '10:18:39',
      },
    ],
    dict_status: {
      last_sync_date: '2026-12-01',
      last_sync_time: '08:50:12',
      stock_count: 5384,
      industry_l3_count: 347,
      concept_count: 428,
      ths_cookie_configured: true,
      ths_cookie_valid: true,
      ths_concept_stock_count: 5128,
      ths_concept_last_sync: '2026-12-01 08:52:04',
    },
    replay_days: [
      {
        trading_date: '2026-12-01',
        frame_count: 3420,
        compressed_bytes: 18_450_000,
      },
      {
        trading_date: '2026-11-30',
        frame_count: 9600,
        compressed_bytes: 49_820_000,
      },
      {
        trading_date: '2026-11-27',
        frame_count: 9580,
        compressed_bytes: 47_110_000,
      },
    ],
    strategy: {
      stopwords: [
        '股份',
        '科技',
        '控股',
        '集团',
        '有限',
        '中国',
        '国际',
        '发展',
        '实业',
        '投资',
      ],
      holiday_dates: ['2026-10-01', '2026-10-02', '2026-10-05'],
      seal_drop_ratio_threshold: 0.4,
      seal_min_safe_yuan: 20_000_000,
      filter_st_default: true,
      velocity_window_secs: 60,
      replay_retention_days: 30,
    },
    recent_logs: [
      {
        ts_ms: 1796091520000,
        time_str: '10:18:40',
        level: 'INFO',
        message: 'PRNH 客户端 sess-sh-01 (MacBook-Pro-M4) 心跳正常 RTT=14ms',
      },
      {
        ts_ms: 1796091100000,
        time_str: '10:11:40',
        level: 'INFO',
        message: '时间机器增量快照落盘完成 (Zstd ratio=6.8x)',
      },
      {
        ts_ms: 1796086212000,
        time_str: '08:50:12',
        level: 'INFO',
        message: '静态基因字典每日同步完成: 5384只个股 / 347申万三级 / 428概念',
      },
    ],
  };
}

export class MockBackendState {
  frame: RadarFrame;
  connection: ConnectionStatusSnapshot;
  adminOverview: AdminOverview;

  constructor() {
    this.frame = buildPopulatedMockFrame();
    this.connection = {
      run_mode: 'CloudPreferred',
      source_badge: {
        CloudConnected: { latency_ms: 14, node_name: 'cn-shanghai-ecs01' },
      },
      cloud_configured: true,
      cloud_addr: '47.101.88.12:39527',
      cloud_node_name: 'cn-shanghai-ecs01',
      cloud_server_fingerprint:
        'a9b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8091',
      cloud_latency_ms: 14,
      local_engine_active: false,
      last_error: null,
    };
    this.adminOverview = createInitialMockAdminOverview();
  }

  private pushLog(level: string, message: string): void {
    const now = new Date();
    const hh = String(now.getHours()).padStart(2, '0');
    const mm = String(now.getMinutes()).padStart(2, '0');
    const ss = String(now.getSeconds()).padStart(2, '0');
    this.adminOverview = {
      ...this.adminOverview,
      recent_logs: [
        {
          ts_ms: Date.now(),
          time_str: `${hh}:${mm}:${ss}`,
          level,
          message,
        },
        ...this.adminOverview.recent_logs.slice(0, 39),
      ],
    };
  }

  setRunMode(mode: RunMode): ConnectionStatusSnapshot {
    if (mode === 'LocalOnly') {
      this.connection = {
        ...this.connection,
        run_mode: mode,
        source_badge: 'LocalStandalone',
        local_engine_active: true,
      };
    } else if (this.connection.cloud_configured) {
      this.connection = {
        ...this.connection,
        run_mode: mode,
        source_badge: {
          CloudConnected: {
            latency_ms: this.connection.cloud_latency_ms ?? 14,
            node_name: this.connection.cloud_node_name ?? 'cn-shanghai-ecs01',
          },
        },
        local_engine_active: false,
      };
    } else {
      this.connection = {
        ...this.connection,
        run_mode: mode,
        source_badge:
          mode === 'CloudPreferred'
            ? { LocalFailoverActive: { reason: '云端尚未配置，本机兜底运行中' } }
            : 'LocalStandalone',
        local_engine_active: mode === 'CloudPreferred',
      };
    }
    this.frame = { ...this.frame, source_badge: this.connection.source_badge };
    return this.connection;
  }

  connectCloud(config: CloudConnectionConfig): ConnectionStatusSnapshot {
    if (!config.addr.trim() || !config.username.trim() || !config.password.trim()) {
      throw new Error('请填写完整的服务器地址、管理员账号与密码');
    }
    const verifiedFp =
      config.expected_server_fingerprint?.trim() ||
      'a9b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8091';
    this.connection = {
      ...this.connection,
      cloud_configured: true,
      cloud_addr: config.addr.trim(),
      cloud_node_name: `node@${config.addr.trim().split(':')[0]}`,
      cloud_server_fingerprint: verifiedFp,
      cloud_latency_ms: 12,
      local_engine_active: false,
      last_error: null,
      source_badge: {
        CloudConnected: {
          latency_ms: 12,
          node_name: `node@${config.addr.trim().split(':')[0]}`,
        },
      },
    };
    this.frame = { ...this.frame, source_badge: this.connection.source_badge };
    this.pushLog(
      'INFO',
      `PRNH X25519 登录成功: ${config.username} -> ${config.addr} (${config.device_name})`,
    );
    return this.connection;
  }

  disconnectCloud(): ConnectionStatusSnapshot {
    this.connection = {
      ...this.connection,
      cloud_configured: false,
      cloud_server_fingerprint: null,
      cloud_latency_ms: null,
      local_engine_active: this.connection.run_mode !== 'CloudOnly',
      source_badge:
        this.connection.run_mode === 'CloudPreferred'
          ? { LocalFailoverActive: { reason: '已手动断开云端，切换至本机引擎' } }
          : 'LocalStandalone',
    };
    this.frame = { ...this.frame, source_badge: this.connection.source_badge };
    this.pushLog('WARN', '已断开云端 PRNH 长连接');
    return this.connection;
  }

  executeAdminCommand(command: AdminCommand): AdminResponse {
    if (command === 'GetOverview') {
      return { Overview: this.adminOverview };
    }
    if (command === 'RunProviderSpeedtest') {
      this.adminOverview = {
        ...this.adminOverview,
        providers: this.adminOverview.providers.map((p, idx) => ({
          ...p,
          latency_ms: Math.max(9, p.latency_ms - 3 + idx * 2),
          is_active_primary: idx === 0,
          healthy: true,
        })),
      };
      this.pushLog('INFO', '全节点测速完成，已自动择优绑定主行情源');
      return { Ok: { message: '全节点测速完成，最优主源 RTT=15ms' } };
    }
    if (command === 'TriggerStaticSync') {
      this.adminOverview = {
        ...this.adminOverview,
        dict_status: {
          ...this.adminOverview.dict_status,
          stock_count: 5388,
          last_sync_time: '10:19:02',
          ths_concept_stock_count: 5134,
          ths_concept_last_sync: '2026-12-01 10:19:05',
        },
      };
      this.pushLog('INFO', '云端静态基因字典重同步完成 (5388只个股)');
      return { Ok: { message: '云端静态基因字典同步完成 (5388只)' } };
    }
    if (command === 'ClearBannedIps') {
      this.pushLog('INFO', '已清空防暴力破解 IP 临时封禁列表');
      return { Ok: { message: '已清空封禁 IP 列表' } };
    }
    if (command === 'SoftRestartEngine') {
      this.pushLog('WARN', '云端采集引擎已完成软重启并重新建立上游行情订阅');
      return { Ok: { message: '云端采集引擎软重启完成' } };
    }
    if ('KickSession' in command) {
      const targetId = command.KickSession.session_id;
      this.adminOverview = {
        ...this.adminOverview,
        sessions: this.adminOverview.sessions.filter((s) => s.session_id !== targetId),
      };
      this.pushLog('WARN', `已强制下线会话 ${targetId}`);
      return { Ok: { message: `会话 ${targetId} 已强制下线` } };
    }
    if ('SetEngineWorkMode' in command) {
      this.adminOverview = {
        ...this.adminOverview,
        engine_work_mode: command.SetEngineWorkMode.mode,
      };
      this.pushLog('INFO', `云端调度模式已切换为 ${command.SetEngineWorkMode.mode}`);
      return { Ok: { message: `调度模式已更新为 ${command.SetEngineWorkMode.mode}` } };
    }
    if ('SwitchPrimaryProvider' in command) {
      const pid = command.SwitchPrimaryProvider.provider_id;
      this.adminOverview = {
        ...this.adminOverview,
        providers: this.adminOverview.providers.map((p) => ({
          ...p,
          is_active_primary: p.provider_id === pid,
        })),
      };
      this.pushLog('INFO', `已切换主行情源为 ${pid}`);
      return { Ok: { message: `已切换主行情源为 ${pid}` } };
    }
    if ('SetTelegraphEnabled' in command) {
      this.adminOverview = {
        ...this.adminOverview,
        telegraph_enabled: command.SetTelegraphEnabled.enabled,
      };
      this.pushLog(
        'INFO',
        `7x24 电报流已${command.SetTelegraphEnabled.enabled ? '启动' : '暂停'}`,
      );
      return {
        Ok: {
          message: `电报流已${command.SetTelegraphEnabled.enabled ? '启动' : '暂停'}`,
        },
      };
    }
    if ('UpdateThsCookie' in command) {
      const ok = command.UpdateThsCookie.cookie.trim().length > 0;
      this.adminOverview = {
        ...this.adminOverview,
        dict_status: {
          ...this.adminOverview.dict_status,
          ths_cookie_configured: ok,
          ths_cookie_valid: ok,
        },
      };
      this.pushLog('INFO', '已更新同花顺 Cookie（凭据已脱敏保存）');
      return { Ok: { message: '同花顺 Cookie 已热更新' } };
    }
    if ('UpdateStrategyConfig' in command) {
      this.adminOverview = {
        ...this.adminOverview,
        strategy: command.UpdateStrategyConfig,
      };
      this.pushLog('INFO', '全局策略阈值与停用词已保存并广播全端热更新');
      return { Ok: { message: '策略配置已保存并同步全端' } };
    }
    if ('DeleteReplayDay' in command) {
      const day = command.DeleteReplayDay.trading_date;
      this.adminOverview = {
        ...this.adminOverview,
        replay_days: this.adminOverview.replay_days.filter((d) => d.trading_date !== day),
      };
      this.pushLog('WARN', `已删除时间机器录像存档 ${day}`);
      return { Ok: { message: `已删除录像 ${day}` } };
    }
    if ('ExportReplayDay' in command) {
      const day = command.ExportReplayDay.trading_date;
      this.pushLog('INFO', `已导出时间机器录像 ${day} (.zst)`);
      return {
        ReplayExportPayload: {
          trading_date: day,
          zstd_blob: [40, 181, 47, 253, 0, 1, 2, 3],
        },
      };
    }
    if ('ChangePassword' in command) {
      if (!command.ChangePassword.old_password || !command.ChangePassword.new_password) {
        return { Err: { message: '原密码与新密码不能为空' } };
      }
      this.pushLog('WARN', '管理员凭据已通过 Argon2id 重新哈希更新（明文已脱敏）');
      return { Ok: { message: '管理员账号密码已更新，请牢记新凭据' } };
    }
    return { Err: { message: '未知管理指令' } };
  }

  syncLocalDictToCloud(): StaticDictSyncResult {
    this.adminOverview = {
      ...this.adminOverview,
      dict_status: {
        ...this.adminOverview.dict_status,
        stock_count: 5392,
        last_sync_time: '10:19:18',
        ths_concept_stock_count: 5140,
        ths_concept_last_sync: '2026-12-01 10:19:18',
      },
    };
    this.pushLog('INFO', '本机住宅IP静态字典补采并加密上传云端成功 (5392条)');
    return {
      accepted_count: 5392,
      message: '本机住宅IP静态基因字典已加密上传至云端 (5392条)',
    };
  }

  queryReplayDays(): ReplayDaySummary[] {
    return this.adminOverview.replay_days;
  }

  queryReplayFrame(tradingDate: string, timeHhmmss: string): RadarFrame {
    const cleanTime = timeHhmmss || '10:18:42';
    return buildPopulatedMockFrame(cleanTime, tradingDate, 999);
  }

  dispatchLinkage(code: string, target: ExternalTerminalTarget): LinkageDispatchResult {
    return {
      code,
      target,
      channel: 'mock-bridge',
      message: `已联动 ${target}: ${code}`,
    };
  }
}
