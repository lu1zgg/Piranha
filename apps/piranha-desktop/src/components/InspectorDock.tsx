import { useEffect, useState } from 'react';
import { ArrowUpRight, ExternalLink } from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import {
  formatPriceCents,
  formatSignedPct,
  regulatoryRiskLabel,
  type ExternalTerminalTarget,
  type IntradayPoint,
  type RegulatoryRiskLevel,
} from '../types/piranha';
import { BoardTag, PanelHeader } from './ui';

function riskTextClass(level: RegulatoryRiskLevel): string {
  switch (level) {
    case 'Triggered':
      return 'text-[var(--up)] font-semibold';
    case 'LimitUpTriggers':
      return 'text-[var(--warn)] font-semibold';
    case 'Approaching':
      return 'text-[var(--focus)] font-medium';
    case 'Safe':
      return 'text-[var(--down)]';
  }
}

function IntradaySparkline({ points }: { points: IntradayPoint[] }) {
  if (points.length < 2) {
    return (
      <div className="pt-2 hairline-t h-[72px] flex items-center justify-center text-[length:var(--fs-xs)] text-[var(--text-3)]">
        暂无分时序列
      </div>
    );
  }

  const width = 320;
  const height = 76;
  const padX = 4;
  const padY = 6;

  const prices = points.flatMap((p) => [p.price_cents, p.vwap_cents]);
  const minP = Math.min(...prices);
  const maxP = Math.max(...prices);
  const span = Math.max(1, maxP - minP);

  const toX = (idx: number) =>
    padX + (idx / (points.length - 1)) * (width - padX * 2);
  const toY = (val: number) =>
    height - padY - ((val - minP) / span) * (height - padY * 2);

  const pricePath = points
    .map(
      (p, i) =>
        `${i === 0 ? 'M' : 'L'}${toX(i).toFixed(1)},${toY(p.price_cents).toFixed(1)}`,
    )
    .join(' ');
  const vwapPath = points
    .map(
      (p, i) =>
        `${i === 0 ? 'M' : 'L'}${toX(i).toFixed(1)},${toY(p.vwap_cents).toFixed(1)}`,
    )
    .join(' ');

  return (
    <section className="pt-2 hairline-t space-y-1">
      <div className="flex items-center justify-between text-[length:var(--fs-xs)] text-[var(--text-3)] mono-num">
        <span>分时 / VWAP</span>
        <span>
          高 {formatPriceCents(maxP)} · 低 {formatPriceCents(minP)}
        </span>
      </div>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="w-full h-[68px] block bg-[var(--bg-canvas)]"
        role="img"
        aria-label="分时价格与均价曲线"
      >
        <line
          x1={padX}
          y1={height / 2}
          x2={width - padX}
          y2={height / 2}
          stroke="var(--line)"
          strokeDasharray="3 3"
          strokeWidth="1"
        />
        <path
          d={vwapPath}
          fill="none"
          stroke="var(--warn)"
          strokeWidth="1.2"
          strokeDasharray="3 2"
        />
        <path d={pricePath} fill="none" stroke="var(--up)" strokeWidth="1.5" />
      </svg>
      <div className="flex items-center justify-between text-[10px] text-[var(--text-3)] mono-num">
        <span>{points[0].minute_hhmm}</span>
        <span>{points[Math.floor(points.length / 2)].minute_hhmm}</span>
        <span>{points[points.length - 1].minute_hhmm}</span>
      </div>
    </section>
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
  const triggerExternalLinkage = useWorkstationStore(
    (s) => s.triggerExternalLinkage,
  );
  const activeTagFilter = useWorkstationStore((s) => s.activeTagFilter);
  const toggleTagFilter = useWorkstationStore((s) => s.toggleTagFilter);
  const selectStock = useWorkstationStore((s) => s.selectStock);

  const [conceptsExpanded, setConceptsExpanded] = useState(false);

  useEffect(() => {
    setConceptsExpanded(false);
  }, [detail?.code]);

  const telegraphs = frame?.telegraphs ?? [];
  const visibleConcepts = detail
    ? conceptsExpanded
      ? detail.concept_tags
      : detail.concept_tags.slice(0, 12)
    : [];

  return (
    <aside
      className="w-[18%] min-w-[264px] max-w-[320px] shrink-0 bg-[var(--bg-pane)] hairline-l flex flex-col h-full overflow-hidden"
      data-testid="inspector-dock"
    >
      {/* Top section: Stock Inspector */}
      <div className="flex-[1.35] min-h-0 flex flex-col hairline-b">
        <PanelHeader
          title="个股检视"
          controls={
            detail ? (
              <div
                className="flex items-center rounded-[3px] border border-[var(--line-strong)] overflow-hidden"
                role="group"
                aria-label="外部终端联动"
              >
                {TERMINALS.map((term, idx) => {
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
                      className={`h-[18px] px-1 text-[10px] flex items-center gap-0.5 cursor-pointer whitespace-nowrap ${
                        idx > 0 ? 'hairline-l' : ''
                      } ${
                        active
                          ? 'bg-[var(--bg-selected)] text-[var(--focus)] font-medium'
                          : 'bg-[var(--bg-pane)] text-[var(--text-2)] hover:text-[var(--text-1)]'
                      }`}
                    >
                      <span>{term.label}</span>
                      <ExternalLink className="w-2.5 h-2.5 shrink-0" strokeWidth={1.5} />
                    </button>
                  );
                })}
              </div>
            ) : undefined
          }
        />

        <div className="flex-1 min-h-0 piranha-scroll px-2.5 py-2 space-y-2">
          {!detail ? (
            <div className="text-[length:var(--fs-sm)] text-[var(--text-3)] py-6 text-center">
              单击任意股票行查看分时、五档盘口与异动测算
            </div>
          ) : (
            <>
              {/* Header line: name code + large 18px mono price & change */}
              <div className="flex items-baseline justify-between gap-2">
                <div className="flex items-baseline gap-1.5 min-w-0">
                  <span
                    className="text-[length:var(--fs-lg)] font-semibold text-[var(--text-1)] truncate"
                    data-testid="inspector-stock-name"
                  >
                    {detail.name}
                  </span>
                  <span
                    className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)] shrink-0"
                    data-testid="inspector-stock-code"
                  >
                    {detail.code}
                  </span>
                  <BoardTag board={detail.board} isSt={detail.is_st} />
                </div>

                <div className="text-right mono-num shrink-0 flex items-baseline gap-1.5">
                  <span
                    className={`text-[18px] leading-none font-semibold ${
                      detail.change_pct >= 0
                        ? 'text-[var(--up)]'
                        : 'text-[var(--down)]'
                    }`}
                  >
                    {formatPriceCents(detail.last_cents)}
                  </span>
                  <span
                    className={`text-[length:var(--fs-xs)] font-semibold ${
                      detail.change_pct >= 0
                        ? 'text-[var(--up)]'
                        : 'text-[var(--down)]'
                    }`}
                  >
                    {formatSignedPct(detail.change_pct, 2)}
                  </span>
                </div>
              </div>

              {/* 2-column key/value grid */}
              <div className="grid grid-cols-2 gap-x-3 gap-y-0.5 text-[length:var(--fs-xs)] pt-1.5 hairline-t">
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">板块</span>
                  <span className="text-[var(--text-2)] truncate text-right">
                    {detail.industry_l3 || '--'}
                  </span>
                </div>
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">地域</span>
                  <span className="text-[var(--text-2)] truncate text-right">
                    {detail.province_city || '--'}
                  </span>
                </div>
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">流值</span>
                  <span className="mono-num text-[var(--text-1)] text-right">
                    {detail.float_mkt_cap_yi.toFixed(1)}亿
                  </span>
                </div>
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">90日龙头</span>
                  <span className="mono-num text-[var(--text-1)] text-right">
                    {detail.gene.dragon_lead_count_90d}次
                  </span>
                </div>
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">封板胜率</span>
                  <span className="mono-num text-[var(--text-1)] text-right">
                    {detail.gene.seal_win_rate_pct.toFixed(0)}%
                  </span>
                </div>
                <div className="flex items-center justify-between gap-1">
                  <span className="text-[var(--text-3)] shrink-0">次日溢价</span>
                  <span
                    className={`mono-num text-right ${
                      detail.gene.next_day_premium_avg_pct >= 0
                        ? 'text-[var(--up)]'
                        : 'text-[var(--down)]'
                    }`}
                  >
                    {formatSignedPct(detail.gene.next_day_premium_avg_pct, 1)}
                  </span>
                </div>
              </div>

              {/* Regulatory Headroom (hairline section, no card box) */}
              {detail.regulatory_headroom && (
                <section
                  className="pt-2 hairline-t space-y-1"
                  data-testid="inspector-regulatory-gauge"
                >
                  <div className="flex items-center justify-between gap-2 text-[length:var(--fs-xs)]">
                    <span className="text-[var(--text-3)]">异动铁笼测算</span>
                    <span
                      className={riskTextClass(
                        detail.regulatory_headroom.risk_level,
                      )}
                    >
                      {regulatoryRiskLabel(
                        detail.regulatory_headroom.risk_level,
                      )}
                    </span>
                  </div>

                  <div className="grid grid-cols-3 gap-1.5 text-[length:var(--fs-xs)]">
                    <div>
                      <div className="text-[10px] text-[var(--text-3)]">
                        最紧红线
                      </div>
                      <div className="text-[var(--text-1)] truncate">
                        {detail.regulatory_headroom.bottleneck_rule}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-[var(--text-3)]">
                        临界价
                      </div>
                      <div className="mono-num text-[var(--warn)] font-semibold">
                        {formatPriceCents(
                          detail.regulatory_headroom.trigger_price_cents,
                        )}
                      </div>
                    </div>
                    <div className="text-right">
                      <div className="text-[10px] text-[var(--text-3)]">
                        距现价还差
                      </div>
                      <div
                        className={`mono-num font-semibold ${
                          detail.regulatory_headroom.headroom_from_last_pct <= 0
                            ? 'text-[var(--up)]'
                            : detail.regulatory_headroom
                                  .triggers_if_limit_up_today
                              ? 'text-[var(--warn)]'
                              : 'text-[var(--down)]'
                        }`}
                      >
                        {formatSignedPct(
                          detail.regulatory_headroom.headroom_from_last_pct,
                          2,
                        )}
                      </div>
                    </div>
                  </div>
                </section>
              )}

              {/* Limit-up Reasons as plain clickable text */}
              <section className="pt-2 hairline-t space-y-0.5">
                <div className="text-[length:var(--fs-xs)] text-[var(--text-3)]">
                  涨停原因
                </div>
                {detail.reasons.length > 0 ? (
                  <div className="text-[length:var(--fs-sm)] leading-snug">
                    {detail.reasons.map((r, idx) => (
                      <span key={`r-${r}`}>
                        {idx > 0 && (
                          <span className="text-[var(--text-3)]"> + </span>
                        )}
                        <button
                          type="button"
                          onClick={() => toggleTagFilter(r)}
                          className={`bg-transparent border-0 p-0 cursor-pointer hover:underline text-left ${
                            activeTagFilter === r
                              ? 'text-[var(--focus)] font-medium'
                              : 'text-[var(--text-1)]'
                          }`}
                        >
                          {r}
                        </button>
                      </span>
                    ))}
                  </div>
                ) : (
                  <div className="text-[length:var(--fs-xs)] text-[var(--text-3)]">
                    --
                  </div>
                )}
              </section>

              {/* Ranked THS Concepts vertical list */}
              <section
                className="pt-2 hairline-t space-y-0.5"
                data-testid="inspector-concepts-list"
              >
                <div className="flex items-center justify-between text-[length:var(--fs-xs)] text-[var(--text-3)]">
                  <span>概念</span>
                  <span className="mono-num">{detail.concept_tags.length}</span>
                </div>

                {visibleConcepts.length === 0 ? (
                  <div className="text-[length:var(--fs-xs)] text-[var(--text-3)]">
                    --
                  </div>
                ) : (
                  <div>
                    {visibleConcepts.map((tag) => {
                      const pctColor =
                        tag.change_pct > 0
                          ? 'text-[var(--up)]'
                          : tag.change_pct < 0
                            ? 'text-[var(--down)]'
                            : 'text-[var(--text-3)]';
                      return (
                        <button
                          key={tag.name}
                          type="button"
                          onClick={() => toggleTagFilter(tag.name)}
                          className="w-full h-[20px] flex items-center gap-1.5 text-[length:var(--fs-xs)] bg-transparent border-0 px-1 -mx-1 hover:bg-[var(--bg-hover)] cursor-pointer text-left"
                        >
                          <span
                            className={`truncate ${
                              activeTagFilter === tag.name
                                ? 'text-[var(--focus)] font-medium'
                                : tag.is_reason
                                  ? 'text-[var(--text-1)] font-medium'
                                  : 'text-[var(--text-2)]'
                            }`}
                          >
                            {tag.name}
                          </span>
                          <span
                            aria-hidden="true"
                            className="flex-1 border-b border-dotted border-[var(--line-strong)] min-w-[8px] translate-y-[2px]"
                          />
                          <span
                            className={`mono-num shrink-0 ${pctColor}`}
                          >
                            {formatSignedPct(tag.change_pct, 2)}
                          </span>
                          <span className="mono-num text-[var(--text-3)] shrink-0 w-[34px] text-right">
                            涨停{tag.limit_up_count}
                          </span>
                        </button>
                      );
                    })}

                    {detail.concept_tags.length > 12 && (
                      <button
                        type="button"
                        onClick={() => setConceptsExpanded((v) => !v)}
                        data-testid="inspector-concepts-expand"
                        className="mt-1 bg-transparent border-0 p-0 text-[length:var(--fs-xs)] text-[var(--focus)] hover:underline cursor-pointer mono-num"
                      >
                        {conceptsExpanded
                          ? '收起'
                          : `全部 ${detail.concept_tags.length}`}
                      </button>
                    )}
                  </div>
                )}
              </section>

              {/* Intraday Price + VWAP SVG */}
              <IntradaySparkline points={detail.points} />

              {/* 5-Level Bid/Ask Orderbook (hairline section, no card box) */}
              <section className="pt-2 hairline-t">
                <div className="text-[length:var(--fs-xs)] text-[var(--text-3)] mb-1">
                  五档盘口（价格 / 手）
                </div>
                <div className="grid grid-cols-2 gap-2 mono-num text-[length:var(--fs-xs)]">
                  <div className="space-y-0.5">
                    {detail.book.bid_prices_cents.map((p, idx) => (
                      <div
                        key={`bid-${idx}`}
                        className="flex items-center justify-between"
                      >
                        <span className="text-[var(--text-3)]">
                          买{idx + 1}
                        </span>
                        <span className="text-[var(--up)]">
                          {p > 0 ? formatPriceCents(p) : '--'}
                        </span>
                        <span className="text-[var(--text-1)] text-right w-[46px]">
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
                        <span className="text-[var(--text-3)]">
                          卖{idx + 1}
                        </span>
                        <span className="text-[var(--down)]">
                          {p > 0 ? formatPriceCents(p) : '--'}
                        </span>
                        <span className="text-[var(--text-1)] text-right w-[46px]">
                          {detail.book.ask_vols_lots[idx]}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              </section>
            </>
          )}
        </div>
      </div>

      {/* Bottom section: 7x24 Telegraph Stream */}
      <div
        className="flex-1 min-h-0 flex flex-col"
        data-testid="telegraph-stream"
      >
        <PanelHeader
          title="7×24 极速电报"
          count={`${telegraphs.length} 条`}
        />

        <div className="flex-1 min-h-0 piranha-scroll divide-y divide-[var(--line)]">
          {telegraphs.map((item) => (
            <article
              key={item.id}
              className="px-2.5 py-2 hover:bg-[var(--bg-hover)]"
            >
              <div className="flex items-center gap-1.5 text-[length:var(--fs-xs)] mb-0.5">
                <span className="mono-num text-[var(--text-3)]">
                  {item.time_str}
                </span>
                <span className="text-[var(--text-3)]">{item.source}</span>
                {item.is_red_alert && (
                  <span className="text-[var(--up)] font-medium">加红</span>
                )}
              </div>
              <h4
                className={`text-[length:var(--fs-sm)] font-medium leading-snug ${
                  item.is_red_alert
                    ? 'text-[var(--up)]'
                    : 'text-[var(--text-1)]'
                }`}
              >
                {item.title}
              </h4>
              <p className="text-[length:var(--fs-xs)] text-[var(--text-2)] mt-0.5 leading-relaxed">
                {item.content}
              </p>

              {(item.matched_themes.length > 0 ||
                item.matched_dragons.length > 0) && (
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[length:var(--fs-xs)]">
                  {item.matched_themes.map((theme) => (
                    <button
                      key={theme}
                      type="button"
                      onClick={() => toggleTagFilter(theme)}
                      className="bg-transparent border-0 p-0 text-[var(--focus)] hover:underline cursor-pointer"
                    >
                      #{theme}
                    </button>
                  ))}
                  {item.matched_dragons.map(([code, name, pct]) => (
                    <button
                      key={code}
                      type="button"
                      onClick={() => void selectStock(code)}
                      className="bg-transparent border-0 p-0 text-[var(--text-1)] hover:underline cursor-pointer inline-flex items-center gap-0.5 mono-num"
                    >
                      <span>{name}</span>
                      <span
                        className={
                          pct >= 0
                            ? 'text-[var(--up)]'
                            : 'text-[var(--down)]'
                        }
                      >
                        {formatSignedPct(pct, 1)}
                      </span>
                      <ArrowUpRight
                        className="w-2.5 h-2.5 text-[var(--text-3)]"
                        strokeWidth={1.5}
                      />
                    </button>
                  ))}
                </div>
              )}
            </article>
          ))}
        </div>
      </div>
    </aside>
  );
}
