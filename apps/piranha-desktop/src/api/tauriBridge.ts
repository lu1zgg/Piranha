import type {
  AdminCommand,
  AdminResponse,
  CloudConnectionConfig,
  ConnectionStatusSnapshot,
  ExternalTerminalTarget,
  LinkageDispatchResult,
  RadarFrame,
  ReplayDaySummary,
  RunMode,
  SavedCloudConfig,
  StaticDictSyncResult,
  StockInspectorDetail,
} from '../types/piranha';
import { MockBackendState, buildMockInspectorDetail } from './mockFixture';

export const EVENT_RADAR_FRAME = 'radar://frame';
export const EVENT_ENGINE_STATUS = 'engine://status';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

let mockBackend = new MockBackendState();

export function resetMockBackendForTests(): void {
  mockBackend = new MockBackendState();
}

export async function getLatestFrame(): Promise<RadarFrame | null> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<RadarFrame | null>('get_latest_frame');
  }
  return mockBackend.frame;
}

export async function getConnectionState(): Promise<ConnectionStatusSnapshot> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<ConnectionStatusSnapshot>('get_connection_state');
  }
  return mockBackend.connection;
}

export async function setRunMode(mode: RunMode): Promise<ConnectionStatusSnapshot> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<ConnectionStatusSnapshot>('set_run_mode', { mode });
  }
  return mockBackend.setRunMode(mode);
}

export async function probeServerFingerprint(addr: string): Promise<string> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<string>('probe_server_fingerprint', { addr });
  }
  return 'mock_ed25519_fingerprint_0123456789abcdef0123456789abcdef01234567';
}

export async function connectCloud(
  config: CloudConnectionConfig,
): Promise<ConnectionStatusSnapshot> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<ConnectionStatusSnapshot>('connect_cloud', { config });
  }
  return mockBackend.connectCloud(config);
}

export async function disconnectCloud(): Promise<ConnectionStatusSnapshot> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<ConnectionStatusSnapshot>('disconnect_cloud');
  }
  return mockBackend.disconnectCloud();
}

export async function getSavedCloudConfig(): Promise<SavedCloudConfig | null> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<SavedCloudConfig | null>('get_saved_cloud_config');
  }
  return null;
}

export async function forgetSavedCloudConfig(): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke<void>('forget_saved_cloud_config');
  }
}

export async function updateRadarSubscription(
  filterSt: boolean,
  velocityWindowSecs: number,
): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke<void>('update_radar_subscription', {
      filterSt,
      velocityWindowSecs,
    });
  }
}

export async function inspectStock(
  code: string,
  fallbackFrame?: RadarFrame | null,
): Promise<StockInspectorDetail | null> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<StockInspectorDetail | null>('inspect_stock', { code });
  }
  return buildMockInspectorDetail(code, fallbackFrame ?? mockBackend.frame);
}

export async function queryTimeMachineDays(): Promise<ReplayDaySummary[]> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<ReplayDaySummary[]>('query_time_machine_days');
  }
  return mockBackend.queryReplayDays();
}

export async function queryTimeMachineFrame(
  tradingDate: string,
  tsMs: number | null,
  timeHhmmss: string | null,
): Promise<RadarFrame | null> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<RadarFrame | null>('query_time_machine_frame', {
      tradingDate,
      tsMs,
      timeHhmmss,
    });
  }
  return mockBackend.queryReplayFrame(tradingDate, timeHhmmss ?? '10:18:42');
}

export async function executeAdminCommand(
  command: AdminCommand,
): Promise<AdminResponse> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<AdminResponse>('execute_admin_command', { command });
  }
  return mockBackend.executeAdminCommand(command);
}

export async function syncLocalDictToCloud(): Promise<StaticDictSyncResult> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<StaticDictSyncResult>('sync_local_dict_to_cloud');
  }
  return mockBackend.syncLocalDictToCloud();
}

export async function linkExternalStock(
  code: string,
  target: ExternalTerminalTarget,
): Promise<LinkageDispatchResult> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<LinkageDispatchResult>('dispatch_external_linkage', {
      code,
      target,
    });
  }
  return mockBackend.dispatchLinkage(code, target);
}

export async function openMiniHud(): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke<void>('open_mini_hud');
    return;
  }
  if (typeof window !== 'undefined' && typeof window.open === 'function') {
    window.open('/mini-hud.html', 'piranha-mini-hud', 'width=360,height=520');
  }
}

export async function closeMiniHud(): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke<void>('close_mini_hud');
    return;
  }
  if (typeof window !== 'undefined' && typeof window.close === 'function') {
    window.close();
  }
}

export async function setMiniHudAlwaysOnTop(alwaysOnTop: boolean): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke<void>('set_mini_hud_always_on_top', { alwaysOnTop });
  }
}

export async function subscribeWorkstationEvents(handlers: {
  onFrame: (frame: RadarFrame) => void;
  onStatus: (status: ConnectionStatusSnapshot) => void;
}): Promise<() => void> {
  if (isTauriRuntime()) {
    const { listen } = await import('@tauri-apps/api/event');
    const unlistenFrame = await listen<RadarFrame>(EVENT_RADAR_FRAME, (ev) => {
      handlers.onFrame(ev.payload);
    });
    const unlistenStatus = await listen<ConnectionStatusSnapshot>(
      EVENT_ENGINE_STATUS,
      (ev) => {
        handlers.onStatus(ev.payload);
      },
    );
    return () => {
      unlistenFrame();
      unlistenStatus();
    };
  }
  return () => {};
}
