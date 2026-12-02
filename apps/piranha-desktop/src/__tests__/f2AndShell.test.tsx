import fs from 'node:fs';
import path from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { resetMockBackendForTests } from '../api/tauriBridge';
import { buildPopulatedMockFrame } from '../api/mockFixture';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import { MainWorkstation } from '../windows/MainWorkstation';

function resetStore() {
  resetMockBackendForTests();
  useWorkstationStore.setState({
    frame: null,
    liveFrameCache: null,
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
    initialized: false,
  });
}

describe('WS-E F2 + Shell + Inspector', () => {
  beforeEach(() => {
    resetStore();
  });

  it('renders TopCommandBar underline tabs, sentiment strip, seesaw warning text, and bottom PRNH connection line', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('sentiment-thermometer');

    const topBar = screen.getByTestId('top-command-bar');
    expect(within(topBar).getByTestId('nav-tab-radar')).toHaveTextContent('盘中雷达');
    expect(within(topBar).getByTestId('nav-tab-ladder_reg')).toHaveTextContent('天梯·竞价·监管');
    expect(within(topBar).getByTestId('nav-tab-admin')).toHaveTextContent('云端控台');
    expect(within(topBar).getByTestId('engine-status-pill')).toHaveTextContent('云端·cn-shanghai-ecs01 14ms');

    // Seesaw warning renders as plain --warn text when true
    const nextFrame = buildPopulatedMockFrame();
    nextFrame.sentiment.defensive_seesaw_warning = true;
    act(() => {
      useWorkstationStore.setState({ frame: nextFrame });
    });
    expect(within(topBar).getByText('防御跷跷板')).toBeInTheDocument();

    // Bottom bar displays PRNH connection status moved from filter bar
    const bottomBar = screen.getByTestId('time-machine-bar');
    expect(within(bottomBar).getByTestId('bottom-connection-status')).toHaveTextContent(
      'PRNH 已加密 · 47.101.88.12:39527',
    );
  });

  it('renders single-line seal-withdraw ticker in AlertFilterStrip and keeps PRNH connect status out of it', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('alert-filter-strip');

    const filterStrip = screen.getByTestId('alert-filter-strip');
    const ticker = within(filterStrip).getByTestId('seal-withdraw-alert-ticker');
    expect(ticker).toHaveTextContent('10:18:40');
    expect(ticker).toHaveTextContent('荣丰控股');
    expect(ticker).toHaveTextContent('封单');
    expect(ticker).toHaveTextContent('-57%');

    // Clicking an alert selects the stock in InspectorDock
    fireEvent.click(within(ticker).getByTestId('seal-withdraw-alert-alrt-1'));
    await waitFor(() => {
      expect(screen.getByTestId('inspector-stock-code')).toHaveTextContent('000668');
    });

    // Connect cloud in F4 -> status-banner appears in bottom bar, NOT AlertFilterStrip
    fireEvent.click(screen.getByTestId('nav-tab-admin'));
    await screen.findByTestId('server-admin-console');
    fireEvent.change(screen.getByTestId('admin-addr-input'), {
      target: { value: '101.96.227.15:39527' },
    });
    fireEvent.change(screen.getByTestId('admin-password-input'), {
      target: { value: 'pass-123' },
    });
    fireEvent.click(screen.getByTestId('admin-connect-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('bottom-connection-status')).toHaveTextContent(
        'PRNH 已加密 · 101.96.227.15:39527',
      );
    });
    expect(filterStrip).not.toHaveTextContent('PRNH 加密长连接已建立');
    expect(within(filterStrip).getByTestId('seal-withdraw-alert-ticker')).toBeInTheDocument();
  });

  it('renders F2 连板天梯 as grouped DataTable with reasons, reason_detail, concepts, and no win-rate column', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    fireEvent.click(screen.getByTestId('nav-tab-ladder_reg'));
    fireEvent.click(screen.getByTestId('f2-subtab-ladder'));

    const ladderGrid = await screen.findByTestId('board-ladder-view');
    expect(ladderGrid).toHaveAttribute('role', 'grid');

    // Expected 11 column headers, without 胜率
    const headers = within(ladderGrid).getAllByRole('columnheader');
    const headerTexts = headers.map((h) => h.textContent?.trim());
    expect(headerTexts).toEqual([
      '名称',
      '角色',
      '级',
      '首封',
      '炸板',
      '封单',
      '封流比',
      '流值',
      '板块',
      '涨停原因',
      '概念',
    ]);
    expect(headerTexts).not.toContain('胜率');

    // Group headers ordered 5连板 down to 首板
    const grp5 = within(ladderGrid).getByTestId('ladder-row-group-5');
    expect(grp5).toHaveTextContent('5连板 · 1只');
    expect(grp5).toHaveTextContent('晋级率 100.0%');

    const grp1 = within(ladderGrid).getByTestId('ladder-row-group-1');
    expect(grp1).toHaveTextContent('首板 · 1只');

    // Row shows reason_detail in both title tooltip and 2nd line, plus lead_concepts
    const zgxRow = within(ladderGrid).getByTestId('ladder-row-002189');
    expect(zgxRow).toHaveTextContent('中光学');
    expect(zgxRow).toHaveTextContent('空间龙头');
    expect(zgxRow).toHaveTextContent('光学元件');
    expect(zgxRow).toHaveTextContent('兵装重组+汽车光电+智能眼镜');
    expect(zgxRow).toHaveTextContent('中国兵器装备集团旗下光学资产整合预期');
    expect(zgxRow.getAttribute('title')).toContain('中国兵器装备集团旗下光学资产整合预期');

    // Clicking a concept sets activeTagFilter and highlights matching rows
    const conceptBtn = within(zgxRow).getByRole('button', { name: /兵装重组/ });
    fireEvent.click(conceptBtn);
    expect(screen.getByTestId('active-tag-filter-chip')).toHaveTextContent('兵装重组');
    expect(zgxRow).toHaveAttribute('data-tag-matched', 'true');
  });

  it('renders F2 集合竞价监控 with 板块 and 概念 columns immediately after 标的', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    fireEvent.click(screen.getByTestId('nav-tab-ladder_reg'));
    fireEvent.click(screen.getByTestId('f2-subtab-auction'));

    const auctionGrid = await screen.findByTestId('call-auction-table');
    expect(auctionGrid).toHaveAttribute('role', 'grid');

    const headers = within(auctionGrid)
      .getAllByRole('columnheader')
      .map((h) => h.textContent?.trim());
    expect(headers.slice(0, 4)).toEqual(['标的', '板块', '概念', '撮合价']);

    const zgxAuction = within(auctionGrid).getByTestId('auction-row-002189');
    expect(zgxAuction).toHaveTextContent('中光学');
    expect(zgxAuction).toHaveTextContent('光学元件');
    expect(zgxAuction).toHaveTextContent('兵装重组');
    expect(zgxAuction).toHaveTextContent('竞价抢筹');
  });

  it('renders InspectorDock ranked concept_tags list with 12-row cap and 全部 N expander, plus F4 THS dict metrics', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('inspector-dock');

    // 002189 is initially selected and has > 12 concepts in mockFixture
    const conceptsSection = screen.getByTestId('inspector-concepts-list');
    const expandBtn = within(conceptsSection).getByTestId('inspector-concepts-expand');
    expect(expandBtn).toHaveTextContent('全部 14');

    // Initially 12 concept rows (+ 1 expander = 13 buttons)
    expect(within(conceptsSection).getAllByRole('button')).toHaveLength(13);

    fireEvent.click(expandBtn);
    expect(expandBtn).toHaveTextContent('收起');
    expect(within(conceptsSection).getAllByRole('button')).toHaveLength(15);

    // Check F4 THS concept coverage & last sync in Panel 3
    fireEvent.click(screen.getByTestId('nav-tab-admin'));
    await screen.findByTestId('admin-panel-dict');
    expect(screen.getByTestId('dict-ths-concept-count')).toHaveTextContent('5128');
    expect(screen.getByTestId('dict-ths-concept-sync')).toHaveTextContent('2026-12-01 08:52:04');
  });

  it('uses CSS tokens instead of hard-coded hex colors across all WS-E files', () => {
    const srcRoot = path.resolve(__dirname, '..');
    const wsEFiles = [
      'components/AuctionLadderRegView.tsx',
      'components/InspectorDock.tsx',
      'components/TopCommandBar.tsx',
      'components/AlertFilterStrip.tsx',
      'components/TimeMachineBar.tsx',
      'components/ServerAdminConsole.tsx',
      'windows/MainWorkstation.tsx',
      'windows/MiniHudWindow.tsx',
    ];
    const hexPattern = /#[0-9a-fA-F]{3,8}\b/g;
    const allowedBrandColors = new Set(['#E5202E', '#8B0A14', '#FF4D5A']);

    for (const rel of wsEFiles) {
      const content = fs.readFileSync(path.join(srcRoot, rel), 'utf8');
      const matches = content.match(hexPattern) ?? [];
      const disallowed =
        rel === 'components/TopCommandBar.tsx'
          ? matches.filter((m) => !allowedBrandColors.has(m))
          : matches;
      expect(disallowed, `Unexpected hex colors in ${rel}: ${disallowed.join(', ')}`).toEqual([]);
    }
  });
});
