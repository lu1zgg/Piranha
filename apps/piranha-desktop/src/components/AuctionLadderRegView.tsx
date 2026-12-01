import {
  Clock,
  Crown,
  Layers,
  ShieldAlert,
} from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import {
  boardShortLabel,
  dragonRoleLabel,
  formatPriceCents,
  formatSignedPct,
  formatYuan,
  regulatoryRiskLabel,
  sealGradeLabel,
  type DragonRole,
  type RegulatoryRiskLevel,
  type SecondarySubTab,
} from '../types/piranha';

function fmtFiniteFixed(value: number, digits: number): string {
  return Number.isFinite(value) ? value.toFixed(digits) : '--';
}

function regRiskClasses(level: RegulatoryRiskLevel): string {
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

function roleBadgeClasses(role: DragonRole): string {
  switch (role) {
    case 'SpaceDragon':
      return 'bg-[#EE3F4D]/20 text-[#EE3F4D] border-[#EE3F4D]/55';
    case 'CutoffDragon':
      return 'bg-[#F59E0B]/20 text-[#F59E0B] border-[#F59E0B]/50';
    case 'IntradayDragon':
      return 'bg-[#EE3F4D]/12 text-[#EE3F4D] border-[#EE3F4D]/35';
    case 'ElasticDragon20':
      return 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40';
    case 'CapacityCore':
      return 'bg-[#38BDF8]/15 text-[#38BDF8] border-[#38BDF8]/40';
    case 'Follower':
      return 'bg-[#151920] text-[#8C97A8] border-[#212731]';
  }
}

export function AuctionLadderRegView() {
  const frame = useWorkstationStore((s) => s.frame);
  const activeSubTab = useWorkstationStore((s) => s.activeSubTab);
  const setActiveSubTab = useWorkstationStore((s) => s.setActiveSubTab);
  const filterSt = useWorkstationStore((s) => s.filterSt);
  const selectedStockCode = useWorkstationStore((s) => s.selectedStockCode);
  const selectStock = useWorkstationStore((s) => s.selectStock);

  if (!frame) {
    return (
      <div className="flex-1 flex items-center justify-center text-[#8C97A8]">
        正在加载监管监控与连板天梯...
      </div>
    );
  }

  const regRows = frame.regulatory_watch.filter((r) => !(filterSt && r.is_st));
  const auctionRows = frame.auction_rows.filter((r) => !(filterSt && r.is_st));

  const subTabs: { id: SecondarySubTab; label: string; count: number; icon: typeof ShieldAlert }[] = [
    {
      id: 'regulatory',
      label: '监管监控·异动铁笼倒计时测算',
      count: regRows.length,
      icon: ShieldAlert,
    },
    {
      id: 'ladder',
      label: '连板天梯与涨停基因卡片',
      count: frame.limit_up_cards.filter((c) => !(filterSt && c.is_st)).length,
      icon: Crown,
    },
    {
      id: 'auction',
      label: '09:15–09:25 集合竞价监控',
      count: auctionRows.length,
      icon: Clock,
    },
  ];

  return (
    <div
      className="flex-1 min-w-0 flex flex-col bg-[#101318] h-full overflow-hidden"
      data-testid="auction-ladder-reg-view"
    >
      {/* Sub-navigation bar */}
      <div className="h-[34px] shrink-0 bg-[#151920] hairline-b px-2.5 flex items-center justify-between gap-2">
        <div className="flex items-center gap-1" role="tablist" aria-label="F2功能子视图">
          {subTabs.map((sub) => {
            const Icon = sub.icon;
            const active = activeSubTab === sub.id;
            return (
              <button
                key={sub.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setActiveSubTab(sub.id)}
                data-testid={`f2-subtab-${sub.id}`}
                className={`h-[24px] px-2.5 rounded-[4px] border text-[12px] font-medium flex items-center gap-1.5 cursor-pointer transition-colors ${
                  active
                    ? 'bg-[#1F2735] border-[#38BDF8]/55 text-[#E6EBF2]'
                    : 'bg-transparent border-transparent text-[#8C97A8] hover:bg-[#1B212B] hover:text-[#E6EBF2]'
                }`}
              >
                <Icon className="w-3.5 h-3.5" strokeWidth={1.5} />
                <span>{sub.label}</span>
                <span className="mono-num text-[10px] px-1 rounded-[3px] bg-[#0B0D10] text-[#8C97A8] border border-[#212731]">
                  {sub.count}
                </span>
              </button>
            );
          })}
        </div>

        <div className="text-[11px] text-[#8C97A8] hidden md:flex items-center gap-2 mono-num">
          <span>沪深主板/双创 10日+100% · 30日+200%</span>
          <span className="text-[#5C6677]">|</span>
          <span className="text-[#F59E0B]">北交所 10日+150%</span>
        </div>
      </div>

      {/* Sub-tab 1: Regulatory Monitoring Table */}
      {activeSubTab === 'regulatory' && (
        <div className="flex-1 min-h-0 piranha-scroll" data-testid="regulatory-monitor-table">
          <table className="w-full border-collapse text-left text-[12px]">
            <thead className="sticky top-0 z-10 bg-[#0B0D10] text-[#8C97A8] text-[11px]">
              <tr className="hairline-b">
                <th className="py-1.5 px-2.5 font-medium">标的 / 板块</th>
                <th className="py-1.5 px-2 font-medium text-right">现价 / 涨幅</th>
                <th className="py-1.5 px-2 font-medium text-right">连板</th>
                <th className="py-1.5 px-2 font-medium text-right">10日偏离 / 红线</th>
                <th className="py-1.5 px-2 font-medium text-right">30日偏离 / 红线</th>
                <th className="py-1.5 px-2 font-medium text-right">10日异动次数</th>
                <th className="py-1.5 px-2 font-medium">最紧瓶颈规则</th>
                <th className="py-1.5 px-2 font-medium text-right">临界价</th>
                <th className="py-1.5 px-2 font-medium text-right">距现价还差</th>
                <th className="py-1.5 px-2.5 font-medium text-right">监管风险</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#212731]">
              {regRows.map((row) => {
                const isSelected = selectedStockCode === row.code;
                return (
                  <tr
                    key={row.code}
                    onClick={() => void selectStock(row.code)}
                    data-testid={`reg-row-${row.code}`}
                    className={`cursor-pointer transition-colors ${
                      isSelected ? 'bg-[#1F2735]' : 'hover:bg-[#1B212B]'
                    }`}
                  >
                    <td className="py-2 px-2.5">
                      <div className="flex items-center gap-1.5">
                        <span className="font-semibold text-[#E6EBF2]">{row.name}</span>
                        <span className="mono-num text-[11px] text-[#8C97A8]">{row.code}</span>
                        <span
                          className={`px-1 rounded-[3px] border text-[10px] mono-num ${
                            row.board === 'Bse30' ||
                            row.board === 'ChiNext20' ||
                            row.board === 'Star20'
                              ? 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40'
                              : 'bg-[#151920] text-[#8C97A8] border-[#212731]'
                          }`}
                        >
                          {boardShortLabel(row.board)}
                        </span>
                      </div>
                      <div className="text-[10px] text-[#5C6677] mt-0.5 truncate max-w-[200px]">
                        {row.industry_l3} · {row.reasons.join(' + ')}
                      </div>
                    </td>

                    <td className="py-2 px-2 text-right mono-num">
                      <div className="text-[#E6EBF2] font-medium">
                        {formatPriceCents(row.last_cents)}
                      </div>
                      <div
                        className={`text-[11px] font-semibold ${
                          row.change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                        }`}
                      >
                        {formatSignedPct(row.change_pct, 2)}
                      </div>
                    </td>

                    <td className="py-2 px-2 text-right mono-num">
                      <span className="px-1.5 py-0.5 rounded-[3px] bg-[#EE3F4D]/15 text-[#EE3F4D] border border-[#EE3F4D]/40 text-[11px] font-semibold">
                        {row.continuous_boards}板
                      </span>
                    </td>

                    <td className="py-2 px-2 text-right mono-num">
                      <span
                        className={
                          row.dev_10d_pct >= row.threshold_10d_pct * 0.9
                            ? 'text-[#EE3F4D] font-semibold'
                            : 'text-[#E6EBF2]'
                        }
                      >
                        +{fmtFiniteFixed(row.dev_10d_pct, 1)}%
                      </span>
                      <span className="text-[#5C6677]">
                        {' '}
                        / {fmtFiniteFixed(row.threshold_10d_pct, 0)}%
                      </span>
                    </td>

                    <td className="py-2 px-2 text-right mono-num">
                      <span className="text-[#E6EBF2]">+{fmtFiniteFixed(row.dev_30d_pct, 1)}%</span>
                      <span className="text-[#5C6677]">
                        {' '}
                        / {fmtFiniteFixed(row.threshold_30d_pct, 0)}%
                      </span>
                    </td>

                    <td className="py-2 px-2 text-right mono-num">
                      <span
                        className={
                          row.abnormal_count_10d >= row.abnormal_count_limit
                            ? 'text-[#EE3F4D] font-semibold'
                            : row.abnormal_count_10d + 1 >= row.abnormal_count_limit
                              ? 'text-[#F59E0B] font-semibold'
                              : 'text-[#E6EBF2]'
                        }
                      >
                        {row.abnormal_count_10d}/{row.abnormal_count_limit}
                      </span>
                    </td>

                    <td className="py-2 px-2 text-[11px] text-[#E6EBF2]">
                      {row.bottleneck_rule}
                    </td>

                    <td className="py-2 px-2 text-right mono-num font-semibold text-[#F59E0B]">
                      {formatPriceCents(row.trigger_price_cents)}
                    </td>

                    <td className="py-2 px-2 text-right mono-num font-semibold">
                      <span
                        className={
                          row.headroom_from_last_pct <= 0
                            ? 'text-[#EE3F4D]'
                            : row.triggers_if_limit_up_today
                              ? 'text-[#F59E0B]'
                              : 'text-[#18A058]'
                        }
                      >
                        {formatSignedPct(row.headroom_from_last_pct, 2)}
                      </span>
                    </td>

                    <td className="py-2 px-2.5 text-right">
                      <span
                        className={`inline-block px-1.5 py-0.5 rounded-[4px] border text-[11px] font-semibold ${regRiskClasses(row.risk_level)}`}
                      >
                        {regulatoryRiskLabel(row.risk_level)}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {/* Sub-tab 2: Continuous Board Ladder & Limit-Up Gene Cards */}
      {activeSubTab === 'ladder' && (
        <div className="flex-1 min-h-0 piranha-scroll p-2.5 space-y-2.5" data-testid="board-ladder-view">
          {frame.board_ladder.map((tier) => {
            const stocks = tier.stocks.filter((s) => !(filterSt && s.is_st));
            if (stocks.length === 0) return null;

            return (
              <section
                key={tier.board_height}
                className="rounded-[4px] border border-[#212731] bg-[#0B0D10]"
              >
                <div className="h-[30px] px-2.5 bg-[#151920] hairline-b flex items-center justify-between">
                  <div className="flex items-center gap-2">
                    <Layers className="w-3.5 h-3.5 text-[#EE3F4D]" strokeWidth={1.5} />
                    <span className="text-[12px] font-semibold text-[#E6EBF2]">
                      {tier.board_height === 1 ? '首板' : `${tier.board_height}连板`}
                    </span>
                    <span className="mono-num text-[11px] text-[#8C97A8]">
                      {stocks.length} 只
                    </span>
                  </div>
                  <div className="mono-num text-[11px] text-[#8C97A8]">
                    晋级率{' '}
                    <span className="text-[#EE3F4D] font-semibold">
                      {fmtFiniteFixed(tier.promotion_rate_pct, 1)}%
                    </span>
                  </div>
                </div>

                <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-px bg-[#212731]">
                  {stocks.map((card) => {
                    const isSelected = selectedStockCode === card.code;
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
                        className={`p-2.5 cursor-pointer transition-colors ${
                          isSelected ? 'bg-[#1F2735]' : 'bg-[#101318] hover:bg-[#1B212B]'
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span className="text-[13px] font-semibold text-[#E6EBF2] truncate">
                              {card.name}
                            </span>
                            <span className="mono-num text-[11px] text-[#8C97A8]">
                              {card.code}
                            </span>
                            <span
                              className={`px-1 py-0 rounded-[3px] border text-[10px] font-medium ${roleBadgeClasses(card.dragon_role)}`}
                            >
                              {dragonRoleLabel(card.dragon_role)}
                            </span>
                          </div>
                          <span className="mono-num text-[11px] font-bold px-1.5 py-0.5 rounded-[3px] border border-[#EE3F4D]/45 bg-[#EE3F4D]/15 text-[#EE3F4D]">
                            {sealGradeLabel(card.grade)}级
                          </span>
                        </div>

                        <div className="mt-1.5 grid grid-cols-3 gap-2 mono-num text-[11px]">
                          <div>
                            <div className="text-[10px] text-[#5C6677]">首封 / 炸板</div>
                            <div className="text-[#E6EBF2]">
                              {card.first_seal_time} · {card.open_count}次
                            </div>
                          </div>
                          <div>
                            <div className="text-[10px] text-[#5C6677]">买一封单</div>
                            <div className="text-[#EE3F4D] font-semibold">
                              {formatYuan(card.seal_amount_yuan)}
                            </div>
                          </div>
                          <div className="text-right">
                            <div className="text-[10px] text-[#5C6677]">流值 / 封流比</div>
                            <div className="text-[#E6EBF2]">
                              {fmtFiniteFixed(card.float_mkt_cap_yi, 1)}亿 ·{' '}
                              {fmtFiniteFixed(card.seal_float_ratio_pct, 1)}%
                            </div>
                          </div>
                        </div>

                        <div className="mt-1.5 flex items-center justify-between gap-2 text-[10px] text-[#8C97A8]">
                          <span className="truncate">
                            {card.industry_l3} · {card.reasons.join(' + ')}
                          </span>
                          <span className="mono-num shrink-0 text-[#8C97A8]">
                            胜率 {fmtFiniteFixed(card.gene.seal_win_rate_pct, 0)}%
                          </span>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </section>
            );
          })}
        </div>
      )}

      {/* Sub-tab 3: 09:15-09:25 Call Auction Monitoring */}
      {activeSubTab === 'auction' && (
        <div className="flex-1 min-h-0 piranha-scroll" data-testid="call-auction-table">
          <table className="w-full border-collapse text-left text-[12px]">
            <thead className="sticky top-0 z-10 bg-[#0B0D10] text-[#8C97A8] text-[11px]">
              <tr className="hairline-b">
                <th className="py-1.5 px-2.5 font-medium">标的</th>
                <th className="py-1.5 px-2 font-medium text-right">撮合价</th>
                <th className="py-1.5 px-2 font-medium text-right">竞价开幅</th>
                <th className="py-1.5 px-2 font-medium text-right">已匹配金额</th>
                <th className="py-1.5 px-2 font-medium text-right">未匹配买额</th>
                <th className="py-1.5 px-2 font-medium text-right">未匹配卖额</th>
                <th className="py-1.5 px-2 font-medium text-right">09:20 留存率</th>
                <th className="py-1.5 px-2.5 font-medium text-right">竞价信号</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[#212731]">
              {auctionRows.map((row) => {
                const isSelected = selectedStockCode === row.code;
                const signalTone =
                  row.signal_tag === '核按钮'
                    ? 'bg-[#18A058]/15 text-[#18A058] border-[#18A058]/45'
                    : row.signal_tag === '弱转强'
                      ? 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/45'
                      : 'bg-[#EE3F4D]/15 text-[#EE3F4D] border-[#EE3F4D]/45';
                return (
                  <tr
                    key={row.code}
                    onClick={() => void selectStock(row.code)}
                    className={`cursor-pointer transition-colors ${
                      isSelected ? 'bg-[#1F2735]' : 'hover:bg-[#1B212B]'
                    }`}
                  >
                    <td className="py-2 px-2.5">
                      <span className="font-semibold text-[#E6EBF2] mr-1.5">{row.name}</span>
                      <span className="mono-num text-[11px] text-[#8C97A8]">{row.code}</span>
                    </td>
                    <td className="py-2 px-2 text-right mono-num text-[#E6EBF2]">
                      {formatPriceCents(row.match_price_cents)}
                    </td>
                    <td
                      className={`py-2 px-2 text-right mono-num font-semibold ${
                        row.open_change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                      }`}
                    >
                      {formatSignedPct(row.open_change_pct, 2)}
                    </td>
                    <td className="py-2 px-2 text-right mono-num text-[#E6EBF2]">
                      {formatYuan(row.matched_yuan)}
                    </td>
                    <td className="py-2 px-2 text-right mono-num text-[#EE3F4D]">
                      {row.unmatched_bid_yuan > 0 ? formatYuan(row.unmatched_bid_yuan) : '--'}
                    </td>
                    <td className="py-2 px-2 text-right mono-num text-[#18A058]">
                      {row.unmatched_ask_yuan > 0 ? formatYuan(row.unmatched_ask_yuan) : '--'}
                    </td>
                    <td className="py-2 px-2 text-right mono-num text-[#E6EBF2]">
                      {fmtFiniteFixed(row.retention_after_0920_pct, 1)}%
                    </td>
                    <td className="py-2 px-2.5 text-right">
                      <span
                        className={`inline-block px-1.5 py-0.5 rounded-[4px] border text-[11px] font-medium ${signalTone}`}
                      >
                        {row.signal_tag}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
