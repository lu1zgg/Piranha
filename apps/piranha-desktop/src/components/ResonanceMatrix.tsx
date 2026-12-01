import {
  Flame,
  Layers,
  Lock,
  Radio,
  ShieldAlert,
  Sparkles,
  Zap,
} from 'lucide-react';
import {
  matchesTagFilter,
  useWorkstationStore,
} from '../stores/useWorkstationStore';
import {
  boardShortLabel,
  formatPriceCents,
  formatSignedPct,
  formatYuan,
  lifecycleLabel,
  sealGradeLabel,
  type ClusterEntry,
  type SectorLifecycleState,
  type VelocityStockRow,
  type VelocityWindowSecs,
} from '../types/piranha';

function lifecycleBadgeStyle(state: SectorLifecycleState): string {
  switch (state) {
    case 'Dominance':
      return 'bg-[#EE3F4D]/15 text-[#EE3F4D] border-[#EE3F4D]/40';
    case 'Ignition':
      return 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40';
    case 'Accumulation':
      return 'bg-[#38BDF8]/15 text-[#38BDF8] border-[#38BDF8]/40';
    case 'Retreat':
      return 'bg-[#18A058]/15 text-[#18A058] border-[#18A058]/40';
    case 'Neutral':
      return 'bg-[#151920] text-[#8C97A8] border-[#212731]';
  }
}

function getVelocityByWindow(row: VelocityStockRow, win: VelocityWindowSecs): number {
  switch (win) {
    case 10:
      return row.velocity_10s_pct;
    case 30:
      return row.velocity_30s_pct;
    case 60:
      return row.velocity_1m_pct;
    case 180:
      return row.velocity_3m_pct;
  }
}

interface ClusterStripProps {
  title: string;
  entries: ClusterEntry[];
  filterNoise: boolean;
  activeTag: string | null;
  onSelectTag: (tag: string) => void;
}

