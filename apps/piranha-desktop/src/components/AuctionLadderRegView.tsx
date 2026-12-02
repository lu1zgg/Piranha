import { useMemo } from 'react';
import {
  matchesTagFilter,
  useWorkstationStore,
} from '../stores/useWorkstationStore';
import {
  boardShortLabel,
  dragonRoleLabel,
  formatPriceCents,
  formatSignedPct,
  formatYuan,
  regulatoryRiskLabel,
  type CallAuctionRow,
  type LimitUpGeneCard,
  type RegulatoryMonitorRow,
  type RegulatoryRiskLevel,
  type SecondarySubTab,
} from '../types/piranha';
import { BoardTag, ConceptText, DataTable, Grade, type Column } from './ui';

function fmtFiniteFixed(value: number, digits: number): string {
  return Number.isFinite(value) ? value.toFixed(digits) : '--';
}

function regRiskTextClass(level: RegulatoryRiskLevel): string {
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

function auctionSignalTextClass(signalTag: string): string {
  if (signalTag === '核按钮') return 'text-[var(--down)] font-medium';
  if (signalTag === '诱多撤单' || signalTag === '弱转强') {
    return 'text-[var(--warn)] font-medium';
  }
  if (signalTag === '竞价抢筹') return 'text-[var(--up)] font-medium';
  return 'text-[var(--text-2)]';
}

const REG_COLUMNS: Column<RegulatoryMonitorRow>[] = [
  {
    key: 'target',
    header: '标的',
    width: 'minmax(145px, 1.3fr)',
    sortValue: (r) => r.name,
    render: (row) => {
      const isSpecialBoard =
        row.board === 'Bse30' ||
        row.board === 'ChiNext20' ||
        row.board === 'Star20';
      return (
        <div className="flex items-center gap-1.5 min-w-0 w-full">
          <span className="font-medium text-[var(--text-1)] truncate">
            {row.name}
          </span>
          <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)] shrink-0">
            {row.code}
          </span>
          <span
            className={`mono-num text-[length:var(--fs-xs)] shrink-0 ${
              isSpecialBoard ? 'text-[var(--warn)]' : 'text-[var(--text-3)]'
            }`}
          >
            {boardShortLabel(row.board)}
          </span>
        </div>
      );
    },
  },
  {
    key: 'last',
    header: '现价',
    width: 56,
    align: 'right',
    sortValue: (r) => r.last_cents,
    render: (row) => (
      <span className="mono-num text-[var(--text-1)]">
        {formatPriceCents(row.last_cents)}
      </span>
    ),
  },
  {
    key: 'change_pct',
    header: '涨幅',
    width: 62,
    align: 'right',
    sortValue: (r) => r.change_pct,
    render: (row) => (
      <span
        className={`mono-num font-medium ${
          row.change_pct >= 0 ? 'text-[var(--up)]' : 'text-[var(--down)]'
        }`}
      >
        {formatSignedPct(row.change_pct, 2)}
      </span>
    ),
  },
  {
    key: 'boards',
    header: '连板',
    width: 44,
    align: 'right',
    sortValue: (r) => r.continuous_boards,
    render: (row) => (
      <span className="mono-num text-[var(--up)] font-medium">
        {row.continuous_boards}板
      </span>
    ),
  },
  {
    key: 'dev_10d',
    header: '10日偏离',
    width: 92,
    align: 'right',
    sortValue: (r) => r.dev_10d_pct,
    render: (row) => (
      <span className="mono-num whitespace-nowrap">
        <span
          className={
            row.dev_10d_pct >= row.threshold_10d_pct * 0.9
              ? 'text-[var(--up)] font-semibold'
              : 'text-[var(--text-1)]'
          }
        >
          +{fmtFiniteFixed(row.dev_10d_pct, 1)}%
        </span>
        <span className="text-[var(--text-3)]">
          /{fmtFiniteFixed(row.threshold_10d_pct, 0)}%
        </span>
      </span>
    ),
  },
  {
    key: 'dev_30d',
    header: '30日偏离',
    width: 92,
    align: 'right',
    sortValue: (r) => r.dev_30d_pct,
    render: (row) => (
      <span className="mono-num whitespace-nowrap">
        <span className="text-[var(--text-1)]">
          +{fmtFiniteFixed(row.dev_30d_pct, 1)}%
        </span>
        <span className="text-[var(--text-3)]">
          /{fmtFiniteFixed(row.threshold_30d_pct, 0)}%
        </span>
      </span>
    ),
  },
  {
    key: 'abnormal',
    header: '异动',
    width: 42,
    align: 'right',
    sortValue: (r) => r.abnormal_count_10d,
    render: (row) => (
      <span
        className={`mono-num ${
          row.abnormal_count_10d >= row.abnormal_count_limit
            ? 'text-[var(--up)] font-semibold'
            : row.abnormal_count_10d + 1 >= row.abnormal_count_limit
              ? 'text-[var(--warn)] font-semibold'
              : 'text-[var(--text-2)]'
        }`}
      >
        {row.abnormal_count_10d}/{row.abnormal_count_limit}
      </span>
    ),
  },
  {
    key: 'bottleneck',
    header: '瓶颈规则',
    width: 'minmax(96px, 1fr)',
    render: (row) => (
      <span className="text-[var(--text-2)] truncate">
        {row.bottleneck_rule}
      </span>
    ),
  },
  {
    key: 'trigger_price',
    header: '临界价',
    width: 58,
    align: 'right',
    sortValue: (r) => r.trigger_price_cents,
    render: (row) => (
      <span className="mono-num font-semibold text-[var(--warn)]">
        {formatPriceCents(row.trigger_price_cents)}
      </span>
    ),
  },
  {
    key: 'headroom',
    header: '距现价还差',
    width: 72,
    align: 'right',
    sortValue: (r) => r.headroom_from_last_pct,
    render: (row) => (
      <span
        className={`mono-num font-semibold ${
          row.headroom_from_last_pct <= 0
            ? 'text-[var(--up)]'
            : row.triggers_if_limit_up_today
              ? 'text-[var(--warn)]'
              : 'text-[var(--down)]'
        }`}
      >
        {formatSignedPct(row.headroom_from_last_pct, 2)}
      </span>
    ),
  },
  {
    key: 'risk',
    header: '监管风险',
    width: 76,
    align: 'right',
    sortValue: (r) => r.risk_level,
    render: (row) => (
      <span className={regRiskTextClass(row.risk_level)}>
        {regulatoryRiskLabel(row.risk_level)}
      </span>
    ),
  },
];

