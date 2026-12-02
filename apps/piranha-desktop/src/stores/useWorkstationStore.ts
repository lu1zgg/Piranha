import { create } from 'zustand';
import {
  connectCloud,
  disconnectCloud,
  executeAdminCommand,
  forgetSavedCloudConfig,
  getConnectionState,
  getLatestFrame,
  inspectStock,
  linkExternalStock,
  openMiniHud,
  queryTimeMachineDays,
  queryTimeMachineFrame,
  setRunMode,
  subscribeWorkstationEvents,
  syncLocalDictToCloud,
  updateRadarSubscription,
} from '../api/tauriBridge';
import type {
  AdminCommand,
  AdminOverview,
  CloudConnectionConfig,
  ConnectionStatusSnapshot,
  ExternalTerminalTarget,
  RadarFrame,
  ReplayDaySummary,
  RunMode,
  SecondarySubTab,
  StockInspectorDetail,
  VelocityWindowSecs,
  WorkstationTab,
} from '../types/piranha';

export interface WorkstationStoreState {
  frame: RadarFrame | null;
  liveFrameCache: RadarFrame | null;
  activeTab: WorkstationTab;
  activeSubTab: SecondarySubTab;
  filterNoise: boolean;
  filterSt: boolean;
  velocityWindow: VelocityWindowSecs;
  activeTagFilter: string | null;
  selectedStockCode: string | null;
  inspectorDetail: StockInspectorDetail | null;
  connectionState: ConnectionStatusSnapshot | null;
  adminOverview: AdminOverview | null;
  replayDays: ReplayDaySummary[];
  replayDate: string;
  replayActive: boolean;
  replayMinutesOffset: number;
  replayPlaying: boolean;
  terminalTarget: ExternalTerminalTarget;
  statusBanner: { tone: 'info' | 'warn' | 'error'; text: string } | null;
  adminBusy: boolean;
  initialized: boolean;

  bootstrap: () => Promise<() => void>;
  setActiveTab: (tab: WorkstationTab) => void;
  setActiveSubTab: (sub: SecondarySubTab) => void;
  toggleFilterNoise: () => void;
  toggleFilterSt: () => void;
  setVelocityWindow: (win: VelocityWindowSecs) => void;
  setActiveTagFilter: (tag: string | null) => void;
  toggleTagFilter: (tag: string) => void;
  selectStock: (code: string, dispatchExternal?: boolean) => Promise<void>;
  setTerminalTarget: (target: ExternalTerminalTarget) => void;
  triggerExternalLinkage: (code: string, target?: ExternalTerminalTarget) => Promise<void>;
  openMiniHudWindow: () => Promise<void>;
  refreshAdminOverview: () => Promise<void>;
  runAdminCommand: (cmd: AdminCommand) => Promise<void>;
  handleConnectCloud: (cfg: CloudConnectionConfig) => Promise<void>;
  handleDisconnectCloud: () => Promise<void>;
  handleForgetSavedCloudConfig: () => Promise<void>;
  handleRunModeChange: (mode: RunMode) => Promise<void>;
  handleSyncLocalDictToCloud: () => Promise<void>;
  setReplayDate: (date: string) => void;
  scrubReplayToOffset: (offsetMinutes: number) => Promise<void>;
  toggleReplayPlaying: () => void;
  exitReplayToLive: () => void;
  clearBanner: () => void;
}

/** Trading timeline helper: maps 0..240 continuous minutes across 09:15..15:00 */
export function offsetToTradingTime(offsetMinutes: number): string {
  // 0..15 -> 09:15..09:30; 15..135 -> 09:30..11:30; 135..255 -> 13:00..15:00
  const clamped = Math.max(0, Math.min(255, Math.round(offsetMinutes)));
  let totalMinutes: number;
  if (clamped <= 135) {
    totalMinutes = 9 * 60 + 15 + clamped;
  } else {
    totalMinutes = 13 * 60 + (clamped - 135);
  }
  const hh = Math.floor(totalMinutes / 60);
  const mm = totalMinutes % 60;
  return `${String(hh).padStart(2, '0')}:${String(mm).padStart(2, '0')}:00`;
}

