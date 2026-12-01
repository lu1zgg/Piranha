import {
  ArrowUpRight,
  Bell,
  Compass,
  ExternalLink,
  ShieldAlert,
} from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import {
  boardShortLabel,
  formatPriceCents,
  formatSignedPct,
  regulatoryRiskLabel,
  type ExternalTerminalTarget,
  type IntradayPoint,
  type RegulatoryRiskLevel,
} from '../types/piranha';

function riskBadgeStyle(level: RegulatoryRiskLevel): string {
  switch (level) {
    case 'Triggered':
      return 'bg-[#EE3F4D]/20 text-[#EE3F4D] border-[#EE3F4D]/55';
    case 'LimitUpTriggers':
      return 'bg-[#F59E0B]/20 text-[#F59E0B] border-[#F59E0B]/55';
    case 'Approaching':
      return 'bg-[#38BDF8]/15 text-[#38BDF8] border-[#38BDF8]/45';
    case 'Safe':
      return 'bg-[#18A058]/15 text-[#18A058] border-[#18A058]/40';
  }
}

function IntradaySparkline({ points }: { points: IntradayPoint[] }) {
  if (points.length < 2) {
    return (
      <div className="h-[88px] flex items-center justify-center text-[11px] text-[#5C6677] bg-[#0B0D10] rounded-[4px] border border-[#212731]">
        暂无分时序列
      </div>
    );
  }

  const width = 320;
  const height = 84;
  const padX = 6;
  const padY = 8;

  const prices = points.flatMap((p) => [p.price_cents, p.vwap_cents]);
  const minP = Math.min(...prices);
  const maxP = Math.max(...prices);
  const span = Math.max(1, maxP - minP);

  const toX = (idx: number) =>
    padX + (idx / (points.length - 1)) * (width - padX * 2);
  const toY = (val: number) =>
    height - padY - ((val - minP) / span) * (height - padY * 2);

  const pricePath = points
    .map((p, i) => `${i === 0 ? 'M' : 'L'}${toX(i).toFixed(1)},${toY(p.price_cents).toFixed(1)}`)
    .join(' ');
  const vwapPath = points
    .map((p, i) => `${i === 0 ? 'M' : 'L'}${toX(i).toFixed(1)},${toY(p.vwap_cents).toFixed(1)}`)
    .join(' ');

  return (
    <div className="bg-[#0B0D10] rounded-[4px] border border-[#212731] p-1.5">
      <div className="flex items-center justify-between text-[10px] text-[#8C97A8] mb-1 mono-num">
        <span>分时现价 / VWAP 均价线</span>
        <span>
          高 {formatPriceCents(maxP)} · 低 {formatPriceCents(minP)}
        </span>
      </div>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="w-full h-[76px] block"
        role="img"
        aria-label="分时价格与均价曲线"
      >
        <line
          x1={padX}
          y1={height / 2}
          x2={width - padX}
          y2={height / 2}
          stroke="#212731"
          strokeDasharray="3 3"
          strokeWidth="1"
        />
        <path
          d={vwapPath}
          fill="none"
          stroke="#F59E0B"
          strokeWidth="1.25"
          strokeDasharray="3 2"
        />
        <path
          d={pricePath}
          fill="none"
          stroke="#EE3F4D"
          strokeWidth="1.6"
        />
      </svg>
      <div className="flex items-center justify-between text-[9px] text-[#5C6677] mono-num mt-0.5">
        <span>{points[0].minute_hhmm}</span>
        <span>{points[Math.floor(points.length / 2)].minute_hhmm}</span>
        <span>{points[points.length - 1].minute_hhmm}</span>
      </div>
    </div>
  );
}

const TERMINALS: { target: ExternalTerminalTarget; label: string }[] = [
  { target: 'Tdx', label: '通达信' },
  { target: 'Ths', label: '同花顺' },
  { target: 'Eastmoney', label: '东方财富' },
];

