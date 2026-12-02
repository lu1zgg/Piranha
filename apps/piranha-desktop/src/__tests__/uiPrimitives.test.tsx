import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  buildMockInspectorDetail,
  buildPopulatedMockFrame,
  createInitialMockAdminOverview,
} from '../api/mockFixture';
import {
  BoardTag,
  ConceptText,
  DataTable,
  FlashCell,
  Grade,
  PanelHeader,
  type Column,
} from '../components/ui';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import type { ConceptTag } from '../types/piranha';

interface SampleRow {
  id: string;
  name: string;
  tier: string;
  score: number;
  matched?: boolean;
  dimmed?: boolean;
}

const SAMPLE_ROWS: SampleRow[] = [
  { id: 'A', name: '中光学', tier: '5板', score: 20, matched: true },
  { id: 'B', name: '长城军工', tier: '4板', score: 35, matched: false },
  { id: 'C', name: '建设工业', tier: '4板', score: 10, dimmed: true },
];

const SAMPLE_COLUMNS: Column<SampleRow>[] = [
  {
    key: 'name',
    header: '名称',
    width: '1fr',
    render: (r) => r.name,
  },
  {
    key: 'score',
    header: '评分',
    width: 72,
    align: 'right',
    sortValue: (r) => r.score,
    render: (r) => r.score,
  },
];

