import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { resetMockBackendForTests } from '../api/tauriBridge';
import * as tauriBridge from '../api/tauriBridge';
import { ServerAdminConsole } from '../components/ServerAdminConsole';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import { MiniHudWindow } from '../windows/MiniHudWindow';

vi.mock('../api/tauriBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/tauriBridge')>();
  return {
    ...actual,
    getSavedCloudConfig: vi.fn(actual.getSavedCloudConfig),
    forgetSavedCloudConfig: vi.fn(actual.forgetSavedCloudConfig),
    getLatestFrame: vi.fn(actual.getLatestFrame),
    subscribeWorkstationEvents: vi.fn(actual.subscribeWorkstationEvents),
  };
});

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

describe('Cloud Config Prefill & MiniHUD Resilience', () => {
  beforeEach(() => {
    resetStore();
    vi.mocked(tauriBridge.getSavedCloudConfig).mockReset().mockResolvedValue(null);
    vi.mocked(tauriBridge.forgetSavedCloudConfig).mockReset().mockResolvedValue(undefined);
    vi.mocked(tauriBridge.getLatestFrame).mockReset().mockResolvedValue(null);
    vi.mocked(tauriBridge.subscribeWorkstationEvents)
      .mockReset()
      .mockResolvedValue(() => {});
  });

  it('prefills ServerAdminConsole from mocked get_saved_cloud_config and handles forget', async () => {
    vi.mocked(tauriBridge.getSavedCloudConfig).mockResolvedValue({
      addr: '198.51.100.42:39527',
      username: 'trader01',
      device_name: 'Win-Workstation',
      has_saved_password: true,
      auto_connect: true,
    });

    render(<ServerAdminConsole />);

    const addrInput = screen.getByTestId('admin-addr-input') as HTMLInputElement;
    const userInput = screen.getByTestId('admin-username-input') as HTMLInputElement;
    const passInput = screen.getByTestId('admin-password-input') as HTMLInputElement;

    await waitFor(() => {
      expect(addrInput.value).toBe('198.51.100.42:39527');
      expect(userInput.value).toBe('trader01');
      expect(passInput.value).toBe('');
      expect(passInput.placeholder).toBe('已保存（留空则使用已保存密码）');
    });

    fireEvent.click(screen.getByTestId('admin-forget-btn'));

    await waitFor(() => {
      expect(tauriBridge.forgetSavedCloudConfig).toHaveBeenCalledTimes(1);
      expect(addrInput.value).toBe('');
      expect(userInput.value).toBe('');
      expect(passInput.placeholder).toBe('管理员密码');
    });
  });

  it('renders MiniHudWindow shell with empty-state text when getLatestFrame resolves null', async () => {
    vi.mocked(tauriBridge.getLatestFrame).mockResolvedValue(null);

    render(<MiniHudWindow />);

    await screen.findByTestId('mini-hud-window');
    expect(screen.getByText('MINI HUD')).toBeInTheDocument();

    const sealed = screen.getByTestId('mini-pool-sealed');
    const broken = screen.getByTestId('mini-pool-broken');
    const retreat = screen.getByTestId('mini-pool-retreat');

    expect(within(sealed).getByText('实时封板池')).toBeInTheDocument();
    expect(within(sealed).getByText('等待行情数据…')).toBeInTheDocument();
    expect(within(broken).getByText('今日炸板池')).toBeInTheDocument();
    expect(within(broken).getByText('等待行情数据…')).toBeInTheDocument();
    expect(within(retreat).getByText('断板退潮池')).toBeInTheDocument();
    expect(within(retreat).getByText('等待行情数据…')).toBeInTheDocument();
    expect(screen.queryByTestId('mini-hud-ipc-error')).not.toBeInTheDocument();
  });

  it('renders MiniHudWindow shell and surfaces non-fatal IPC error when getLatestFrame rejects', async () => {
    vi.mocked(tauriBridge.getLatestFrame).mockRejectedValue(
      new Error('ipc channel unavailable'),
    );

    render(<MiniHudWindow />);

    await screen.findByTestId('mini-hud-window');
    expect(screen.getByText('MINI HUD')).toBeInTheDocument();

    const errBanner = await screen.findByTestId('mini-hud-ipc-error');
    expect(errBanner).toHaveTextContent('ipc channel unavailable');

    expect(within(screen.getByTestId('mini-pool-sealed')).getByText('等待行情数据…')).toBeInTheDocument();
    expect(within(screen.getByTestId('mini-pool-broken')).getByText('等待行情数据…')).toBeInTheDocument();
    expect(within(screen.getByTestId('mini-pool-retreat')).getByText('等待行情数据…')).toBeInTheDocument();
  });
});