export function InspectorDock() {
  const frame = useWorkstationStore((s) => s.frame);
  const detail = useWorkstationStore((s) => s.inspectorDetail);
  const terminalTarget = useWorkstationStore((s) => s.terminalTarget);
  const setTerminalTarget = useWorkstationStore((s) => s.setTerminalTarget);
  const triggerExternalLinkage = useWorkstationStore((s) => s.triggerExternalLinkage);
  const toggleTagFilter = useWorkstationStore((s) => s.toggleTagFilter);
  const selectStock = useWorkstationStore((s) => s.selectStock);

  const telegraphs = frame?.telegraphs ?? [];

  return (
    <aside
      className="w-[28%] min-w-[310px] max-w-[420px] shrink-0 bg-[#101318] hairline-l flex flex-col h-full overflow-hidden"
      data-testid="inspector-dock"
    >
      {/* Top section: Zero-modal Stock Inspector */}
      <div className="flex-[1.3] min-h-0 flex flex-col hairline-b">
        <div className="h-[30px] shrink-0 px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[#E6EBF2]">
            <Compass className="w-3.5 h-3.5 text-[#38BDF8]" strokeWidth={1.5} />
            <span>个股零弹窗检视</span>
          </div>
          {detail && (
            <div className="flex items-center gap-1">
              {TERMINALS.map((term) => {
                const active = terminalTarget === term.target;
                return (
                  <button
                    key={term.target}
                    type="button"
                    onClick={() => {
                      setTerminalTarget(term.target);
                      void triggerExternalLinkage(detail.code, term.target);
                    }}
                    data-testid={`link-terminal-${term.target}`}
                    className={`px-1.5 py-0.5 rounded-[4px] border text-[10px] flex items-center gap-0.5 cursor-pointer ${
                      active
                        ? 'bg-[#1F2735] border-[#38BDF8]/55 text-[#38BDF8]'
                        : 'bg-[#0B0D10] border-[#212731] text-[#8C97A8] hover:text-[#E6EBF2]'
                    }`}
                  >
                    <span>{term.label}</span>
                    <ExternalLink className="w-2.5 h-2.5" strokeWidth={1.5} />
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <div className="flex-1 min-h-0 piranha-scroll p-2.5 space-y-2">
          {!detail ? (
            <div className="text-[12px] text-[#5C6677] py-6 text-center">
              单击任意股票行即刻查看分时、五档盘口与异动铁笼测算
            </div>
          ) : (
            <>
              {/* Header */}
              <div className="flex items-baseline justify-between gap-2">
                <div className="flex items-center gap-1.5 min-w-0">
                  <span
                    className="text-[15px] font-semibold text-[#E6EBF2] truncate"
                    data-testid="inspector-stock-name"
                  >
                    {detail.name}
                  </span>
                  <span
                    className="mono-num text-[12px] text-[#8C97A8]"
                    data-testid="inspector-stock-code"
                  >
                    {detail.code}
                  </span>
                  <span className="px-1 py-0 rounded-[3px] border border-[#2D3644] bg-[#151920] text-[10px] text-[#8C97A8] mono-num">
                    {boardShortLabel(detail.board)}
                  </span>
                  {detail.is_st && (
                    <span className="px-1 rounded-[3px] border border-[#F59E0B]/45 bg-[#F59E0B]/15 text-[#F59E0B] text-[10px]">
                      ST
                    </span>
                  )}
                </div>

                <div className="text-right mono-num shrink-0">
                  <span
                    className={`text-[15px] font-semibold mr-1.5 ${
                      detail.change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                    }`}
                  >
                    {formatPriceCents(detail.last_cents)}
                  </span>
                  <span
                    className={`text-[12px] font-semibold ${
                      detail.change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                    }`}
                  >
                    {formatSignedPct(detail.change_pct, 2)}
                  </span>
                </div>
              </div>

              <div className="flex items-center justify-between text-[11px] text-[#8C97A8]">
                <span>
                  {detail.industry_l3} · {detail.province_city}
                </span>
                <span className="mono-num">
                  流值 {detail.float_mkt_cap_yi.toFixed(1)}亿 · 90日龙头 {detail.gene.dragon_lead_count_90d}次
                </span>
              </div>

              {/* Compact Regulatory Headroom Gauge */}
              {detail.regulatory_headroom && (
                <div
                  className="p-2 rounded-[4px] bg-[#0B0D10] border border-[#2D3644] space-y-1"
                  data-testid="inspector-regulatory-gauge"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1 text-[11px] font-medium text-[#E6EBF2]">
                      <ShieldAlert className="w-3.5 h-3.5 text-[#F59E0B]" strokeWidth={1.5} />
                      <span>异动铁笼测算</span>
                    </div>
                    <span
                      className={`px-1.5 py-0.5 rounded-[3px] border text-[10px] font-semibold ${riskBadgeStyle(detail.regulatory_headroom.risk_level)}`}
                    >
                      {regulatoryRiskLabel(detail.regulatory_headroom.risk_level)}
                    </span>
                  </div>

                  <div className="grid grid-cols-3 gap-1.5 text-[11px] pt-0.5">
                    <div>
                      <div className="text-[10px] text-[#5C6677]">最紧红线</div>
                      <div className="text-[#E6EBF2] truncate font-medium">
                        {detail.regulatory_headroom.bottleneck_rule}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-[#5C6677]">临界价</div>
                      <div className="mono-num text-[#F59E0B] font-semibold">
                        {formatPriceCents(detail.regulatory_headroom.trigger_price_cents)}
                      </div>
                    </div>
                    <div className="text-right">
                      <div className="text-[10px] text-[#5C6677]">距现价还差</div>
                      <div
                        className={`mono-num font-semibold ${
                          detail.regulatory_headroom.headroom_from_last_pct <= 0
                            ? 'text-[#EE3F4D]'
                            : detail.regulatory_headroom.triggers_if_limit_up_today
                              ? 'text-[#F59E0B]'
                              : 'text-[#18A058]'
                        }`}
                      >
                        {formatSignedPct(detail.regulatory_headroom.headroom_from_last_pct, 2)}
                      </div>
                    </div>
                  </div>
                </div>
              )}

              {/* Intraday Price + VWAP SVG */}
              <IntradaySparkline points={detail.points} />

              {/* 5-Level Bid/Ask Orderbook */}
              <div className="rounded-[4px] border border-[#212731] bg-[#0B0D10] p-1.5">
                <div className="text-[10px] text-[#5C6677] mb-1">五档盘口（价格 / 手）</div>
                <div className="grid grid-cols-2 gap-2 mono-num text-[11px]">
                  <div className="space-y-0.5">
                    {detail.book.bid_prices_cents.map((p, idx) => (
                      <div
                        key={`bid-${idx}`}
                        className="flex items-center justify-between"
                      >
                        <span className="text-[#8C97A8]">买{idx + 1}</span>
                        <span className="text-[#EE3F4D]">
                          {p > 0 ? formatPriceCents(p) : '--'}
                        </span>
                        <span className="text-[#E6EBF2] text-right w-[56px]">
                          {detail.book.bid_vols_lots[idx]}
                        </span>
                      </div>
                    ))}
                  </div>
                  <div className="space-y-0.5 hairline-l pl-2">
                    {detail.book.ask_prices_cents.map((p, idx) => (
                      <div
                        key={`ask-${idx}`}
                        className="flex items-center justify-between"
                      >
                        <span className="text-[#8C97A8]">卖{idx + 1}</span>
                        <span className="text-[#18A058]">
                          {p > 0 ? formatPriceCents(p) : '--'}
                        </span>
                        <span className="text-[#E6EBF2] text-right w-[56px]">
                          {detail.book.ask_vols_lots[idx]}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              </div>

              {/* + Reasons & Concepts */}
              <div className="space-y-1">
                <div className="text-[10px] text-[#5C6677]">+号涨停原因与关联概念</div>
                <div className="flex flex-wrap gap-1">
                  {detail.reasons.map((r) => (
                    <button
                      key={`r-${r}`}
                      type="button"
                      onClick={() => toggleTagFilter(r)}
                      className="px-1.5 py-0.5 rounded-[4px] border border-[#EE3F4D]/35 bg-[#EE3F4D]/10 text-[#EE3F4D] text-[11px] hover:bg-[#EE3F4D]/20 cursor-pointer"
                    >
                      +{r}
                    </button>
                  ))}
                  {detail.concepts.map((c) => (
                    <button
                      key={`c-${c}`}
                      type="button"
                      onClick={() => toggleTagFilter(c)}
                      className="px-1.5 py-0.5 rounded-[4px] border border-[#212731] bg-[#151920] text-[#8C97A8] text-[11px] hover:text-[#E6EBF2] hover:border-[#38BDF8]/45 cursor-pointer"
                    >
                      {c}
                    </button>
                  ))}
                </div>
              </div>
            </>
          )}
        </div>
      </div>

      {/* Bottom section: 7x24 CLS/Eastmoney Breaking Telegraph Stream */}
      <div className="flex-1 min-h-0 flex flex-col" data-testid="telegraph-stream">
        <div className="h-[28px] shrink-0 px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-[#E6EBF2]">
            <Bell className="w-3.5 h-3.5 text-[#EE3F4D]" strokeWidth={1.5} />
            <span>7×24 极速电报·龙头联动</span>
          </div>
          <span className="mono-num text-[10px] text-[#8C97A8]">
            {telegraphs.length} 条快讯
          </span>
        </div>

        <div className="flex-1 min-h-0 piranha-scroll divide-y divide-[#212731]">
          {telegraphs.map((item) => (
            <article key={item.id} className="px-2.5 py-2 hover:bg-[#1B212B]/60">
              <div className="flex items-center justify-between gap-2 text-[10px] mb-0.5">
                <div className="flex items-center gap-1.5">
                  <span className="mono-num text-[#8C97A8]">{item.time_str}</span>
                  <span className="text-[#5C6677]">{item.source}</span>
                  {item.is_red_alert && (
                    <span className="px-1 rounded-[3px] bg-[#EE3F4D]/15 text-[#EE3F4D] border border-[#EE3F4D]/40 font-medium">
                      加红急电
                    </span>
                  )}
                </div>
              </div>
              <h4
                className={`text-[12px] font-medium leading-snug ${
                  item.is_red_alert ? 'text-[#EE3F4D]' : 'text-[#E6EBF2]'
                }`}
              >
                {item.title}
              </h4>
              <p className="text-[11px] text-[#8C97A8] mt-0.5 leading-relaxed">
                {item.content}
              </p>

              <div className="mt-1.5 flex flex-wrap items-center gap-1">
                {item.matched_themes.map((theme) => (
                  <button
                    key={theme}
                    type="button"
                    onClick={() => toggleTagFilter(theme)}
                    className="px-1.5 py-0.5 rounded-[3px] border border-[#38BDF8]/35 bg-[#38BDF8]/10 text-[#38BDF8] text-[10px] hover:bg-[#38BDF8]/20 cursor-pointer"
                  >
                    #{theme}
                  </button>
                ))}
                {item.matched_dragons.map(([code, name, pct]) => (
                  <button
                    key={code}
                    type="button"
                    onClick={() => void selectStock(code)}
                    className="px-1.5 py-0.5 rounded-[3px] border border-[#2D3644] bg-[#0B0D10] text-[10px] text-[#E6EBF2] hover:border-[#EE3F4D]/50 cursor-pointer flex items-center gap-0.5 mono-num"
                  >
                    <span>{name}</span>
                    <span className={pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'}>
                      {formatSignedPct(pct, 1)}
                    </span>
                    <ArrowUpRight className="w-2.5 h-2.5 text-[#8C97A8]" strokeWidth={1.5} />
                  </button>
                ))}
              </div>
            </article>
          ))}
        </div>
      </div>
    </aside>
  );
}