describe('WS-C UI Primitives', () => {
  beforeEach(() => {
    useWorkstationStore.setState({ activeTagFilter: null });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  describe('DataTable', () => {
    it('renders grid roles, sticky header, selection, match/dim states, and row tooltip', () => {
      render(
        <DataTable
          columns={SAMPLE_COLUMNS}
          rows={SAMPLE_ROWS}
          rowKey={(r) => r.id}
          selectedKey="A"
          matched={(r) => Boolean(r.matched)}
          dimmed={(r) => Boolean(r.dimmed)}
          rowTitle={(r) => `代码 ${r.id}`}
          testIdPrefix="sample-row"
        />,
      );

      const grid = screen.getByRole('grid');
      expect(grid).toBeInTheDocument();
      expect(screen.getAllByRole('columnheader')).toHaveLength(2);

      const rowA = screen.getByTestId('sample-row-A');
      const rowB = screen.getByTestId('sample-row-B');
      const rowC = screen.getByTestId('sample-row-C');

      expect(rowA).toHaveAttribute('aria-selected', 'true');
      expect(rowA).toHaveAttribute('data-tag-matched', 'true');
      expect(rowA).toHaveAttribute('title', '代码 A');
      expect(rowB).toHaveAttribute('aria-selected', 'false');
      expect(rowB).toHaveAttribute('data-tag-matched', 'false');
      expect(rowC.className).toContain('opacity-45');
    });

    it('renders emptyText when rows is empty', () => {
      render(
        <DataTable
          columns={SAMPLE_COLUMNS}
          rows={[]}
          rowKey={(r) => r.id}
          emptyText="暂无符合条件标的"
        />,
      );

      expect(screen.getByText('暂无符合条件标的')).toBeInTheDocument();
    });

    it('sorts rows desc -> asc -> unsorted when clicking a sortable columnheader', () => {
      render(
        <DataTable
          columns={SAMPLE_COLUMNS}
          rows={SAMPLE_ROWS}
          rowKey={(r) => r.id}
          testIdPrefix="sort-row"
        />,
      );

      const scoreHeader = screen.getByRole('columnheader', { name: /评分/ });
      const getOrder = () =>
        screen
          .getAllByTestId(/^sort-row-[A-C]$/)
          .map((el) => el.getAttribute('data-testid'));

      expect(getOrder()).toEqual(['sort-row-A', 'sort-row-B', 'sort-row-C']);
      expect(scoreHeader).toHaveAttribute('aria-sort', 'none');

      // 1st click -> desc (35, 20, 10)
      fireEvent.click(scoreHeader);
      expect(scoreHeader).toHaveAttribute('aria-sort', 'descending');
      expect(scoreHeader).toHaveTextContent('▼');
      expect(getOrder()).toEqual(['sort-row-B', 'sort-row-A', 'sort-row-C']);

      // 2nd click -> asc (10, 20, 35)
      fireEvent.click(scoreHeader);
      expect(scoreHeader).toHaveAttribute('aria-sort', 'ascending');
      expect(scoreHeader).toHaveTextContent('▲');
      expect(getOrder()).toEqual(['sort-row-C', 'sort-row-A', 'sort-row-B']);

      // 3rd click -> back to original
      fireEvent.click(scoreHeader);
      expect(scoreHeader).toHaveAttribute('aria-sort', 'none');
      expect(getOrder()).toEqual(['sort-row-A', 'sort-row-B', 'sort-row-C']);
    });

    it('navigates with ArrowDown/ArrowUp/Home/End and triggers onSelect on Enter', () => {
      const onSelect = vi.fn();
      render(
        <DataTable
          columns={SAMPLE_COLUMNS}
          rows={SAMPLE_ROWS}
          rowKey={(r) => r.id}
          selectedKey="A"
          onSelect={onSelect}
          testIdPrefix="kbd-row"
        />,
      );

      const grid = screen.getByRole('grid');
      fireEvent.keyDown(grid, { key: 'ArrowDown' });
      expect(screen.getByTestId('kbd-row-B')).toHaveAttribute('data-focused', 'true');

      fireEvent.keyDown(grid, { key: 'End' });
      expect(screen.getByTestId('kbd-row-C')).toHaveAttribute('data-focused', 'true');

      fireEvent.keyDown(grid, { key: 'ArrowUp' });
      expect(screen.getByTestId('kbd-row-B')).toHaveAttribute('data-focused', 'true');

      fireEvent.keyDown(grid, { key: 'Enter' });
      expect(onSelect).toHaveBeenCalledTimes(1);
      expect(onSelect).toHaveBeenCalledWith(SAMPLE_ROWS[1]);

      fireEvent.keyDown(grid, { key: 'Home' });
      expect(screen.getByTestId('kbd-row-A')).toHaveAttribute('data-focused', 'true');
    });

    it('renders groupBy headers with label left and summary right and sorts within groups', () => {
      render(
        <DataTable
          columns={SAMPLE_COLUMNS}
          rows={SAMPLE_ROWS}
          rowKey={(r) => r.id}
          testIdPrefix="grp"
          groupBy={{
            groupKey: (r) => r.tier,
            renderGroupHeader: (tier, items) => ({
              label: `${tier} · ${items.length}只`,
              summary: '晋级率 50.0%',
            }),
          }}
        />,
      );

      const grp5 = screen.getByTestId('grp-group-5板');
      const grp4 = screen.getByTestId('grp-group-4板');
      expect(within(grp5).getByText('5板 · 1只')).toBeInTheDocument();
      expect(within(grp4).getByText('4板 · 2只')).toBeInTheDocument();
      expect(within(grp4).getByText('晋级率 50.0%')).toBeInTheDocument();
    });
  });

  describe('FlashCell', () => {
    it('flashes up/down for 600ms on numeric changes and respects reduced motion', () => {
      vi.useFakeTimers();

      const { rerender } = render(
        <FlashCell value={100} testId="flash-cell">
          100
        </FlashCell>,
      );

      const cell = screen.getByTestId('flash-cell');
      expect(cell).toHaveAttribute('data-flash', 'none');

      // Value increases -> flash up
      rerender(
        <FlashCell value={120} testId="flash-cell">
          120
        </FlashCell>,
      );
      expect(cell).toHaveAttribute('data-flash', 'up');
      expect(cell.className).toContain('piranha-flash-up');

      act(() => {
        vi.advanceTimersByTime(600);
      });
      expect(cell).toHaveAttribute('data-flash', 'none');

      // Value decreases -> flash down
      rerender(
        <FlashCell value={90} testId="flash-cell">
          90
        </FlashCell>,
      );
      expect(cell).toHaveAttribute('data-flash', 'down');
      expect(cell.className).toContain('piranha-flash-down');

      act(() => {
        vi.advanceTimersByTime(600);
      });
      expect(cell).toHaveAttribute('data-flash', 'none');

      // Reduced motion suppresses flash
      const origMatchMedia = window.matchMedia;
      window.matchMedia = vi.fn().mockImplementation((query: string) => ({
        matches: query === '(prefers-reduced-motion: reduce)',
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }));

      try {
        rerender(
          <FlashCell value={150} testId="flash-cell">
            150
          </FlashCell>,
        );
        expect(cell).toHaveAttribute('data-flash', 'none');
      } finally {
        window.matchMedia = origMatchMedia;
      }
    });

    it('supports flashOnMount when newly entering a list', () => {
      vi.useFakeTimers();
      render(
        <FlashCell value={42} flashOnMount testId="flash-mount">
          42
        </FlashCell>,
      );
      const cell = screen.getByTestId('flash-mount');
      expect(cell).toHaveAttribute('data-flash', 'up');
      act(() => {
        vi.advanceTimersByTime(600);
      });
      expect(cell).toHaveAttribute('data-flash', 'none');
    });
  });

  describe('PanelHeader', () => {
    it('renders title, mono count, and right-side controls without icons', () => {
      render(
        <PanelHeader
          testId="panel-hdr"
          title="涨速榜 · 1分钟"
          count="7 只"
          controls={<button type="button">切换</button>}
        />,
      );

      const hdr = screen.getByTestId('panel-hdr');
      expect(hdr).toHaveTextContent('涨速榜 · 1分钟');
      expect(hdr).toHaveTextContent('7 只');
      expect(within(hdr).getByRole('button', { name: '切换' })).toBeInTheDocument();
    });
  });

  describe('ConceptText', () => {
    const concepts: ConceptTag[] = [
      { name: '人形机器人', change_pct: 3.21, limit_up_count: 4, is_reason: true },
      { name: '减速器', change_pct: -1.45, limit_up_count: 0, is_reason: false },
      { name: '工业母机', change_pct: 0, limit_up_count: 1, is_reason: false },
    ];

    it('renders up to maxItems with semantic colors, full tooltip, and updates tag filter on click without bubbling', () => {
      const parentClick = vi.fn();
      render(
        <div onClick={parentClick}>
          <ConceptText concepts={concepts} maxItems={2} />
        </div>,
      );

      const container = screen.getByTitle(/工业母机/);
      expect(container).toHaveTextContent('人形机器人 +3.21% · 减速器 -1.45%');
      expect(container).not.toHaveTextContent('工业母机');

      const robotBtn = screen.getByRole('button', { name: /人形机器人/ });
      expect(robotBtn.querySelector('span')?.className).toContain('decoration-dotted');
      expect(robotBtn.textContent).toContain('+3.21%');

      fireEvent.click(robotBtn);
      expect(parentClick).not.toHaveBeenCalled();
      expect(useWorkstationStore.getState().activeTagFilter).toBe('人形机器人');
    });

    it('renders emptyText when concepts list is empty', () => {
      render(<ConceptText concepts={[]} />);
      expect(screen.getByText('--')).toBeInTheDocument();
    });
  });

  describe('Grade & BoardTag', () => {
    it('renders Grade S/A/B/C with expected semantic colors', () => {
      const { container } = render(
        <div>
          <Grade grade="GradeS" />
          <Grade grade="GradeA" />
          <Grade grade="GradeB" />
          <Grade grade="GradeC" />
        </div>,
      );

      expect(screen.getByText('S').className).toContain('text-[var(--up-strong)]');
      expect(screen.getByText('A').className).toContain('text-[var(--warn)]');
      expect(screen.getByText('B').className).toContain('text-[var(--text-2)]');
      expect(screen.getByText('C').className).toContain('text-[var(--text-3)]');
      expect(container.querySelectorAll('span')).toHaveLength(4);
    });

    it('renders BoardTag only for special boards or ST', () => {
      const { container } = render(
        <div>
          <BoardTag board="Main10" />
          <BoardTag board="ChiNext20" />
          <BoardTag board="Star20" />
          <BoardTag board="Bse30" />
          <BoardTag board="Main10" isSt />
        </div>,
      );

      expect(screen.getAllByText('20cm')).toHaveLength(2);
      expect(screen.getByText('30cm')).toBeInTheDocument();
      expect(screen.getByText('ST')).toBeInTheDocument();
      expect(container.querySelectorAll('span')).toHaveLength(4);
    });
  });

  describe('Proto & MockFixture contract §2', () => {
    it('populates all §2.2 fields on mock rows, inspector detail, and dict status', () => {
      const frame = buildPopulatedMockFrame();

      for (const row of frame.velocity_stocks) {
        expect(row.window_amount_yuan).toBeGreaterThan(0);
        expect(row.turnover_yuan).toBeGreaterThanOrEqual(row.window_amount_yuan);
        expect(row.lead_concepts.length).toBeGreaterThan(0);
        expect(row.lead_concepts.length).toBeLessThanOrEqual(3);
      }

      for (const row of frame.seal_stocks) {
        expect(row.lead_concepts.length).toBeGreaterThan(0);
        expect(row.lead_concepts.length).toBeLessThanOrEqual(3);
        expect(row.reasons).not.toContain(row.industry_l3);
      }

      for (const card of frame.limit_up_cards) {
        expect(card.lead_concepts.length).toBeGreaterThan(0);
        expect(card.lead_concepts.length).toBeLessThanOrEqual(3);
        expect(typeof card.reason_detail).toBe('string');
        expect(card.reasons).not.toContain(card.industry_l3);
      }

      for (const row of frame.auction_rows) {
        expect(row.industry_l3.length).toBeGreaterThan(0);
        expect(row.lead_concepts.length).toBeGreaterThan(0);
        expect(row.lead_concepts.length).toBeLessThanOrEqual(3);
      }

      const detail = buildMockInspectorDetail('002189', frame);
      expect(detail.concept_tags.length).toBeGreaterThan(12);
      expect(detail.concept_tags.length).toBeLessThanOrEqual(24);
      expect(detail.concept_tags[0].is_reason).toBe(true);

      const overview = createInitialMockAdminOverview();
      expect(overview.dict_status.ths_concept_stock_count).toBeGreaterThan(0);
      expect(overview.dict_status.ths_concept_last_sync).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/);
    });
  });
});
