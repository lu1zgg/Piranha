import fs from 'node:fs';
import path from 'node:path';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { resetMockBackendForTests } from '../api/tauriBridge';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import { MainWorkstation } from '../windows/MainWorkstation';
import { MiniHudWindow } from '../windows/MiniHudWindow';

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

function walkSourceFiles(dir: string): string[] {
  const results: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkSourceFiles(full));
    } else if (/\.(ts|tsx|css|html)$/.test(entry.name)) {
      results.push(full);
    }
  }
  return results;
}

describe('Piranha Workstation Frontend', () => {
  beforeEach(() => {
    resetStore();
  });

  it('switches between F1, F2, F4 tabs via keyboard and clears active tag filter via Esc', async () => {
    render(<MainWorkstation />);

    await screen.findByTestId('resonance-matrix');
    expect(screen.getByTestId('inspector-dock')).toBeInTheDocument();

    // Select a tag filter in F1
    const tagButtons = screen.getAllByTestId('cluster-tag-兵装重组');
    fireEvent.click(tagButtons[0]);
    expect(screen.getByTestId('active-tag-filter-chip')).toHaveTextContent('兵装重组');

    // Press Esc to clear active tag filter
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByTestId('active-tag-filter-chip')).not.toBeInTheDocument();

    // Press F2 -> Regulatory / Ladder / Auction view
    fireEvent.keyDown(window, { key: 'F2' });
    expect(await screen.findByTestId('auction-ladder-reg-view')).toBeInTheDocument();
    expect(screen.getByTestId('regulatory-monitor-table')).toBeInTheDocument();

    // Press F4 -> In-Client Server Admin Console
    fireEvent.keyDown(window, { key: 'F4' });
    expect(await screen.findByTestId('server-admin-console')).toBeInTheDocument();

    // Press F1 -> Back to Resonance Matrix
    fireEvent.keyDown(window, { key: 'F1' });
    expect(await screen.findByTestId('resonance-matrix')).toBeInTheDocument();
  });

  it('filters noise-word themes in F1 hotspot strips/themes and filters ST stocks across F1 tables', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    // Old ClusterGroup chip walls are removed in UI v2
    expect(screen.queryByText('双字词根')).not.toBeInTheDocument();
    expect(screen.queryByText('单字词根')).not.toBeInTheDocument();

    // Inject a noise concept into velocity_col.concepts to verify toggle-filter-noise on F1 strip
    const currentFrame = useWorkstationStore.getState().frame!;
    act(() => {
      useWorkstationStore.setState({
        frame: {
          ...currentFrame,
          velocity_col: {
            ...currentFrame.velocity_col,
            concepts: [
              ...currentFrame.velocity_col.concepts,
              {
                dimension_key: '融资融券',
                hit_count: 20,
                dragon_code: '600519',
                dragon_name: '贵州茅台',
                dragon_change_pct: 1.2,
                lifecycle: 'Neutral',
                lifecycle_score: 10,
                is_noise: true,
              },
            ],
          },
        },
      });
    });

    // Noise filter ON by default -> 融资融券 hidden from hotspot strip
    expect(screen.queryByTestId('cluster-tag-融资融券')).not.toBeInTheDocument();

    // Toggle noise filter OFF -> noise entry appears
    fireEvent.click(screen.getByTestId('toggle-filter-noise'));
    expect(screen.getByTestId('cluster-tag-融资融券')).toBeInTheDocument();

    // ST filter ON by default -> ST康美 (600518) hidden
    expect(screen.queryByTestId('velocity-row-600518')).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId('toggle-filter-st'));
    expect(screen.getByTestId('velocity-row-600518')).toBeInTheDocument();
  });

  it('highlights matching rows across all 3 columns when clicking a tag and updates InspectorDock without modals', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    // Click tag "兵装重组" -> rows across Col 1, Col 2, Col 3 match simultaneously
    const tagBtn = screen.getAllByTestId('cluster-tag-兵装重组')[0];
    fireEvent.click(tagBtn);

    expect(screen.getByTestId('velocity-row-300414')).toHaveAttribute('data-tag-matched', 'true');
    expect(screen.getByTestId('seal-row-002189')).toHaveAttribute('data-tag-matched', 'true');
    expect(screen.getByTestId('theme-row-兵装重组')).toHaveAttribute('data-tag-matched', 'true');
    expect(screen.getByTestId('elastic-pair-row-兵装重组-300414')).toHaveAttribute(
      'data-tag-matched',
      'true',
    );

    // Non-matching stock row is not matched
    expect(screen.getByTestId('seal-row-002208')).toHaveAttribute('data-tag-matched', 'false');

    // Click 长城军工 (601606) -> InspectorDock updates in-place with regulatory headroom, zero dialog/modal
    fireEvent.click(screen.getByTestId('seal-row-601606'));

    await waitFor(() => {
      expect(screen.getByTestId('inspector-stock-code')).toHaveTextContent('601606');
    });
    expect(screen.getByTestId('inspector-stock-name')).toHaveTextContent('长城军工');
    const gauge = screen.getByTestId('inspector-regulatory-gauge');
    expect(gauge).toHaveTextContent('异动铁笼测算');
    expect(gauge).toHaveTextContent('20.98');
    expect(gauge).toHaveTextContent('已触发监管');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('renders F2 Regulatory Monitoring table with 临界价, 距现价还差, 涨停必触发, and BSE 150% rows plus Ladder & Auction views', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    fireEvent.click(screen.getByTestId('nav-tab-ladder_reg'));
    const regTable = await screen.findByTestId('regulatory-monitor-table');

    expect(regTable).toHaveTextContent('临界价');
    expect(regTable).toHaveTextContent('距现价还差');

    // 中光学 (002189) -> 涨停必触发, 临界价 25.62, +3.06%
    const zgxRow = screen.getByTestId('reg-row-002189');
    expect(zgxRow).toHaveTextContent('中光学');
    expect(zgxRow).toHaveTextContent('25.62');
    expect(zgxRow).toHaveTextContent('+3.06%');
    expect(zgxRow).toHaveTextContent('涨停必触发');

    // 艾融软件 (830799) -> BSE 30cm 150% threshold
    const bseRow = screen.getByTestId('reg-row-830799');
    expect(bseRow).toHaveTextContent('艾融软件');
    expect(bseRow).toHaveTextContent('30cm北');
    expect(bseRow).toHaveTextContent('150%');
    expect(bseRow).toHaveTextContent('45.49');

    // Switch to Board Ladder sub-tab
    fireEvent.click(screen.getByTestId('f2-subtab-ladder'));
    const ladder = await screen.findByTestId('board-ladder-view');
    expect(ladder).toHaveTextContent('5连板');
    expect(ladder).toHaveTextContent('空间龙头');

    // Switch to Call Auction sub-tab
    fireEvent.click(screen.getByTestId('f2-subtab-auction'));
    const auction = await screen.findByTestId('call-auction-table');
    expect(auction).toHaveTextContent('竞价抢筹');
    expect(auction).toHaveTextContent('粤电力A');
    expect(auction).toHaveTextContent('核按钮');
  });

  it('renders F4 Server Admin Console login form + all 6 panels and invokes admin RPCs cleanly', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('resonance-matrix');

    fireEvent.click(screen.getByTestId('nav-tab-admin'));
    await screen.findByTestId('server-admin-console');

    // All 6 panels rendered
    expect(screen.getByTestId('admin-connection-bar')).toBeInTheDocument();
    expect(await screen.findByTestId('admin-panel-telemetry')).toBeInTheDocument();
    expect(screen.getByTestId('admin-panel-providers')).toBeInTheDocument();
    expect(screen.getByTestId('admin-panel-dict')).toBeInTheDocument();
    expect(screen.getByTestId('admin-panel-replay')).toBeInTheDocument();
    expect(screen.getByTestId('admin-panel-strategy')).toBeInTheDocument();
    expect(screen.getByTestId('admin-panel-security')).toBeInTheDocument();

    // Test binary TCP login form submission with optional Ed25519 fingerprint pin
    expect(screen.getByTestId('admin-fingerprint-input')).toBeInTheDocument();
    expect(screen.getByTestId('verified-server-fingerprint')).toHaveTextContent('sha256:');
    fireEvent.change(screen.getByTestId('admin-addr-input'), {
      target: { value: '10.0.0.8:39527' },
    });
    fireEvent.change(screen.getByTestId('admin-password-input'), {
      target: { value: 'strong-pass-123' },
    });
    fireEvent.click(screen.getByTestId('admin-connect-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('10.0.0.8:39527');
    });

    // Test Panel 1: Switch engine work mode
    fireEvent.click(screen.getByTestId('workmode-btn-ForceWake'));
    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('ForceWake');
    });

    // Test Panel 2: Provider speedtest
    fireEvent.click(screen.getByTestId('run-speedtest-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('测速完成');
    });

    // Test Panel 3: Residential IP dict sync upload
    fireEvent.click(screen.getByTestId('sync-residential-dict-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('5392');
    });

    // Test Panel 5: Save strategy config
    fireEvent.click(screen.getByTestId('save-strategy-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('策略配置已保存');
    });

    // Test Panel 6: Clear banned IPs
    fireEvent.click(screen.getByTestId('clear-banned-ips-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('status-banner')).toHaveTextContent('封禁 IP');
    });
  });

  it('scrubs Time-Machine bar into replay mode and returns to LIVE', async () => {
    render(<MainWorkstation />);
    await screen.findByTestId('time-machine-bar');

    expect(screen.getByTestId('time-machine-live-indicator')).toHaveTextContent('LIVE');

    fireEvent.change(screen.getByTestId('time-machine-scrubber'), {
      target: { value: '30' },
    });

    await waitFor(() => {
      expect(screen.getByTestId('time-machine-live-btn')).toBeInTheDocument();
    });
    expect(screen.getByTestId('time-machine-clock')).toHaveTextContent('09:45:00');

    fireEvent.click(screen.getByTestId('time-machine-live-btn'));
    expect(screen.getByTestId('time-machine-live-indicator')).toHaveTextContent('LIVE');
  });

  it('renders standalone MiniHudWindow with 3 pools and Always-on-Top pin toggle', async () => {
    render(<MiniHudWindow />);
    await screen.findByTestId('mini-hud-window');

    const sealed = screen.getByTestId('mini-pool-sealed');
    const broken = screen.getByTestId('mini-pool-broken');
    const retreat = screen.getByTestId('mini-pool-retreat');

    expect(within(sealed).getByText('实时封板池')).toBeInTheDocument();
    expect(within(sealed).getByText('中光学')).toBeInTheDocument();
    expect(within(broken).getByText('今日炸板池')).toBeInTheDocument();
    expect(within(broken).getByText('盈方微')).toBeInTheDocument();
    expect(within(retreat).getByText('断板退潮池')).toBeInTheDocument();
    expect(within(retreat).getByText('粤电力A')).toBeInTheDocument();

    const pinBtn = screen.getByTestId('mini-hud-pin-btn');
    expect(pinBtn).toHaveAttribute('aria-pressed', 'true');
    fireEvent.click(pinBtn);
    await waitFor(() => {
      expect(pinBtn).toHaveAttribute('aria-pressed', 'false');
    });
  });

  it('contains zero emojis and zero forbidden terminology across all frontend source files', () => {
    const srcRoot = path.resolve(__dirname, '..');
    const files = walkSourceFiles(srcRoot);
    expect(files.length).toBeGreaterThan(8);

    const forbiddenWord = '\u5148\u950b';
    const emojiPattern = /[\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}\u{2300}-\u{23FF}]/u;

    for (const file of files) {
      const content = fs.readFileSync(file, 'utf8');
      expect(content.includes(forbiddenWord), `Forbidden term found in ${file}`).toBe(false);
      expect(emojiPattern.test(content), `Emoji glyph found in ${file}`).toBe(false);
    }
  });
});