const LADDER_COLUMNS: Column<LimitUpGeneCard>[] = [
  {
    key: 'name',
    header: '名称',
    width: 'minmax(96px, 1.1fr)',
    sortValue: (r) => r.name,
    render: (row) => (
      <div className="flex items-center gap-1 min-w-0 w-full">
        <span className="font-medium text-[var(--text-1)] truncate">
          {row.name}
        </span>
        <BoardTag board={row.board} isSt={row.is_st} />
      </div>
    ),
  },
  {
    key: 'role',
    header: '角色',
    width: 86,
    sortValue: (r) => r.dragon_role,
    render: (row) => (
      <span
        className={`truncate ${
          row.dragon_role === 'SpaceDragon'
            ? 'text-[var(--up)] font-medium'
            : 'text-[var(--text-2)]'
        }`}
      >
        {dragonRoleLabel(row.dragon_role)}
      </span>
    ),
  },
  {
    key: 'grade',
    header: '级',
    width: 28,
    align: 'center',
    sortValue: (r) => r.grade,
    render: (row) => <Grade grade={row.grade} />,
  },
  {
    key: 'first_seal',
    header: '首封',
    width: 64,
    align: 'right',
    sortValue: (r) => r.first_seal_time,
    render: (row) => (
      <span className="mono-num text-[var(--text-2)]">
        {row.first_seal_time}
      </span>
    ),
  },
  {
    key: 'open_count',
    header: '炸板',
    width: 38,
    align: 'right',
    sortValue: (r) => r.open_count,
    render: (row) => (
      <span
        className={`mono-num ${
          row.open_count >= 3
            ? 'text-[var(--warn)] font-semibold'
            : row.open_count > 0
              ? 'text-[var(--text-1)]'
              : 'text-[var(--text-3)]'
        }`}
      >
        {row.open_count}
      </span>
    ),
  },
  {
    key: 'seal_amount',
    header: '封单',
    width: 68,
    align: 'right',
    sortValue: (r) => r.seal_amount_yuan,
    render: (row) => (
      <span className="mono-num text-[var(--up)] font-medium">
        {formatYuan(row.seal_amount_yuan)}
      </span>
    ),
  },
  {
    key: 'seal_float_ratio',
    header: '封流比',
    width: 54,
    align: 'right',
    sortValue: (r) => r.seal_float_ratio_pct,
    render: (row) => (
      <span className="mono-num text-[var(--text-2)]">
        {fmtFiniteFixed(row.seal_float_ratio_pct, 1)}%
      </span>
    ),
  },
  {
    key: 'float_cap',
    header: '流值',
    width: 56,
    align: 'right',
    sortValue: (r) => r.float_mkt_cap_yi,
    render: (row) => (
      <span className="mono-num text-[var(--text-2)]">
        {fmtFiniteFixed(row.float_mkt_cap_yi, 1)}亿
      </span>
    ),
  },
  {
    key: 'sector',
    header: '板块',
    width: 'minmax(68px, 0.8fr)',
    sortValue: (r) => r.industry_l3,
    render: (row) => (
      <span className="text-[var(--text-2)] truncate">
        {row.industry_l3 || '--'}
      </span>
    ),
  },
  {
    key: 'reasons',
    header: '涨停原因',
    width: 'minmax(120px, 1.5fr)',
    render: (row) => (
      <div className="flex flex-col min-w-0 w-full leading-tight">
        <span className="text-[var(--text-1)] truncate">
          {row.reasons.length > 0 ? row.reasons.join('+') : '--'}
        </span>
        {row.reason_detail && (
          <span className="text-[10px] leading-[12px] text-[var(--text-3)] truncate">
            {row.reason_detail}
          </span>
        )}
      </div>
    ),
  },
  {
    key: 'concepts',
    header: '概念',
    width: 'minmax(130px, 1.7fr)',
    render: (row) => <ConceptText concepts={row.lead_concepts} maxItems={2} />,
  },
];

