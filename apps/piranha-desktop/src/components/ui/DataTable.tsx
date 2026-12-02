import type React from 'react';
import { useEffect, useId, useMemo, useRef, useState } from 'react';

export type ColumnAlign = 'left' | 'right' | 'center';

export interface Column<T> {
  key: string;
  header: React.ReactNode;
  width: number | string;
  align?: ColumnAlign;
  render: (row: T, index: number) => React.ReactNode;
  sortValue?: (row: T) => number | string;
  headerTitle?: string;
}

export interface DataTableGroupHeader {
  label: React.ReactNode;
  summary?: React.ReactNode;
}

export interface DataTableGroupBy<T> {
  groupKey: (row: T) => string;
  renderGroupHeader: (
    groupKey: string,
    groupRows: T[],
  ) => DataTableGroupHeader;
}

export interface DataTableProps<T> {
  columns: Column<T>[];
  rows: T[];
  rowKey: (row: T, index: number) => string;
  selectedKey?: string | null;
  onSelect?: (row: T) => void;
  dimmed?: (row: T) => boolean;
  matched?: (row: T) => boolean;
  groupBy?: DataTableGroupBy<T>;
  emptyText?: string;
  testIdPrefix?: string;
  gridTestId?: string;
  rowTitle?: (row: T) => string | undefined;
  rowClassName?: (row: T) => string;
  className?: string;
  ariaLabel?: string;
}

type SortDirection = 'desc' | 'asc';

interface SortState {
  key: string;
  dir: SortDirection;
}

function formatTrack(width: number | string): string {
  if (typeof width === 'number') return `${width}px`;
  // Bare `Nfr` tracks default to `minmax(auto, Nfr)`, which lets one long cell starve its neighbours.
  return /^\d*\.?\d+fr$/.test(width.trim()) ? `minmax(0,${width.trim()})` : width;
}

function alignClass(align: ColumnAlign = 'left'): string {
  if (align === 'right') return 'justify-end text-right';
  if (align === 'center') return 'justify-center text-center';
  return 'justify-start text-left';
}

function compareValues(a: number | string, b: number | string): number {
  if (typeof a === 'number' && typeof b === 'number') {
    const aNaN = Number.isNaN(a);
    const bNaN = Number.isNaN(b);
    if (aNaN && bNaN) return 0;
    if (aNaN) return -1;
    if (bNaN) return 1;
    return a - b;
  }
  return String(a).localeCompare(String(b), 'zh-Hans-CN');
}

/**
 * Dense terminal data table built on CSS Grid with sticky headers,
 * optional column sorting, optional group headers, and keyboard navigation.
 */
