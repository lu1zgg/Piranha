import { useEffect, useMemo, useRef } from 'react';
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
  type ClusterEntry,
  type ElasticArbitragePair,
  type SealQualityGrade,
  type SealStrengthRow,
  type SectorLifecycleState,
  type VelocityStockRow,
  type VelocityWindowSecs,
} from '../types/piranha';
import {
  BoardTag,
  ConceptText,
  DataTable,
  FlashCell,
  Grade,
  PanelHeader,
  type Column,
} from './ui';

function getVelocityByWindow(
  row: VelocityStockRow,
  win: VelocityWindowSecs,
): number {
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

function windowLabelText(win: VelocityWindowSecs): string {
  switch (win) {
    case 10:
      return '10秒';
    case 30:
      return '30秒';
    case 60:
      return '1分钟';
    case 180:
      return '3分钟';
  }
}

function gradeRank(grade: SealQualityGrade): number {
  switch (grade) {
    case 'GradeS':
      return 4;
    case 'GradeA':
      return 3;
    case 'GradeB':
      return 2;
    case 'GradeC':
      return 1;
  }
}

function pctTextColor(val: number): string {
  if (val > 0) return 'text-[var(--up)]';
  if (val < 0) return 'text-[var(--down)]';
  return 'text-[var(--text-3)]';
}

function lifecycleTextColor(state: SectorLifecycleState): string {
  switch (state) {
    case 'Dominance':
      return 'text-[var(--up)] font-medium';
    case 'Accumulation':
    case 'Ignition':
      return 'text-[var(--warn)] font-medium';
    case 'Retreat':
      return 'text-[var(--down)] font-medium';
    case 'Neutral':
      return 'text-[var(--text-3)]';
  }
}

function mergeClusterEntries(
  primary: ClusterEntry[],
  secondary: ClusterEntry[],
  filterNoise: boolean,
): ClusterEntry[] {
  const map = new Map<string, ClusterEntry>();
  for (const entry of [...primary, ...secondary]) {
    const existing = map.get(entry.dimension_key);
    if (
      !existing ||
      entry.hit_count > existing.hit_count ||
      (entry.hit_count === existing.hit_count &&
        entry.lifecycle_score > existing.lifecycle_score)
    ) {
      map.set(entry.dimension_key, entry);
    }
  }
  const merged = Array.from(map.values()).filter(
    (entry) => !(filterNoise && entry.is_noise),
  );
  merged.sort((a, b) => {
    if (b.hit_count !== a.hit_count) return b.hit_count - a.hit_count;
    if (b.lifecycle_score !== a.lifecycle_score) {
      return b.lifecycle_score - a.lifecycle_score;
    }
    return a.dimension_key.localeCompare(b.dimension_key, 'zh-Hans-CN');
  });
  return merged;
}

interface HotspotStripProps {
  entries: ClusterEntry[];
  activeTag: string | null;
  onSelectTag: (tag: string) => void;
  testId: string;
}

function HotspotStrip({
  entries,
  activeTag,
  onSelectTag,
  testId,
}: HotspotStripProps) {
  if (entries.length === 0) return null;

  return (
    <div
      data-testid={testId}
      className="h-[24px] shrink-0 bg-[var(--bg-pane)] border-b border-[var(--line)] px-2 flex items-center whitespace-nowrap overflow-x-auto piranha-scroll-x text-[length:var(--fs-xs)] select-none"
    >
      {entries.map((entry, idx) => {
        const isActive = activeTag === entry.dimension_key;
        return (
          <span key={entry.dimension_key} className="inline-flex items-center shrink-0">
            {idx > 0 && (
              <span className="text-[var(--text-3)] mx-1.5" aria-hidden="true">
                ·
              </span>
            )}
            <button
              type="button"
              onClick={() => onSelectTag(entry.dimension_key)}
              data-testid={`cluster-tag-${entry.dimension_key}`}
              data-active={isActive ? 'true' : 'false'}
              title={`${entry.dimension_key} · ${entry.hit_count}只 · 龙头 ${entry.dragon_name} (${formatSignedPct(entry.dragon_change_pct, 2)})`}
              className={`bg-transparent border-0 p-0 m-0 inline-flex items-baseline gap-1 cursor-pointer transition-colors hover:underline focus-visible:outline focus-visible:outline-1 focus-visible:outline-[var(--focus)] ${
                isActive
                  ? 'text-[var(--focus)] font-semibold'
                  : entry.is_noise
                    ? 'text-[var(--text-3)] hover:text-[var(--text-2)]'
                    : 'text-[var(--text-2)] hover:text-[var(--text-1)]'
              }`}
            >
              <span>{entry.dimension_key}</span>
              <span className="mono-num text-[var(--text-3)]">
                {entry.hit_count}
              </span>
            </button>
          </span>
        );
      })}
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

  // Track previously seen velocity codes so newly entering rows flash once between frames.
  const prevVelocityCodesRef = useRef<Set<string> | null>(null);
  const newlyEnteredVelocityCodes = useMemo(() => {
    const prev = prevVelocityCodesRef.current;
    const set = new Set<string>();
    if (!frame || prev === null) return set;
    for (const row of frame.velocity_stocks) {
      if (!prev.has(row.code)) {
        set.add(row.code);
      }
    }
    return set;
  }, [frame]);

  useEffect(() => {
    if (!frame) return;
    prevVelocityCodesRef.current = new Set(
      frame.velocity_stocks.map((r) => r.code),
    );
  }, [frame]);

  const velocityHotspots = useMemo(() => {
    if (!frame) return [];
    return mergeClusterEntries(
      frame.velocity_col.concepts,
      frame.velocity_col.dark_themes_plus,
      filterNoise,
    ).slice(0, 8);
  }, [frame, filterNoise]);

  const sealHotspots = useMemo(() => {
    if (!frame) return [];
    return mergeClusterEntries(
      frame.seal_col.concepts,
      frame.seal_col.industries_l3,
      filterNoise,
    ).slice(0, 8);
  }, [frame, filterNoise]);

  const velocityRows = useMemo(() => {
    if (!frame) return [];
    return frame.velocity_stocks
      .filter((s) => !(filterSt && s.is_st))
      .sort(
        (a, b) =>
          getVelocityByWindow(b, velocityWindow) -
          getVelocityByWindow(a, velocityWindow),
      );
  }, [frame, filterSt, velocityWindow]);

  const sealRows = useMemo(() => {
    if (!frame) return [];
    return frame.seal_stocks
      .filter((s) => !(filterSt && s.is_st))
      .sort((a, b) => b.seal_amount_yuan - a.seal_amount_yuan);
  }, [frame, filterSt]);

  const mainThemes = useMemo(() => {
    if (!frame) return [];
    return mergeClusterEntries(
      frame.limit_up_col.dark_themes_plus,
      frame.limit_up_col.concepts,
      filterNoise,
    );
  }, [frame, filterNoise]);

  const elasticPairs = frame?.elastic_pairs ?? [];

  const velocityColumns = useMemo<Column<VelocityStockRow>[]>(
    () => [
      {
        key: 'name',
        header: '名称',
        width: '1.75fr',
        align: 'left',
        sortValue: (r) => r.name,
        render: (r) => (
          <span className="flex items-center gap-0.5 min-w-0">
            <span className="text-[length:var(--fs-md)] font-medium text-[var(--text-1)] truncate">
              {r.name}
            </span>
            <BoardTag board={r.board} isSt={r.is_st} />
          </span>
        ),
      },
      {
        key: 'velocity',
        header: '涨速',
        width: 54,
        align: 'right',
        sortValue: (r) => getVelocityByWindow(r, velocityWindow),
        render: (r) => {
          const velVal = getVelocityByWindow(r, velocityWindow);
          const tone =
            velVal >= 2 ? 'text-[var(--warn)]' : pctTextColor(velVal);
          return (
            <FlashCell
              value={velVal}
              flashOnMount={newlyEnteredVelocityCodes.has(r.code)}
              className={`font-semibold ${tone}`}
            >
              {formatSignedPct(velVal, 2)}
            </FlashCell>
          );
        },
      },
      {
        key: 'change_pct',
        header: '涨幅',
        width: 54,
        align: 'right',
        sortValue: (r) => r.change_pct,
        render: (r) => (
          <FlashCell
            value={r.change_pct}
            flashOnMount={newlyEnteredVelocityCodes.has(r.code)}
            className={`font-semibold ${pctTextColor(r.change_pct)}`}
          >
            {formatSignedPct(r.change_pct, 2)}
          </FlashCell>
        ),
      },
      {
        key: 'window_amount',
        header: '抢筹额',
        width: 58,
        align: 'right',
        sortValue: (r) => r.window_amount_yuan,
        render: (r) => (
          <FlashCell
            value={r.window_amount_yuan}
            flashOnMount={newlyEnteredVelocityCodes.has(r.code)}
            className={
              r.window_amount_yuan >= 50_000_000
                ? 'text-[var(--up)] font-semibold'
                : 'text-[var(--text-1)]'
            }
          >
            {formatYuan(r.window_amount_yuan)}
          </FlashCell>
        ),
      },
      {
        key: 'turnover',
        header: '成交额',
        width: 56,
        align: 'right',
        sortValue: (r) => r.turnover_yuan,
        render: (r) => (
          <span className="mono-num text-[var(--text-3)]">
            {formatYuan(r.turnover_yuan)}
          </span>
        ),
      },
      {
        key: 'industry',
        header: '板块',
        width: '0.8fr',
        align: 'left',
        sortValue: (r) => r.industry_l3,
        render: (r) => (
          <span
            className="text-[var(--text-2)] truncate"
            title={r.industry_l3 || undefined}
          >
            {r.industry_l3 || '--'}
          </span>
        ),
      },
      {
        key: 'concepts',
        header: '概念',
        width: '1.45fr',
        align: 'left',
        render: (r) => <ConceptText concepts={r.lead_concepts} maxItems={2} />,
      },
    ],
    [velocityWindow, newlyEnteredVelocityCodes],
  );

  const sealColumns = useMemo<Column<SealStrengthRow>[]>(
    () => [
      {
        key: 'name',
        header: '名称',
        width: '1.8fr',
        align: 'left',
        sortValue: (r) => r.name,
        render: (r) => (
          <span className="flex items-center gap-0.5 min-w-0">
            <span className="text-[length:var(--fs-md)] font-medium text-[var(--text-1)] truncate">
              {r.name}
            </span>
            <BoardTag board={r.board} isSt={r.is_st} />
          </span>
        ),
      },
      {
        key: 'grade',
        header: '级',
        width: 16,
        align: 'center',
        sortValue: (r) => gradeRank(r.grade),
        render: (r) => <Grade grade={r.grade} />,
      },
      {
        key: 'seal_amount',
        header: '封单',
        width: 54,
        align: 'right',
        sortValue: (r) => r.seal_amount_yuan,
        render: (r) => (
          <FlashCell
            value={r.seal_amount_yuan}
            className="text-[var(--up)] font-semibold"
          >
            {formatYuan(r.seal_amount_yuan)}
          </FlashCell>
        ),
      },
      {
        key: 'seal_float_ratio',
        header: '封流比',
        width: 42,
        align: 'right',
        sortValue: (r) => r.seal_float_ratio_pct,
        render: (r) => (
          <span className="mono-num text-[var(--text-1)]">
            {r.seal_float_ratio_pct.toFixed(1)}%
          </span>
        ),
      },
      {
        key: 'seal_turnover_ratio',
        header: '封成比',
        width: 42,
        align: 'right',
        sortValue: (r) => r.seal_turnover_ratio,
        render: (r) => (
          <span className="mono-num text-[var(--text-2)]">
            {r.seal_turnover_ratio.toFixed(2)}x
          </span>
        ),
      },
      {
        key: 'withdraw_3s',
        header: '3s撤单',
        width: 48,
        align: 'right',
        sortValue: (r) => r.withdraw_3s_pct,
        render: (r) => {
          const w = r.withdraw_3s_pct;
          const tone =
            w < -10
              ? 'text-[var(--down)] font-medium'
              : w <= -3
                ? 'text-[var(--warn)] font-medium'
                : 'text-[var(--text-3)]';
          return (
            <FlashCell value={w} className={tone}>
              {formatSignedPct(w, 1)}
            </FlashCell>
          );
        },
      },
      {
        key: 'industry',
        header: '板块',
        width: '0.75fr',
        align: 'left',
        sortValue: (r) => r.industry_l3,
        render: (r) => (
          <span
            className="text-[var(--text-2)] truncate"
            title={r.industry_l3 || undefined}
          >
            {r.industry_l3 || '--'}
          </span>
        ),
      },
      {
        key: 'concepts',
        header: '概念',
        width: '1.25fr',
        align: 'left',
        render: (r) => <ConceptText concepts={r.lead_concepts} maxItems={1} />,
      },
    ],
    [],
  );

  const themeColumns = useMemo<Column<ClusterEntry>[]>(
    () => [
      {
        key: 'theme',
        header: '主线',
        width: '1.2fr',
        align: 'left',
        sortValue: (e) => e.dimension_key,
        render: (e) => (
          <span
            className={`truncate ${
              activeTagFilter === e.dimension_key
                ? 'text-[var(--focus)] font-semibold'
                : 'text-[var(--text-1)] font-medium'
            }`}
            title={e.dimension_key}
          >
            {e.dimension_key}
          </span>
        ),
      },
      {
        key: 'hit_count',
        header: '涨停',
        width: 28,
        align: 'right',
        sortValue: (e) => e.hit_count,
        render: (e) => (
          <span className="mono-num font-semibold text-[var(--text-1)]">
            {e.hit_count}
          </span>
        ),
      },
      {
        key: 'dragon',
        header: '龙头',
        width: '1fr',
        align: 'left',
        sortValue: (e) => e.dragon_name,
        render: (e) => (
          <span className="text-[var(--text-2)] truncate" title={e.dragon_name}>
            {e.dragon_name}
          </span>
        ),
      },
      {
        key: 'dragon_chg',
        header: '龙头涨幅',
        width: 54,
        align: 'right',
        sortValue: (e) => e.dragon_change_pct,
        render: (e) => (
          <FlashCell
            value={e.dragon_change_pct}
            className={pctTextColor(e.dragon_change_pct)}
          >
            {formatSignedPct(e.dragon_change_pct, 2)}
          </FlashCell>
        ),
      },
      {
        key: 'status',
        header: '状态',
        width: 30,
        align: 'right',
        sortValue: (e) => e.lifecycle_score,
        render: (e) => (
          <span className={lifecycleTextColor(e.lifecycle)}>
            {lifecycleLabel(e.lifecycle)}
          </span>
        ),
      },
    ],
    [activeTagFilter],
  );

  const elasticColumns = useMemo<Column<ElasticArbitragePair>[]>(
    () => [
      {
        key: 'theme',
        header: '主线',
        width: '0.95fr',
        align: 'left',
        sortValue: (p) => p.theme_name,
        render: (p) => (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              toggleTagFilter(p.theme_name);
            }}
            title={`筛选主线 ${p.theme_name}`}
            className={`bg-transparent border-0 p-0 m-0 truncate text-left cursor-pointer hover:underline ${
              activeTagFilter === p.theme_name
                ? 'text-[var(--focus)] font-semibold'
                : 'text-[var(--text-2)] hover:text-[var(--text-1)]'
            }`}
          >
            {p.theme_name}
          </button>
        ),
      },
      {
        key: 'main_dragon',
        header: '10cm龙头',
        width: '1fr',
        align: 'left',
        sortValue: (p) => p.main_dragon_name,
        render: (p) => (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              void selectStock(p.main_dragon_code);
            }}
            title={`${p.main_dragon_name} (${p.main_dragon_code})`}
            className={`bg-transparent border-0 p-0 m-0 truncate text-left cursor-pointer hover:underline ${
              selectedStockCode === p.main_dragon_code
                ? 'text-[var(--focus)] font-semibold'
                : 'text-[var(--text-2)] hover:text-[var(--text-1)]'
            }`}
          >
            {p.main_dragon_name}
          </button>
        ),
      },
      {
        key: 'elastic_dragon',
        header: '20cm弹性',
        width: '1.05fr',
        align: 'left',
        sortValue: (p) => p.elastic_dragon_name,
        render: (p) => (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              void selectStock(p.elastic_dragon_code);
            }}
            title={`${p.elastic_dragon_name} (${p.elastic_dragon_code}) · ${boardShortLabel(p.elastic_board)}`}
            className={`bg-transparent border-0 p-0 m-0 truncate text-left cursor-pointer hover:underline ${
              selectedStockCode === p.elastic_dragon_code
                ? 'text-[var(--focus)] font-semibold'
                : 'text-[var(--text-1)] font-medium hover:text-[var(--focus)]'
            }`}
          >
            {p.elastic_dragon_name}
          </button>
        ),
      },
      {
        key: 'elastic_chg',
        header: '涨幅',
        width: 52,
        align: 'right',
        sortValue: (p) => p.elastic_change_pct,
        render: (p) => (
          <FlashCell
            value={p.elastic_change_pct}
            className={`font-semibold ${pctTextColor(p.elastic_change_pct)}`}
          >
            {formatSignedPct(p.elastic_change_pct, 2)}
          </FlashCell>
        ),
      },
      {
        key: 'elastic_vel',
        header: '1分涨速',
        width: 50,
        align: 'right',
        sortValue: (p) => p.elastic_velocity_1m_pct,
        render: (p) => (
          <FlashCell
            value={p.elastic_velocity_1m_pct}
            className={
              p.elastic_velocity_1m_pct >= 2
                ? 'text-[var(--warn)] font-medium'
                : pctTextColor(p.elastic_velocity_1m_pct)
            }
          >
            {formatSignedPct(p.elastic_velocity_1m_pct, 2)}
          </FlashCell>
        ),
      },
    ],
    [activeTagFilter, selectedStockCode, selectStock, toggleTagFilter],
  );

  if (!frame) {
    return (
      <div className="flex-1 flex items-center justify-center bg-[var(--bg-pane)] text-[var(--text-2)] text-[length:var(--fs-sm)]">
        正在连接实时共振矩阵...
      </div>
    );
  }

  const selectedElasticPair = elasticPairs.find(
    (p) =>
      p.elastic_dragon_code === selectedStockCode ||
      p.main_dragon_code === selectedStockCode,
  );
  const selectedElasticKey = selectedElasticPair
    ? `${selectedElasticPair.theme_name}-${selectedElasticPair.elastic_dragon_code}`
    : null;

  return (
    <div
      className="flex-1 min-w-0 grid grid-cols-1 lg:grid-cols-[minmax(0,34fr)_minmax(0,30fr)_minmax(0,20fr)] bg-[var(--bg-pane)] h-full overflow-hidden"
      data-testid="resonance-matrix"
    >
      {/* Column 1 (34%): 涨速榜 */}
      <section
        className="flex flex-col min-h-0 min-w-0 hairline-r bg-[var(--bg-pane)]"
        data-testid="col-velocity"
      >
        <PanelHeader
          title={`涨速榜 · ${windowLabelText(velocityWindow)}`}
          count={`${velocityRows.length} 只`}
        />
        <HotspotStrip
          entries={velocityHotspots}
          activeTag={activeTagFilter}
          onSelectTag={toggleTagFilter}
          testId="velocity-hotspot-strip"
        />
        <DataTable
          columns={velocityColumns}
          rows={velocityRows}
          rowKey={(r) => r.code}
          selectedKey={selectedStockCode}
          onSelect={(r) => void selectStock(r.code)}
          matched={(r) =>
            matchesTagFilter(activeTagFilter, {
              name: r.name,
              industry_l3: r.industry_l3,
              concepts: [
                ...r.concepts,
                ...r.lead_concepts.map((c) => c.name),
              ],
              reasons: r.highlight_reasons,
              province: r.province,
              city: r.city,
            })
          }
          dimmed={(r) =>
            Boolean(activeTagFilter) &&
            !matchesTagFilter(activeTagFilter, {
              name: r.name,
              industry_l3: r.industry_l3,
              concepts: [
                ...r.concepts,
                ...r.lead_concepts.map((c) => c.name),
              ],
              reasons: r.highlight_reasons,
              province: r.province,
              city: r.city,
            })
          }
          rowTitle={(r) =>
            `${r.name} (${r.code}) · 现价 ${formatPriceCents(r.last_cents)} · ${r.industry_l3}${
              r.highlight_reasons.length > 0
                ? ` · ${r.highlight_reasons.join(' + ')}`
                : ''
            }`
          }
          testIdPrefix="velocity-row"
          gridTestId="velocity-table"
          ariaLabel="涨速榜"
          emptyText="暂无涨速异动标的"
        />
      </section>

      {/* Column 2 (30%): 封单监控 */}
      <section
        className="flex flex-col min-h-0 min-w-0 hairline-r bg-[var(--bg-pane)]"
        data-testid="col-seal"
      >
        <PanelHeader title="封单监控" count={`${sealRows.length} 只封板`} />
        <HotspotStrip
          entries={sealHotspots}
          activeTag={activeTagFilter}
          onSelectTag={toggleTagFilter}
          testId="seal-hotspot-strip"
        />
        <DataTable
          columns={sealColumns}
          rows={sealRows}
          rowKey={(r) => r.code}
          selectedKey={selectedStockCode}
          onSelect={(r) => void selectStock(r.code)}
          matched={(r) =>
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
          }
          dimmed={(r) =>
            Boolean(activeTagFilter) &&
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
          }
          rowTitle={(r) =>
            `${r.name} (${r.code}) · ${r.industry_l3} · 封单 ${formatYuan(r.seal_amount_yuan)}`
          }
          testIdPrefix="seal-row"
          gridTestId="seal-table"
          ariaLabel="封单监控"
          emptyText="暂无封单监控标的"
        />
      </section>

      {/* Column 3 (20%): 主线 (涨停主线 + 20cm弹性配对) */}
      <section
        className="flex flex-col min-h-0 min-w-0 bg-[var(--bg-pane)]"
        data-testid="col-limit-up"
      >
        <div className="flex-[1.35] min-h-0 flex flex-col">
          <PanelHeader title="涨停主线" count={`${mainThemes.length} 条`} />
          <DataTable
            columns={themeColumns}
            rows={mainThemes}
            rowKey={(e) => e.dimension_key}
            selectedKey={activeTagFilter}
            onSelect={(e) => toggleTagFilter(e.dimension_key)}
            matched={(e) =>
              Boolean(activeTagFilter) && e.dimension_key === activeTagFilter
            }
            dimmed={(e) =>
              Boolean(activeTagFilter) && e.dimension_key !== activeTagFilter
            }
            rowTitle={(e) =>
              `${e.dimension_key} · 涨停 ${e.hit_count} 只 · 龙头 ${e.dragon_name} (${formatSignedPct(e.dragon_change_pct, 2)}) · ${lifecycleLabel(e.lifecycle)}`
            }
            testIdPrefix="theme-row"
            gridTestId="limit-up-themes-table"
            ariaLabel="涨停主线"
            emptyText="暂无涨停主线"
          />
        </div>

        <div className="flex-1 min-h-0 flex flex-col hairline-t">
          <PanelHeader
            title="20cm弹性配对"
            count={`${elasticPairs.length} 对`}
          />
          <DataTable
            columns={elasticColumns}
            rows={elasticPairs}
            rowKey={(p) => `${p.theme_name}-${p.elastic_dragon_code}`}
            selectedKey={selectedElasticKey}
            onSelect={(p) => void selectStock(p.elastic_dragon_code)}
            matched={(p) =>
              matchesTagFilter(activeTagFilter, {
                name: `${p.main_dragon_name} ${p.elastic_dragon_name}`,
                concepts: [p.theme_name],
              })
            }
            dimmed={(p) =>
              Boolean(activeTagFilter) &&
              !matchesTagFilter(activeTagFilter, {
                name: `${p.main_dragon_name} ${p.elastic_dragon_name}`,
                concepts: [p.theme_name],
              })
            }
            rowTitle={(p) =>
              `${p.theme_name} (${p.main_board_sealed_count}板) · ${p.main_dragon_name} -> ${p.elastic_dragon_name} (${boardShortLabel(p.elastic_board)})`
            }
            testIdPrefix="elastic-pair-row"
            gridTestId="elastic-pairs-table"
            ariaLabel="20cm弹性配对"
            emptyText="暂无弹性配对"
          />
        </div>
      </section>
    </div>
  );
}