export function matchesTagFilter(
  tag: string | null,
  fields: {
    name: string;
    industry_l3?: string;
    concepts?: string[];
    reasons?: string[];
    province?: string;
    city?: string;
  },
): boolean {
  if (!tag) return false;
  const q = tag.trim();
  if (!q) return false;
  if (fields.name.includes(q)) return true;
  if (fields.industry_l3 && fields.industry_l3.includes(q)) return true;
  if (fields.province && `${fields.province}·${fields.city ?? ''}`.includes(q)) return true;
  if (fields.concepts?.some((c) => c.includes(q))) return true;
  if (fields.reasons?.some((r) => r.includes(q))) return true;
  return false;
}

export const useWorkstationStore = create<WorkstationStoreState>((set, get) => ({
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

  bootstrap: async () => {
    const [latestFrame, connState, days] = await Promise.all([
      getLatestFrame(),
      getConnectionState(),
      queryTimeMachineDays(),
    ]);

    const initialCode =
      latestFrame?.limit_up_cards[0]?.code ??
      latestFrame?.velocity_stocks[0]?.code ??
      null;

    const initialInspector =
      initialCode && latestFrame
        ? await inspectStock(initialCode, latestFrame)
        : null;

    set({
      frame: latestFrame,
      liveFrameCache: latestFrame,
      connectionState: connState,
      replayDays: days,
      replayDate: days[0]?.trading_date ?? latestFrame?.trading_date ?? '',
      selectedStockCode: initialCode,
      inspectorDetail: initialInspector,
      initialized: true,
    });

    const unlisten = await subscribeWorkstationEvents({
      onFrame: (nextFrame) => {
        set((state) => ({
          liveFrameCache: nextFrame,
          frame: state.replayActive ? state.frame : nextFrame,
        }));
      },
      onStatus: (nextStatus) => {
        set({ connectionState: nextStatus });
      },
    });

    return unlisten;
  },

  setActiveTab: (tab) => {
    set({ activeTab: tab });
    if (tab === 'admin' && !get().adminOverview) {
      void get().refreshAdminOverview();
    }
  },

  setActiveSubTab: (sub) => set({ activeSubTab: sub }),

  toggleFilterNoise: () => set((s) => ({ filterNoise: !s.filterNoise })),

  toggleFilterSt: () => {
    const next = !get().filterSt;
    set({ filterSt: next });
    void updateRadarSubscription(next, get().velocityWindow);
  },

  setVelocityWindow: (win) => {
    set({ velocityWindow: win });
    void updateRadarSubscription(get().filterSt, win);
  },

  setActiveTagFilter: (tag) => set({ activeTagFilter: tag }),

  toggleTagFilter: (tag) =>
    set((s) => ({
      activeTagFilter: s.activeTagFilter === tag ? null : tag,
    })),

  selectStock: async (code, dispatchExternal = true) => {
    const currentFrame = get().frame;
    set({ selectedStockCode: code });
    try {
      const detail = await inspectStock(code, currentFrame);
      if (detail) {
        set({ inspectorDetail: detail });
      }
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `读取个股详情失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    }
    if (dispatchExternal) {
      try {
        await linkExternalStock(code, get().terminalTarget);
      } catch {
        // Non-fatal in browser preview / headless OS environments
      }
    }
  },

  setTerminalTarget: (target) => set({ terminalTarget: target }),

  triggerExternalLinkage: async (code, target) => {
    const resolvedTarget = target ?? get().terminalTarget;
    try {
      const res = await linkExternalStock(code, resolvedTarget);
      set({
        statusBanner: { tone: 'info', text: res.message },
      });
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `外部软件联动失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    }
  },

  openMiniHudWindow: async () => {
    try {
      await openMiniHud();
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `打开 MiniHUD 失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    }
  },

  refreshAdminOverview: async () => {
    set({ adminBusy: true });
    try {
      const resp = await executeAdminCommand('GetOverview');
      if ('Overview' in resp) {
        set({
          adminOverview: resp.Overview,
          replayDays: resp.Overview.replay_days,
        });
      } else if ('Err' in resp) {
        set({
          statusBanner: { tone: 'error', text: resp.Err.message },
        });
      }
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `拉取云端遥测失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  runAdminCommand: async (cmd) => {
    set({ adminBusy: true });
    try {
      const resp = await executeAdminCommand(cmd);
      if ('Overview' in resp) {
        set({
          adminOverview: resp.Overview,
          replayDays: resp.Overview.replay_days,
        });
      } else if ('Ok' in resp) {
        set({ statusBanner: { tone: 'info', text: resp.Ok.message } });
        const fresh = await executeAdminCommand('GetOverview');
        if ('Overview' in fresh) {
          set({
            adminOverview: fresh.Overview,
            replayDays: fresh.Overview.replay_days,
          });
        }
      } else if ('ReplayExportPayload' in resp) {
        const { trading_date, zstd_blob } = resp.ReplayExportPayload;
        set({
          statusBanner: {
            tone: 'info',
            text: `已导出 ${trading_date} 录像 (${zstd_blob.length} bytes Zstd)`,
          },
        });
      } else if ('Err' in resp) {
        set({ statusBanner: { tone: 'error', text: resp.Err.message } });
      }
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `指令执行失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  handleConnectCloud: async (cfg) => {
    set({ adminBusy: true });
    try {
      const nextConn = await connectCloud(cfg);
      set({
        connectionState: nextConn,
        statusBanner: nextConn.credential_warning
          ? { tone: 'warn', text: nextConn.credential_warning }
          : {
              tone: 'info',
              text: `PRNH 加密长连接已建立: ${cfg.addr}`,
            },
      });
      await get().refreshAdminOverview();
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: err instanceof Error ? err.message : String(err),
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  handleDisconnectCloud: async () => {
    set({ adminBusy: true });
    try {
      const nextConn = await disconnectCloud();
      set({
        connectionState: nextConn,
        statusBanner: { tone: 'warn', text: '已断开云端节点连接' },
      });
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: err instanceof Error ? err.message : String(err),
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  handleForgetSavedCloudConfig: async () => {
    set({ adminBusy: true });
    try {
      await forgetSavedCloudConfig();
      set({
        statusBanner: { tone: 'info', text: '已忘记已保存的云端服务器配置' },
      });
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: err instanceof Error ? err.message : String(err),
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  handleRunModeChange: async (mode) => {
    try {
      const nextConn = await setRunMode(mode);
      set({
        connectionState: nextConn,
        statusBanner: { tone: 'info', text: `运行模式已切换: ${mode}` },
      });
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: err instanceof Error ? err.message : String(err),
        },
      });
    }
  },

  handleSyncLocalDictToCloud: async () => {
    set({ adminBusy: true });
    try {
      const res = await syncLocalDictToCloud();
      set({ statusBanner: { tone: 'info', text: res.message } });
      await get().refreshAdminOverview();
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `住宅IP补采上传失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    } finally {
      set({ adminBusy: false });
    }
  },

  setReplayDate: (date) => set({ replayDate: date }),

  scrubReplayToOffset: async (offsetMinutes) => {
    const date = get().replayDate || get().frame?.trading_date || '2026-12-01';
    const hhmmss = offsetToTradingTime(offsetMinutes);
    set({
      replayMinutesOffset: offsetMinutes,
      replayActive: true,
    });
    try {
      const frame = await queryTimeMachineFrame(date, null, hhmmss);
      if (frame) {
        set({ frame });
      }
    } catch (err) {
      set({
        statusBanner: {
          tone: 'error',
          text: `时间机器读取失败: ${err instanceof Error ? err.message : String(err)}`,
        },
      });
    }
  },

  toggleReplayPlaying: () =>
    set((s) => ({
      replayActive: true,
      replayPlaying: !s.replayPlaying,
    })),

  exitReplayToLive: () =>
    set((s) => ({
      replayActive: false,
      replayPlaying: false,
      frame: s.liveFrameCache ?? s.frame,
    })),

  clearBanner: () => set({ statusBanner: null }),
}));