function ClusterGroup({
  title,
  entries,
  filterNoise,
  activeTag,
  onSelectTag,
}: ClusterStripProps) {
  const visible = filterNoise ? entries.filter((e) => !e.is_noise) : entries;
  if (visible.length === 0) return null;

  return (
    <div className="px-2 py-1.5 hairline-b bg-[#0B0D10]/50">
      <div className="text-[10px] uppercase tracking-wider text-[#5C6677] mb-1 font-medium">
        {title}
      </div>
      <div className="flex flex-wrap gap-1">
        {visible.map((entry) => {
          const isActive = activeTag === entry.dimension_key;
          return (
            <button
              key={`${title}-${entry.dimension_key}`}
              type="button"
              onClick={() => onSelectTag(entry.dimension_key)}
              data-testid={`cluster-tag-${entry.dimension_key}`}
              className={`px-1.5 py-0.5 rounded-[4px] border text-[11px] flex items-center gap-1 cursor-pointer transition-colors ${
                isActive
                  ? 'bg-[#1F2735] border-[#38BDF8] text-[#E6EBF2]'
                  : entry.is_noise
                    ? 'bg-[#101318] border-[#212731] text-[#5C6677] hover:text-[#8C97A8]'
                    : 'bg-[#151920] border-[#212731] text-[#E6EBF2] hover:bg-[#1B212B] hover:border-[#2D3644]'
              }`}
            >
              <span className="font-medium">{entry.dimension_key}</span>
              <span className="mono-num text-[#38BDF8]">{entry.hit_count}</span>
              <span className="text-[#5C6677]">=</span>
              <span className="text-[#8C97A8]">{entry.dragon_name}</span>
              <span
                className={`px-1 py-0 rounded-[3px] border text-[10px] ${lifecycleBadgeStyle(entry.lifecycle)}`}
              >
                {lifecycleLabel(entry.lifecycle)}
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

export function ResonanceMatrix() {
  const frame = useWorkstationStore((s) => s.frame);
  const filterNoise = useWorkstationStore((s) => s.filterNoise);
  const filterSt = useWorkstationStore((s) => s.filterSt);
  const velocityWindow = useWorkstationStore((s) => s.velocityWindow);
  const activeTagFilter = useWorkstationStore((s) => s.activeTagFilter);
  const toggleTagFilter = useWorkstationStore((s) => s.toggleTagFilter);
  const selectedStockCode = useWorkstationStore((s) => s.selectedStockCode);
  const selectStock = useWorkstationStore((s) => s.selectStock);

  if (!frame) {
    return (
      <div className="flex-1 flex items-center justify-center text-[#8C97A8]">
        正在连接实时共振矩阵...
      </div>
    );
  }

  const velocityRows = frame.velocity_stocks.filter((s) => !(filterSt && s.is_st));
  const sealRows = frame.seal_stocks.filter((s) => !(filterSt && s.is_st));
  const limitUpCards = frame.limit_up_cards.filter((s) => !(filterSt && s.is_st));

  const windowLabel =
    velocityWindow === 10
      ? '10秒'
      : velocityWindow === 30
        ? '30秒'
        : velocityWindow === 60
          ? '1分钟'
          : '3分钟';

  return (
    <div
      className="flex-1 min-w-0 grid grid-cols-1 lg:grid-cols-3 bg-[#101318] h-full overflow-hidden"
      data-testid="resonance-matrix"
    >
      {/* Column 1: Sliding Velocity Ignition Leaderboard */}
      <section className="flex flex-col min-h-0 hairline-r" data-testid="col-velocity">
        <div className="h-[30px] shrink-0 px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[#E6EBF2]">
            <Zap className="w-3.5 h-3.5 text-[#F59E0B]" strokeWidth={1.5} />
            <span>{windowLabel}涨速点火榜</span>
          </div>
          <span className="mono-num text-[11px] text-[#8C97A8]">
            {velocityRows.length} 只异动
          </span>
        </div>

        <div className="flex-1 min-h-0 piranha-scroll">
          <ClusterGroup
            title="申万三级"
            entries={frame.velocity_col.industries_l3}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="核心概念"
            entries={frame.velocity_col.concepts}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="+号暗线"
            entries={frame.velocity_col.dark_themes_plus}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="省市地域"
            entries={frame.velocity_col.regions}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="双字词根"
            entries={frame.velocity_col.ngrams_2}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="单字词根"
            entries={frame.velocity_col.ngrams_1}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />

          <div className="divide-y divide-[#212731]">
            {velocityRows.map((row) => {
              const velVal = getVelocityByWindow(row, velocityWindow);
              const isSelected = selectedStockCode === row.code;
              const isMatched = matchesTagFilter(activeTagFilter, {
                name: row.name,
                industry_l3: row.industry_l3,
                concepts: row.concepts,
                reasons: row.highlight_reasons,
                province: row.province,
                city: row.city,
              });
              const dimmed = Boolean(activeTagFilter) && !isMatched;

              return (
                <div
                  key={row.code}
                  role="button"
                  tabIndex={0}
                  onClick={() => void selectStock(row.code)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault();
                      void selectStock(row.code);
                    }
                  }}
                  data-testid={`velocity-row-${row.code}`}
                  data-tag-matched={isMatched ? 'true' : 'false'}
                  className={`px-2.5 py-1.5 cursor-pointer transition-colors ${
                    isSelected
                      ? 'bg-[#1F2735]'
                      : isMatched
                        ? 'bg-[#38BDF8]/10 hover:bg-[#38BDF8]/16'
                        : 'hover:bg-[#1B212B]'
                  } ${dimmed ? 'opacity-40' : ''}`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span className="text-[12px] font-semibold text-[#E6EBF2] truncate">
                        {row.name}
                      </span>
                      <span className="mono-num text-[11px] text-[#8C97A8]">{row.code}</span>
                      <span
                        className={`px-1 py-0 rounded-[3px] border text-[10px] mono-num ${
                          row.board === 'ChiNext20' ||
                          row.board === 'Star20' ||
                          row.board === 'Bse30'
                            ? 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40'
                            : 'bg-[#151920] text-[#8C97A8] border-[#212731]'
                        }`}
                      >
                        {boardShortLabel(row.board)}
                      </span>
                      {row.is_st && (
                        <span className="px-1 rounded-[3px] bg-[#F59E0B]/15 text-[#F59E0B] border border-[#F59E0B]/40 text-[10px]">
                          ST
                        </span>
                      )}
                    </div>

                    <div className="flex items-center gap-2 shrink-0 mono-num">
                      <span className="text-[11px] text-[#8C97A8]">
                        {formatPriceCents(row.last_cents)}
                      </span>
                      <span
                        className={`text-[12px] font-semibold w-[56px] text-right ${
                          row.change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                        }`}
                      >
                        {formatSignedPct(row.change_pct, 2)}
                      </span>
                      <span className="text-[11px] font-semibold text-[#F59E0B] w-[50px] text-right">
                        {formatSignedPct(velVal, 2)}
                      </span>
                    </div>
                  </div>

                  <div className="mt-1 flex items-center justify-between gap-2 text-[10px]">
                    <div className="flex items-center gap-1 flex-wrap min-w-0">
                      <span className="text-[#8C97A8]">{row.industry_l3}</span>
                      {row.highlight_reasons.slice(0, 2).map((reason) => (
                        <span
                          key={reason}
                          className="px-1 py-0 rounded-[3px] bg-[#0B0D10] border border-[#212731] text-[#8C97A8]"
                        >
                          +{reason}
                        </span>
                      ))}
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      {row.gene.dragon_lead_count_90d >= 3 && (
                        <span className="px-1 rounded-[3px] bg-[#EE3F4D]/14 text-[#EE3F4D] border border-[#EE3F4D]/35">
                          人气龙头
                        </span>
                      )}
                      {row.gene.is_frequent_breaker && (
                        <span className="px-1 rounded-[3px] bg-[#F59E0B]/14 text-[#F59E0B] border border-[#F59E0B]/35">
                          炸板排雷
                        </span>
                      )}
                      {row.gene.is_negative_premium_trap && (
                        <span className="px-1 rounded-[3px] bg-[#18A058]/14 text-[#18A058] border border-[#18A058]/35">
                          负溢价排雷
                        </span>
                      )}
                      {row.gene.severe_abnormal_warning && (
                        <span className="px-1 rounded-[3px] bg-[#EE3F4D]/20 text-[#EE3F4D] border border-[#EE3F4D]/50 flex items-center gap-0.5">
                          <ShieldAlert className="w-2.5 h-2.5" strokeWidth={1.5} />
                          异动预警
                        </span>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </section>

      {/* Column 2: Seal Strength & 3-Second Withdrawal Monitor */}
      <section className="flex flex-col min-h-0 hairline-r" data-testid="col-seal">
        <div className="h-[30px] shrink-0 px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[#E6EBF2]">
            <Lock className="w-3.5 h-3.5 text-[#EE3F4D]" strokeWidth={1.5} />
            <span>封单硬板与撤单监控</span>
          </div>
          <span className="mono-num text-[11px] text-[#8C97A8]">
            {sealRows.length} 只封板
          </span>
        </div>

        <div className="flex-1 min-h-0 piranha-scroll">
          <ClusterGroup
            title="封板双字词根"
            entries={frame.seal_col.ngrams_2}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="封板行业共振"
            entries={frame.seal_col.industries_l3}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />

          <div className="grid grid-cols-12 px-2.5 py-1 text-[10px] text-[#5C6677] bg-[#0B0D10] hairline-b font-medium">
            <span className="col-span-4">标的</span>
            <span className="col-span-3 text-right">买一封单</span>
            <span className="col-span-2 text-right">封流/封成</span>
            <span className="col-span-2 text-right">3s撤单</span>
            <span className="col-span-1 text-right">级</span>
          </div>

          <div className="divide-y divide-[#212731]">
            {sealRows.map((row) => {
              const isSelected = selectedStockCode === row.code;
              const isMatched = matchesTagFilter(activeTagFilter, {
                name: row.name,
                industry_l3: row.industry_l3,
                concepts: row.concepts,
                reasons: row.reasons,
                province: row.province,
                city: row.city,
              });
              const dimmed = Boolean(activeTagFilter) && !isMatched;
              const gradeText = sealGradeLabel(row.grade);
              const gradeTone =
                row.grade === 'GradeS'
                  ? 'bg-[#EE3F4D]/20 text-[#EE3F4D] border-[#EE3F4D]/50'
                  : row.grade === 'GradeA'
                    ? 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40'
                    : 'bg-[#151920] text-[#8C97A8] border-[#212731]';

              return (
                <div
                  key={row.code}
                  role="button"
                  tabIndex={0}
                  onClick={() => void selectStock(row.code)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault();
                      void selectStock(row.code);
                    }
                  }}
                  data-testid={`seal-row-${row.code}`}
                  data-tag-matched={isMatched ? 'true' : 'false'}
                  className={`px-2.5 py-1.5 cursor-pointer transition-colors ${
                    isSelected
                      ? 'bg-[#1F2735]'
                      : isMatched
                        ? 'bg-[#38BDF8]/10 hover:bg-[#38BDF8]/16'
                        : 'hover:bg-[#1B212B]'
                  } ${dimmed ? 'opacity-40' : ''}`}
                >
                  <div className="grid grid-cols-12 items-center gap-1">
                    <div className="col-span-4 min-w-0">
                      <div className="flex items-center gap-1">
                        <span className="text-[12px] font-semibold text-[#E6EBF2] truncate">
                          {row.name}
                        </span>
                        <span className="mono-num text-[10px] text-[#5C6677]">{row.code}</span>
                      </div>
                      <div className="text-[10px] text-[#8C97A8] truncate">
                        {row.industry_l3} · {row.reasons[0] ?? ''}
                      </div>
                    </div>

                    <div className="col-span-3 text-right mono-num text-[12px] font-semibold text-[#EE3F4D]">
                      {formatYuan(row.seal_amount_yuan)}
                    </div>

                    <div className="col-span-2 text-right mono-num text-[11px] text-[#E6EBF2]">
                      <div>{row.seal_float_ratio_pct.toFixed(1)}%</div>
                      <div className="text-[10px] text-[#8C97A8]">
                        {row.seal_turnover_ratio.toFixed(2)}x
                      </div>
                    </div>

                    <div
                      className={`col-span-2 text-right mono-num text-[11px] font-medium ${
                        row.withdraw_3s_pct >= 30
                          ? 'text-[#F59E0B]'
                          : row.withdraw_3s_pct >= 10
                            ? 'text-[#E6EBF2]'
                            : 'text-[#18A058]'
                      }`}
                    >
                      -{row.withdraw_3s_pct.toFixed(1)}%
                    </div>

                    <div className="col-span-1 flex justify-end">
                      <span
                        className={`mono-num text-[10px] font-bold px-1.5 py-0.5 rounded-[3px] border ${gradeTone}`}
                      >
                        {gradeText}
                      </span>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </section>

      {/* Column 3: Limit-Up Main Themes + Dark Themes + 20cm/30cm Elastic Pairing */}
      <section className="flex flex-col min-h-0" data-testid="col-limit-up">
        <div className="h-[30px] shrink-0 px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[#E6EBF2]">
            <Flame className="w-3.5 h-3.5 text-[#EE3F4D]" strokeWidth={1.5} />
            <span>涨停主线·+号暗线·20cm弹性配对</span>
          </div>
          <span className="mono-num text-[11px] text-[#8C97A8]">
            {limitUpCards.length} 涨停卡
          </span>
        </div>

        <div className="flex-1 min-h-0 piranha-scroll">
          <ClusterGroup
            title="+号暗线拆解"
            entries={frame.limit_up_col.dark_themes_plus}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="申万三级与概念"
            entries={[
              ...frame.limit_up_col.industries_l3,
              ...frame.limit_up_col.concepts,
            ]}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />
          <ClusterGroup
            title="单字词根玄学"
            entries={frame.limit_up_col.ngrams_1}
            filterNoise={filterNoise}
            activeTag={activeTagFilter}
            onSelectTag={toggleTagFilter}
          />

          {/* 10cm -> 20cm/30cm Elastic Dragon Arbitrage Pairing */}
          <div className="px-2.5 py-2 hairline-b bg-[#0B0D10]/70">
            <div className="flex items-center gap-1.5 text-[11px] font-semibold text-[#F59E0B] mb-1.5">
              <Sparkles className="w-3.5 h-3.5" strokeWidth={1.5} />
              <span>10cm 主板定方向 -&gt; 20cm/30cm 弹性龙头配对</span>
            </div>
            <div className="space-y-1">
              {frame.elastic_pairs.map((pair) => (
                <div
                  key={`${pair.theme_name}-${pair.elastic_dragon_code}`}
                  className="px-2 py-1 rounded-[4px] border border-[#212731] bg-[#101318] flex items-center justify-between gap-2 text-[11px]"
                >
                  <div className="flex items-center gap-1.5 min-w-0">
                    <button
                      type="button"
                      onClick={() => toggleTagFilter(pair.theme_name)}
                      className="text-[#38BDF8] hover:underline cursor-pointer truncate font-medium"
                    >
                      {pair.theme_name}
                    </button>
                    <span className="mono-num text-[10px] text-[#8C97A8]">
                      ({pair.main_board_sealed_count}板)
                    </span>
                    <button
                      type="button"
                      onClick={() => void selectStock(pair.main_dragon_code)}
                      className="text-[#E6EBF2] hover:text-[#EE3F4D] cursor-pointer shrink-0"
                    >
                      {pair.main_dragon_name}
                    </button>
                    <span className="text-[#5C6677]">-&gt;</span>
                    <button
                      type="button"
                      onClick={() => void selectStock(pair.elastic_dragon_code)}
                      className="text-[#F59E0B] font-semibold hover:underline cursor-pointer shrink-0"
                    >
                      {pair.elastic_dragon_name}
                    </button>
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0 mono-num">
                    <span className="px-1 rounded-[3px] bg-[#F59E0B]/15 text-[#F59E0B] border border-[#F59E0B]/35 text-[10px]">
                      {boardShortLabel(pair.elastic_board)}
                    </span>
                    <span className="text-[#EE3F4D] font-semibold">
                      {formatSignedPct(pair.elastic_change_pct, 2)}
                    </span>
                  </div>
                </div>
              ))}
            </div>
          </div>

          {/* Compact Limit-Up Cards Stream */}
          <div className="px-2.5 py-1 bg-[#0B0D10] hairline-b flex items-center gap-1 text-[10px] text-[#5C6677] font-medium">
            <Layers className="w-3 h-3" strokeWidth={1.5} />
            <span>涨停基因快览（点击任意标的在右侧检视）</span>
          </div>
          <div className="divide-y divide-[#212731]">
            {limitUpCards.map((card) => {
              const isSelected = selectedStockCode === card.code;
              const isMatched = matchesTagFilter(activeTagFilter, {
                name: card.name,
                industry_l3: card.industry_l3,
                concepts: card.concepts,
                reasons: card.reasons,
                province: card.province,
                city: card.city,
              });
              const dimmed = Boolean(activeTagFilter) && !isMatched;
              return (
                <div
                  key={card.code}
                  role="button"
                  tabIndex={0}
                  onClick={() => void selectStock(card.code)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault();
                      void selectStock(card.code);
                    }
                  }}
                  data-testid={`limitup-row-${card.code}`}
                  data-tag-matched={isMatched ? 'true' : 'false'}
                  className={`px-2.5 py-1.5 cursor-pointer transition-colors ${
                    isSelected
                      ? 'bg-[#1F2735]'
                      : isMatched
                        ? 'bg-[#38BDF8]/10 hover:bg-[#38BDF8]/16'
                        : 'hover:bg-[#1B212B]'
                  } ${dimmed ? 'opacity-40' : ''}`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span className="mono-num text-[10px] px-1 rounded-[3px] bg-[#EE3F4D]/15 text-[#EE3F4D] border border-[#EE3F4D]/40 font-semibold">
                        {card.continuous_boards}板
                      </span>
                      <span className="text-[12px] font-semibold text-[#E6EBF2] truncate">
                        {card.name}
                      </span>
                      <span className="mono-num text-[10px] text-[#8C97A8]">{card.code}</span>
                    </div>
                    <div className="flex items-center gap-2 shrink-0 mono-num text-[11px]">
                      <span className="text-[#8C97A8]">{card.first_seal_time}</span>
                      <span className="text-[#EE3F4D] font-semibold">
                        {formatYuan(card.seal_amount_yuan)}
                      </span>
                    </div>
                  </div>
                  <div className="mt-0.5 flex items-center justify-between gap-2 text-[10px] text-[#8C97A8]">
                    <span className="truncate">
                      {card.reasons.join(' + ')}
                    </span>
                    <span className="mono-num shrink-0 flex items-center gap-1">
                      <Radio className="w-2.5 h-2.5 text-[#38BDF8]" strokeWidth={1.5} />
                      {card.float_mkt_cap_yi.toFixed(1)}亿
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </section>
    </div>
  );
}