export function DataTable<T>({
  columns,
  rows,
  rowKey,
  selectedKey = null,
  onSelect,
  dimmed,
  matched,
  groupBy,
  emptyText = '暂无数据',
  testIdPrefix,
  gridTestId,
  rowTitle,
  rowClassName,
  className = '',
  ariaLabel,
}: DataTableProps<T>) {
  const instanceId = useId();
  const gridRef = useRef<HTMLDivElement | null>(null);
  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const [sortState, setSortState] = useState<SortState | null>(null);
  const [focusedKey, setFocusedKey] = useState<string | null>(selectedKey);

  useEffect(() => {
    if (selectedKey !== null && selectedKey !== undefined) {
      setFocusedKey(selectedKey);
    }
  }, [selectedKey]);

  const gridTemplateColumns = useMemo(
    () => columns.map((c) => formatTrack(c.width)).join(' '),
    [columns],
  );

  const activeSortCol = useMemo(
    () =>
      sortState
        ? columns.find((c) => c.key === sortState.key && c.sortValue)
        : undefined,
    [columns, sortState],
  );

  const sortRows = (items: T[]): T[] => {
    if (!sortState || !activeSortCol?.sortValue) return items;
    const getVal = activeSortCol.sortValue;
    const mult = sortState.dir === 'asc' ? 1 : -1;
    return [...items].sort((a, b) => compareValues(getVal(a), getVal(b)) * mult);
  };

  const groups = useMemo(() => {
    if (!groupBy) {
      return [{ key: '__all__', items: sortRows(rows) }];
    }
    const orderedKeys: string[] = [];
    const buckets = new Map<string, T[]>();
    for (const row of rows) {
      const gKey = groupBy.groupKey(row);
      let bucket = buckets.get(gKey);
      if (!bucket) {
        bucket = [];
        buckets.set(gKey, bucket);
        orderedKeys.push(gKey);
      }
      bucket.push(row);
    }
    return orderedKeys.map((gKey) => ({
      key: gKey,
      items: sortRows(buckets.get(gKey) ?? []),
    }));
  }, [rows, groupBy, sortState, activeSortCol]);

  const flatRows = useMemo(
    () => groups.flatMap((g) => g.items),
    [groups],
  );

  const flatKeys = useMemo(
    () => flatRows.map((row, idx) => rowKey(row, idx)),
    [flatRows, rowKey],
  );

  const handleHeaderClick = (col: Column<T>) => {
    if (!col.sortValue) return;
    setSortState((prev) => {
      if (!prev || prev.key !== col.key) {
        return { key: col.key, dir: 'desc' };
      }
      if (prev.dir === 'desc') {
        return { key: col.key, dir: 'asc' };
      }
      return null;
    });
  };

  const moveFocus = (nextIndex: number) => {
    if (flatRows.length === 0) return;
    const clamped = Math.max(0, Math.min(flatRows.length - 1, nextIndex));
    const nextKey = flatKeys[clamped];
    setFocusedKey(nextKey);
    const el = rowRefs.current.get(nextKey);
    if (el && typeof el.scrollIntoView === 'function') {
      el.scrollIntoView({ block: 'nearest' });
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (flatRows.length === 0) return;
    const activeKey = focusedKey ?? selectedKey;
    const currentIdx = activeKey ? flatKeys.indexOf(activeKey) : -1;

    if (e.key === 'ArrowDown') {
      e.preventDefault();
      moveFocus(currentIdx < 0 ? 0 : currentIdx + 1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      moveFocus(currentIdx < 0 ? 0 : currentIdx - 1);
    } else if (e.key === 'Home') {
      e.preventDefault();
      moveFocus(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      moveFocus(flatRows.length - 1);
    } else if (e.key === 'Enter') {
      const targetIdx = currentIdx >= 0 ? currentIdx : 0;
      const targetRow = flatRows[targetIdx];
      if (targetRow && onSelect) {
        e.preventDefault();
        onSelect(targetRow);
      }
    }
  };

  const activeDescendantId =
    focusedKey && flatKeys.includes(focusedKey)
      ? `${instanceId}-row-${focusedKey}`
      : undefined;

  let runningRowIndex = 0;

  return (
    <div
      ref={gridRef}
      role="grid"
      tabIndex={0}
      aria-label={ariaLabel}
      aria-rowcount={flatRows.length + 1}
      aria-activedescendant={activeDescendantId}
      data-testid={gridTestId ?? (testIdPrefix ? `${testIdPrefix}-grid` : undefined)}
      onKeyDown={handleKeyDown}
      className={`piranha-scroll relative flex-1 min-h-0 select-none outline-none bg-[var(--bg-pane)] ${className}`.trim()}
    >
      {/* Sticky column header */}
      <div
        role="row"
        style={{ gridTemplateColumns }}
        className="sticky top-0 z-10 grid items-center h-[24px] bg-[var(--bg-header)] border-b border-[var(--line)] px-2 gap-x-2 text-[length:var(--fs-xs)] text-[var(--text-3)] font-medium"
      >
        {columns.map((col) => {
          const sortable = Boolean(col.sortValue);
          const isSorted = sortState?.key === col.key;
          const ariaSort = !sortable
            ? undefined
            : isSorted
              ? sortState!.dir === 'asc'
                ? 'ascending'
                : 'descending'
              : 'none';

          return (
            <div
              key={col.key}
              role="columnheader"
              aria-sort={ariaSort}
              title={col.headerTitle}
              onClick={sortable ? () => handleHeaderClick(col) : undefined}
              className={`flex items-center gap-0.5 min-w-0 truncate ${alignClass(col.align)} ${
                sortable
                  ? 'cursor-pointer hover:text-[var(--text-1)]'
                  : ''
              } ${isSorted ? 'text-[var(--text-1)]' : ''}`.trim()}
            >
              <span className="truncate">{col.header}</span>
              {isSorted && (
                <span aria-hidden="true" className="text-[10px] leading-none shrink-0">
                  {sortState!.dir === 'asc' ? '▲' : '▼'}
                </span>
              )}
            </div>
          );
        })}
      </div>

      {/* Body rows */}
      {flatRows.length === 0 ? (
        <div className="px-3 py-6 text-center text-[length:var(--fs-sm)] text-[var(--text-3)]">
          {emptyText}
        </div>
      ) : (
        groups.map((group) => {
          const groupHeader = groupBy
            ? groupBy.renderGroupHeader(group.key, group.items)
            : null;

          return (
            <div key={group.key} role="rowgroup">
              {groupHeader && (
                <div
                  role="row"
                  data-testid={
                    testIdPrefix ? `${testIdPrefix}-group-${group.key}` : undefined
                  }
                  className="h-[var(--row-h)] bg-[var(--bg-header)] border-b border-[var(--line)] px-2 flex items-center justify-between gap-2"
                >
                  <div
                    role="gridcell"
                    className="text-[length:var(--fs-sm)] font-semibold text-[var(--text-1)] truncate"
                  >
                    {groupHeader.label}
                  </div>
                  {groupHeader.summary !== undefined &&
                    groupHeader.summary !== null && (
                      <div
                        role="gridcell"
                        className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)] shrink-0"
                      >
                        {groupHeader.summary}
                      </div>
                    )}
                </div>
              )}

              {group.items.map((row) => {
                const idx = runningRowIndex++;
                const key = rowKey(row, idx);
                const isSelected = selectedKey !== null && selectedKey === key;
                const isFocused = focusedKey !== null && focusedKey === key;
                const isDimmed = dimmed ? dimmed(row) : false;
                const isMatched = matched ? matched(row) : undefined;
                const title = rowTitle ? rowTitle(row) : undefined;
                const extraRowClass = rowClassName ? rowClassName(row) : '';

                const bgClass = isSelected
                  ? 'bg-[var(--bg-selected)] text-[var(--text-1)]'
                  : isMatched
                    ? 'bg-[var(--focus-soft)] hover:bg-[var(--bg-hover)]'
                    : 'hover:bg-[var(--bg-hover)]';

                const focusClass =
                  isFocused && !isSelected
                    ? 'outline outline-1 outline-[var(--focus)] -outline-offset-1 bg-[var(--bg-hover)]'
                    : '';

                return (
                  <div
                    key={key}
                    id={`${instanceId}-row-${key}`}
                    ref={(el) => {
                      if (el) {
                        rowRefs.current.set(key, el);
                      } else {
                        rowRefs.current.delete(key);
                      }
                    }}
                    role="row"
                    aria-selected={isSelected}
                    data-selected={isSelected ? 'true' : 'false'}
                    data-focused={isFocused ? 'true' : 'false'}
                    data-tag-matched={
                      isMatched === undefined
                        ? undefined
                        : isMatched
                          ? 'true'
                          : 'false'
                    }
                    data-testid={
                      testIdPrefix ? `${testIdPrefix}-${key}` : undefined
                    }
                    title={title}
                    style={{ gridTemplateColumns }}
                    onClick={() => {
                      setFocusedKey(key);
                      onSelect?.(row);
                    }}
                    className={`piranha-table-row grid items-center min-h-[var(--row-h)] border-b border-[var(--line)] px-2 gap-x-2 text-[length:var(--fs-sm)] text-[var(--text-1)] ${
                      onSelect ? 'cursor-pointer' : ''
                    } ${bgClass} ${focusClass} ${isDimmed ? 'opacity-45' : ''} ${extraRowClass}`.trim()}
                  >
                    {columns.map((col) => (
                      <div
                        key={col.key}
                        role="gridcell"
                        className={`flex items-center min-w-0 ${alignClass(col.align)}`}
                      >
                        {col.render(row, idx)}
                      </div>
                    ))}
                  </div>
                );
              })}
            </div>
          );
        })
      )}
    </div>
  );
}