const AUCTION_COLUMNS: Column<CallAuctionRow>[] = [
  {
    key: 'target',
    header: '标的',
    width: 'minmax(120px, 1.1fr)',
    sortValue: (r) => r.name,
    render: (row) => (
      <div className="flex items-center gap-1.5 min-w-0 w-full">
        <span className="font-medium text-[var(--text-1)] truncate">
          {row.name}
        </span>
        <BoardTag board={row.board} isSt={row.is_st} />
        <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)] shrink-0">
          {row.code}
        </span>
      </div>
    ),
  },
  {
    key: 'sector',
    header: '板块',
    width: 'minmax(70px, 0.8fr)',
    sortValue: (r) => r.industry_l3,
    render: (row) => (
      <span className="text-[var(--text-2)] truncate">
        {row.industry_l3 || '--'}
      </span>
    ),
  },
  {
    key: 'concepts',
    header: '概念',
    width: 'minmax(110px, 1.3fr)',
    render: (row) => <ConceptText concepts={row.lead_concepts} maxItems={1} />,
  },
  {
    key: 'match_price',
    header: '撮合价',
    width: 60,
    align: 'right',
    sortValue: (r) => r.match_price_cents,
    render: (row) => (
      <span className="mono-num text-[var(--text-1)]">
        {formatPriceCents(row.match_price_cents)}
      </span>
    ),
  },
  {
    key: 'open_change',
    header: '竞价开幅',
    width: 68,
    align: 'right',
    sortValue: (r) => r.open_change_pct,
    render: (row) => (
      <span
        className={`mono-num font-medium ${
          row.open_change_pct >= 0 ? 'text-[var(--up)]' : 'text-[var(--down)]'
        }`}
      >
        {formatSignedPct(row.open_change_pct, 2)}
      </span>
    ),
  },
  {
    key: 'matched_yuan',
    header: '已匹配金额',
    width: 78,
    align: 'right',
    sortValue: (r) => r.matched_yuan,
    render: (row) => (
      <span className="mono-num text-[var(--text-1)]">
        {formatYuan(row.matched_yuan)}
      </span>
    ),
  },
  {
    key: 'unmatched_bid',
    header: '未匹配买额',
    width: 78,
    align: 'right',
    sortValue: (r) => r.unmatched_bid_yuan,
    render: (row) => (
      <span
        className={`mono-num ${
          row.unmatched_bid_yuan > 0
            ? 'text-[var(--up)]'
            : 'text-[var(--text-3)]'
        }`}
      >
        {row.unmatched_bid_yuan > 0 ? formatYuan(row.unmatched_bid_yuan) : '--'}
      </span>
    ),
  },
  {
    key: 'unmatched_ask',
    header: '未匹配卖额',
    width: 78,
    align: 'right',
    sortValue: (r) => r.unmatched_ask_yuan,
    render: (row) => (
      <span
        className={`mono-num ${
          row.unmatched_ask_yuan > 0
            ? 'text-[var(--down)]'
            : 'text-[var(--text-3)]'
        }`}
      >
        {row.unmatched_ask_yuan > 0 ? formatYuan(row.unmatched_ask_yuan) : '--'}
      </span>
    ),
  },
  {
    key: 'retention',
    header: '09:20 留存率',
    width: 82,
    align: 'right',
    sortValue: (r) => r.retention_after_0920_pct,
    render: (row) => (
      <span className="mono-num text-[var(--text-2)]">
        {fmtFiniteFixed(row.retention_after_0920_pct, 1)}%
      </span>
    ),
  },
  {
    key: 'signal',
    header: '竞价信号',
    width: 70,
    align: 'right',
    sortValue: (r) => r.signal_tag,
    render: (row) => (
      <span className={auctionSignalTextClass(row.signal_tag)}>
        {row.signal_tag || '--'}
      </span>
    ),
  },
];

