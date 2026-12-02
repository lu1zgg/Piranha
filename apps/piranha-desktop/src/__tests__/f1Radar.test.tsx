import fs from 'node:fs';
import path from 'node:path';
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { buildPopulatedMockFrame } from '../api/mockFixture';
import { resetMockBackendForTests } from '../api/tauriBridge';
import { ResonanceMatrix } from '../components/ResonanceMatrix';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import type { RadarFrame } from '../types/piranha';

function seedStore(frame: RadarFrame) {
  useWorkstationStore.setState({
    frame,
    liveFrameCache: frame,
    activeTab: 'radar',
    activeSubTab: 'regulatory',
    filterNoise: true,
    filterSt: true,
    velocityWindow: 60,
    activeTagFilter: null,
    selectedStockCode: null,
    inspectorDetail: null,
    connectionState: null,
    adminOverview: null,
    replayDays: [],
    replayDate: '',
    replayActive: false,
    replayMinutesOffset: 63,
    replayPlaying: false,
    terminalTarget: 'Tdx',
    statusBanner: null,
    adminBusy: false,
    initialized: true,
  });
}

describe('WS-D F1 ResonanceMatrix', () => {
  beforeEach(() => {
    resetMockBackendForTests();
    seedStore(buildPopulatedMockFrame());
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('renders 3 table-driven panels with PanelHeader and removes old ClusterGroup chip walls and gene badges', () => {
    render(<ResonanceMatrix />);

    const colVel = screen.getByTestId('col-velocity');
    const colSeal = screen.getByTestId('col-seal');
    const colThemes = screen.getByTestId('col-limit-up');

    expect(within(colVel).getByText('涨速榜 · 1分钟')).toBeInTheDocument();
    expect(within(colVel).getByText('6 只')).toBeInTheDocument();

    expect(within(colSeal).getByText('封单监控')).toBeInTheDocument();
    expect(within(colSeal).getByText('6 只封板')).toBeInTheDocument();

    expect(within(colThemes).getByText('涨停主线')).toBeInTheDocument();
    expect(within(colThemes).getByText('20cm弹性配对')).toBeInTheDocument();

    // Old chip walls and gene badges must be gone
    for (const removedLabel of [
      '申万三级',
      '核心概念',
      '+号暗线',
      '省市地域',
      '双字词根',
      '单字词根',
      '人气龙头',
      '炸板排雷',
      '负溢价排雷',
      '异动预警',
      '涨停基因快览',
    ]) {
      expect(screen.queryByText(removedLabel)).not.toBeInTheDocument();
    }
  });

  it('renders velocity table columns, window switching, grab-money emphasis, code + turnover in tooltip, and top-1 concept before sector', () => {
    render(<ResonanceMatrix />);
    const colVel = screen.getByTestId('col-velocity');

    for (const colHeader of ['名称', '涨速', '涨幅', '抢筹额', '概念 · 板块']) {
      expect(within(colVel).getByRole('columnheader', { name: colHeader })).toBeInTheDocument();
    }

    // Code moves into row title tooltip, not a visible column
    const row300414 = screen.getByTestId('velocity-row-300414');
    expect(row300414).toHaveAttribute('title', expect.stringContaining('300414'));
    // Day turnover moved from a column into the row tooltip
    expect(row300414).toHaveAttribute('title', expect.stringContaining('成交额'));
    expect(within(row300414).queryByText('300414')).not.toBeInTheDocument();
    expect(within(row300414).getByText('20cm')).toBeInTheDocument();

    // 抢筹额 >= 5000万 uses --up, < 5000万 uses --text-1
    const grabHigh = within(row300414).getByText('1.42亿');
    expect(grabHigh.className).toContain('text-[var(--up)]');
    const row603726 = screen.getByTestId('velocity-row-603726');
    const grabLow = within(row603726).getByText('4680万');
    expect(grabLow.className).toContain('text-[var(--text-1)]');

    // Velocity >= 2% uses --warn
    expect(within(row300414).getByText('+7.42%').className).toContain('text-[var(--warn)]');

    // Top-1 concept (most related & strongest) then the sector, in one column
    // (中光学 lead_concepts: 兵装重组 +6.48%, 军工信息化 +4.92%, 智能眼镜 +3.15%)
    const row002189 = screen.getByTestId('velocity-row-002189');
    expect(row002189).toHaveTextContent('兵装重组');
    expect(row002189).not.toHaveTextContent('军工信息化');
    expect(row002189).not.toHaveTextContent('智能眼镜');

    // Switch velocity window to 10s -> header updates and values update
    act(() => {
      useWorkstationStore.getState().setVelocityWindow(10);
    });
    expect(within(colVel).getByText('涨速榜 · 10秒')).toBeInTheDocument();
    expect(within(row300414).getByText('+2.45%')).toBeInTheDocument();
  });

  it('caps hotspot strips at top 8 sorted by hit_count desc and filters noise', () => {
    const frame = buildPopulatedMockFrame();
    frame.velocity_col.concepts = Array.from({ length: 10 }, (_, idx) => ({
      dimension_key: `热点概念${idx + 1}`,
      hit_count: idx + 1,
      dragon_code: '002189',
      dragon_name: '中光学',
      dragon_change_pct: 10.0,
      lifecycle: 'Dominance',
      lifecycle_score: 90,
      is_noise: idx === 9, // hit_count=10 is noise
    }));
    frame.velocity_col.dark_themes_plus = [
      {
        dimension_key: '热点概念5',
        hit_count: 15, // higher hit_count replaces entry with same name
        dragon_code: '002189',
        dragon_name: '中光学',
        dragon_change_pct: 10.0,
        lifecycle: 'Dominance',
        lifecycle_score: 95,
        is_noise: false,
      },
    ];
    seedStore(frame);

    render(<ResonanceMatrix />);
    const strip = screen.getByTestId('velocity-hotspot-strip');
    const buttons = within(strip).getAllByRole('button');
    expect(buttons).toHaveLength(8);
    expect(buttons[0]).toHaveTextContent('热点概念515');
    expect(within(strip).queryByText('热点概念10')).not.toBeInTheDocument();
    expect(within(strip).queryByText('热点概念1')).not.toBeInTheDocument();

    fireEvent.click(buttons[0]);
    expect(useWorkstationStore.getState().activeTagFilter).toBe('热点概念5');
  });

  it('renders seal monitor with Grade, sector + top-1 ConceptText (no sector duplication), and signed 3s撤单 colors', () => {
    const frame = buildPopulatedMockFrame();
    frame.seal_stocks[0] = {
      ...frame.seal_stocks[0],
      industry_l3: 'IT服务Ⅱ',
      reasons: ['IT服务Ⅱ'],
      withdraw_3s_pct: -12.4, // < -10% -> --down
    };
    frame.seal_stocks[1] = {
      ...frame.seal_stocks[1],
      withdraw_3s_pct: -5.5, // -10%..-3% -> --warn
    };
    frame.seal_stocks[2] = {
      ...frame.seal_stocks[2],
      withdraw_3s_pct: -1.2, // > -3% -> --text-3
    };
    seedStore(frame);

    render(<ResonanceMatrix />);
    const colSeal = screen.getByTestId('col-seal');
    for (const colHeader of [
      '名称',
      '级',
      '封单',
      '封流比',
      '封成比',
      '3s撤单',
      '概念 · 板块',
    ]) {
      expect(within(colSeal).getByRole('columnheader', { name: colHeader })).toBeInTheDocument();
    }

    const row0 = screen.getByTestId(`seal-row-${frame.seal_stocks[0].code}`);
    // Sector appears once (no IT服务Ⅱ · IT服务Ⅱ duplication) and top-1 concept renders
    expect(within(row0).getAllByText('IT服务Ⅱ')).toHaveLength(1);
    expect(row0).toHaveTextContent('兵装重组');
    expect(row0).not.toHaveTextContent('智能眼镜');

    const wDown = within(row0).getByText('-12.4%');
    expect(wDown.className).toContain('text-[var(--down)]');

    const row1 = screen.getByTestId(`seal-row-${frame.seal_stocks[1].code}`);
    expect(within(row1).getByText('-5.5%').className).toContain('text-[var(--warn)]');

    const row2 = screen.getByTestId(`seal-row-${frame.seal_stocks[2].code}`);
    expect(within(row2).getByText('-1.2%').className).toContain('text-[var(--text-3)]');
  });

  it('merges and sorts 涨停主线 and dispatches stock/tag selection from 20cm弹性配对', async () => {
    const frame = buildPopulatedMockFrame();
    // Same theme in dark_themes_plus and concepts -> higher hit_count wins
    frame.limit_up_col.concepts.push({
      dimension_key: '兵装重组',
      hit_count: 11,
      dragon_code: '002189',
      dragon_name: '中光学',
      dragon_change_pct: 10.0,
      lifecycle: 'Dominance',
      lifecycle_score: 98.0,
      is_noise: false,
    });
    seedStore(frame);

    render(<ResonanceMatrix />);
    const themesGrid = screen.getByTestId('limit-up-themes-table');
    const themeRow = within(themesGrid).getByTestId('theme-row-兵装重组');
    expect(within(themeRow).getByText('11')).toBeInTheDocument();
    expect(within(themeRow).getByText('强势').className).toContain('text-[var(--up)]');

    fireEvent.click(themeRow);
    expect(useWorkstationStore.getState().activeTagFilter).toBe('兵装重组');

    // Clear filter and click 10cm dragon / 20cm elastic in pair table
    fireEvent.click(themeRow);
    expect(useWorkstationStore.getState().activeTagFilter).toBeNull();

    const pairRow = screen.getByTestId('elastic-pair-row-兵装重组-300414');
    fireEvent.click(within(pairRow).getByRole('button', { name: '中光学' }));
    expect(useWorkstationStore.getState().selectedStockCode).toBe('002189');

    fireEvent.click(within(pairRow).getByRole('button', { name: '中光防雷' }));
    expect(useWorkstationStore.getState().selectedStockCode).toBe('300414');
  });

  it('flashes newly entering velocity rows once on frame update', () => {
    vi.useFakeTimers();
    const frame1 = buildPopulatedMockFrame();
    seedStore(frame1);

    const { rerender } = render(<ResonanceMatrix />);
    expect(screen.queryByTestId('velocity-row-688981')).not.toBeInTheDocument();

    const frame2 = buildPopulatedMockFrame('10:18:45', '2026-12-01', 1043);
    frame2.velocity_stocks = [
      ...frame2.velocity_stocks,
      {
        ...frame2.velocity_stocks[0],
        code: '688981',
        name: '中芯国际',
        velocity_1m_pct: 4.5,
      },
    ];
    act(() => {
      useWorkstationStore.setState({ frame: frame2 });
    });
    rerender(<ResonanceMatrix />);

    const newRow = screen.getByTestId('velocity-row-688981');
    const flashingCells = newRow.querySelectorAll('[data-flash="up"]');
    expect(flashingCells.length).toBeGreaterThan(0);

    act(() => {
      vi.advanceTimersByTime(600);
    });
    expect(newRow.querySelectorAll('[data-flash="up"]').length).toBe(0);
  });

  it('enforces §5.2/§5.3 visual rules in ResonanceMatrix.tsx (no hex colors, no decorative icons, no rounded cards/pills)', () => {
    const filePath = path.resolve(__dirname, '../components/ResonanceMatrix.tsx');
    const source = fs.readFileSync(filePath, 'utf8');

    expect(source).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(source).not.toContain('lucide-react');
    expect(source).not.toMatch(/\brounded-/);
    expect(source).not.toContain('ClusterGroup');
  });
});