export function AuctionLadderRegView() {
  const frame = useWorkstationStore((s) => s.frame);
  const activeSubTab = useWorkstationStore((s) => s.activeSubTab);
  const setActiveSubTab = useWorkstationStore((s) => s.setActiveSubTab);
  const filterSt = useWorkstationStore((s) => s.filterSt);
  const activeTagFilter = useWorkstationStore((s) => s.activeTagFilter);
  const selectedStockCode = useWorkstationStore((s) => s.selectedStockCode);
  const selectStock = useWorkstationStore((s) => s.selectStock);

  const regRows = useMemo(
    () => (frame?.regulatory_watch ?? []).filter((r) => !(filterSt && r.is_st)),
    [frame?.regulatory_watch, filterSt],
  );

  const auctionRows = useMemo(
    () => (frame?.auction_rows ?? []).filter((r) => !(filterSt && r.is_st)),
    [frame?.auction_rows, filterSt],
  );

  const { ladderRows, promoRateByHeight } = useMemo(() => {
    const sortedTiers = [...(frame?.board_ladder ?? [])].sort(
      (a, b) => b.board_height - a.board_height,
    );
    const rateMap = new Map<number, number>();
    const flattened: LimitUpGeneCard[] = [];
    for (const tier of sortedTiers) {
      rateMap.set(tier.board_height, tier.promotion_rate_pct);
      for (const stock of tier.stocks) {
        if (!(filterSt && stock.is_st)) {
          flattened.push(stock);
        }
      }
    }
    return { ladderRows: flattened, promoRateByHeight: rateMap };
  }, [frame?.board_ladder, filterSt]);

  if (!frame) {
    return (
      <div className="flex-1 flex items-center justify-center text-[var(--text-3)]">
        正在加载监管监控与连板天梯...
      </div>
    );
  }

  const subTabs: { id: SecondarySubTab; label: string; count: number }[] = [
    {
      id: 'regulatory',
      label: '监管监控·异动铁笼',
      count: regRows.length,
    },
    {
      id: 'ladder',
      label: '连板天梯',
      count: ladderRows.length,
    },
    {
      id: 'auction',
      label: '集合竞价监控',
      count: auctionRows.length,
    },
  ];

  return (
    <div
      className="flex-1 min-w-0 flex flex-col bg-[var(--bg-pane)] h-full overflow-hidden"
      data-testid="auction-ladder-reg-view"
    >
      {/* Sub-navigation bar: standard underline tabs, no decorative icons */}
      <div className="h-[28px] shrink-0 bg-[var(--bg-header)] hairline-b px-2.5 flex items-center justify-between gap-2 select-none">
        <div
          className="flex items-center gap-2 h-full"
          role="tablist"
          aria-label="F2功能子视图"
        >
          {subTabs.map((sub) => {
            const active = activeSubTab === sub.id;
            return (
              <button
                key={sub.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setActiveSubTab(sub.id)}
                data-testid={`f2-subtab-${sub.id}`}
                className={`h-full px-1.5 text-[length:var(--fs-sm)] font-medium flex items-center gap-1.5 cursor-pointer border-b-2 transition-colors whitespace-nowrap ${
                  active
                    ? 'border-[var(--focus)] text-[var(--text-1)]'
                    : 'border-transparent text-[var(--text-2)] hover:text-[var(--text-1)]'
                }`}
              >
                <span>{sub.label}</span>
                <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)]">
                  {sub.count}
                </span>
              </button>
            );
          })}
        </div>

        <div className="text-[length:var(--fs-xs)] text-[var(--text-3)] hidden md:flex items-center gap-2 mono-num">
          <span>沪深主板/双创 10日+100% · 30日+200%</span>
          <span className="text-[var(--line-strong)]">|</span>
          <span className="text-[var(--warn)]">北交所 10日+150%</span>
        </div>
      </div>

      {/* Sub-tab 1: Regulatory Monitoring */}
      {activeSubTab === 'regulatory' && (
        <DataTable
          columns={REG_COLUMNS}
          rows={regRows}
          rowKey={(r) => r.code}
          selectedKey={selectedStockCode}
          onSelect={(r) => void selectStock(r.code)}
          matched={
            activeTagFilter
              ? (r) =>
                  matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    reasons: r.reasons,
                  })
              : undefined
          }
          dimmed={
            activeTagFilter
              ? (r) =>
                  !matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    reasons: r.reasons,
                  })
              : undefined
          }
          rowTitle={(r) =>
            `${r.code} ${r.name} · ${r.industry_l3} · ${r.reasons.join(' + ')}`
          }
          gridTestId="regulatory-monitor-table"
          testIdPrefix="reg-row"
          ariaLabel="监管监控异动铁笼"
          emptyText="暂无触发或临近异动红线标的"
        />
      )}

      {/* Sub-tab 2: Continuous Board Ladder */}
      {activeSubTab === 'ladder' && (
        <DataTable
          columns={LADDER_COLUMNS}
          rows={ladderRows}
          rowKey={(r) => r.code}
          selectedKey={selectedStockCode}
          onSelect={(r) => void selectStock(r.code)}
          matched={
            activeTagFilter
              ? (r) =>
                  matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    concepts: [
                      ...r.concepts,
                      ...r.lead_concepts.map((c) => c.name),
                    ],
                    reasons: r.reasons,
                    province: r.province,
                    city: r.city,
                  })
              : undefined
          }
          dimmed={
            activeTagFilter
              ? (r) =>
                  !matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    concepts: [
                      ...r.concepts,
                      ...r.lead_concepts.map((c) => c.name),
                    ],
                    reasons: r.reasons,
                    province: r.province,
                    city: r.city,
                  })
              : undefined
          }
          groupBy={{
            groupKey: (r) => String(r.continuous_boards),
            renderGroupHeader: (key, items) => {
              const h = Number(key);
              const labelPrefix = h === 1 ? '首板' : `${h}连板`;
              const promo = promoRateByHeight.get(h);
              return {
                label: `${labelPrefix} · ${items.length}只`,
                summary:
                  promo !== undefined
                    ? `晋级率 ${fmtFiniteFixed(promo, 1)}%`
                    : undefined,
              };
            },
          }}
          rowClassName={(r) => (r.reason_detail ? 'py-[1px]' : '')}
          rowTitle={(r) =>
            r.reason_detail
              ? `${r.code} ${r.name} · ${r.reason_detail}`
              : `${r.code} ${r.name}`
          }
          gridTestId="board-ladder-view"
          testIdPrefix="ladder-row"
          ariaLabel="连板天梯"
          emptyText="暂无涨停连板数据"
        />
      )}

      {/* Sub-tab 3: 09:15-09:25 Call Auction Monitoring */}
      {activeSubTab === 'auction' && (
        <DataTable
          columns={AUCTION_COLUMNS}
          rows={auctionRows}
          rowKey={(r) => r.code}
          selectedKey={selectedStockCode}
          onSelect={(r) => void selectStock(r.code)}
          matched={
            activeTagFilter
              ? (r) =>
                  matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    concepts: r.lead_concepts.map((c) => c.name),
                  })
              : undefined
          }
          dimmed={
            activeTagFilter
              ? (r) =>
                  !matchesTagFilter(activeTagFilter, {
                    name: r.name,
                    industry_l3: r.industry_l3,
                    concepts: r.lead_concepts.map((c) => c.name),
                  })
              : undefined
          }
          rowTitle={(r) => `${r.code} ${r.name} · ${r.industry_l3}`}
          gridTestId="call-auction-table"
          testIdPrefix="auction-row"
          ariaLabel="集合竞价监控"
          emptyText="暂无集合竞价监控数据"
        />
      )}
    </div>
  );
}
