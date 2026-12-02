import { useEffect, useState } from 'react';
import {
  Download,
  KeyRound,
  LogOut,
  Plus,
  Radio,
  RefreshCw,
  RotateCcw,
  Save,
  Shield,
  Trash2,
  Upload,
  Wifi,
  X,
} from 'lucide-react';
import { getSavedCloudConfig } from '../api/tauriBridge';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import type { EngineWorkMode, RunMode, StrategyConfig } from '../types/piranha';

function formatUptime(secs: number): string {
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  return `${days}d ${hours}h ${mins}m`;
}

export function ServerAdminConsole() {
  const connectionState = useWorkstationStore((s) => s.connectionState);
  const adminOverview = useWorkstationStore((s) => s.adminOverview);
  const adminBusy = useWorkstationStore((s) => s.adminBusy);
  const refreshAdminOverview = useWorkstationStore((s) => s.refreshAdminOverview);
  const runAdminCommand = useWorkstationStore((s) => s.runAdminCommand);
  const handleConnectCloud = useWorkstationStore((s) => s.handleConnectCloud);
  const handleDisconnectCloud = useWorkstationStore((s) => s.handleDisconnectCloud);
  const handleForgetSavedCloudConfig = useWorkstationStore(
    (s) => s.handleForgetSavedCloudConfig,
  );
  const handleRunModeChange = useWorkstationStore((s) => s.handleRunModeChange);
  const handleSyncLocalDictToCloud = useWorkstationStore(
    (s) => s.handleSyncLocalDictToCloud,
  );

  // Top binary TCP connection bar form state
  const [addr, setAddr] = useState(connectionState?.cloud_addr ?? '47.101.88.12:39527');
  const [username, setUsername] = useState('admin');
  const [password, setPassword] = useState('');
  const [expectedFingerprint, setExpectedFingerprint] = useState('');
  const [probingFp, setProbingFp] = useState(false);
  const [probeNotice, setProbeNotice] = useState<string | null>(null);
  const [deviceName, setDeviceName] = useState('Piranha-Desktop');
  const [hasSavedPassword, setHasSavedPassword] = useState(false);
  const [savedAccount, setSavedAccount] = useState<{ addr: string; username: string } | null>(
    null,
  );

  // Panel 3: THS cookie input
  const [thsCookieInput, setThsCookieInput] = useState('');

  // Panel 5: Strategy config local draft
  const [strategyDraft, setStrategyDraft] = useState<StrategyConfig | null>(null);
  const [newStopword, setNewStopword] = useState('');
  const [newHoliday, setNewHoliday] = useState('');

  // Panel 6: Change credentials form
  const [newUsername, setNewUsername] = useState('');
  const [oldPassword, setOldPassword] = useState('');
  const [newPassword, setNewPassword] = useState('');

  useEffect(() => {
    let active = true;
    void getSavedCloudConfig()
      .then((saved) => {
        if (!active || !saved) return;
        setAddr(saved.addr);
        setUsername(saved.username);
        setDeviceName(saved.device_name || 'Piranha-Desktop');
        setHasSavedPassword(saved.has_saved_password);
        setSavedAccount({
          addr: saved.addr.trim().toLowerCase(),
          username: saved.username.trim(),
        });
        setPassword('');
      })
      .catch(() => {
        // non-fatal
      });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (!adminOverview) {
      void refreshAdminOverview();
    }
  }, [adminOverview, refreshAdminOverview]);

  useEffect(() => {
    if (adminOverview?.strategy) {
      setStrategyDraft(adminOverview.strategy);
    }
  }, [adminOverview?.strategy]);

  const currentRunMode: RunMode = connectionState?.run_mode ?? 'CloudPreferred';

  const onProbeFingerprint = async () => {
    setProbingFp(true);
    setProbeNotice(null);
    try {
      const { probeServerFingerprint } = await import('../api/tauriBridge');
      const fp = await probeServerFingerprint(addr);
      setExpectedFingerprint(fp);
      setProbeNotice(`已探测服务端指纹 sha256:${fp.slice(0, 16)}…，请与 VPS 控制台核对一致后再登录`);
    } catch (err) {
      setProbeNotice(`探测指纹失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setProbingFp(false);
    }
  };

  const onLoginSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedFp = expectedFingerprint.trim();
    const submittedPassword = password;
    setPassword('');
    await handleConnectCloud({
      addr,
      username,
      password: submittedPassword,
      device_name: deviceName,
      expected_server_fingerprint: trimmedFp ? trimmedFp : null,
    });
    try {
      const saved = await getSavedCloudConfig();
      if (saved) {
        setHasSavedPassword(saved.has_saved_password);
        setSavedAccount({
          addr: saved.addr.trim().toLowerCase(),
          username: saved.username.trim(),
        });
      }
    } catch {
      // non-fatal
    }
  };

  const onForgetSaved = async () => {
    await handleForgetSavedCloudConfig();
    setHasSavedPassword(false);
    setSavedAccount(null);
    setAddr('');
    setUsername('');
    setPassword('');
    setExpectedFingerprint('');
    setDeviceName('Piranha-Desktop');
  };

  const showSavedPasswordPlaceholder =
    hasSavedPassword &&
    savedAccount !== null &&
    addr.trim().toLowerCase() === savedAccount.addr &&
    username.trim() === savedAccount.username;

  const addStopword = () => {
    const word = newStopword.trim();
    if (!word || !strategyDraft) return;
    if (!strategyDraft.stopwords.includes(word)) {
      setStrategyDraft({
        ...strategyDraft,
        stopwords: [...strategyDraft.stopwords, word],
      });
    }
    setNewStopword('');
  };

  const removeStopword = (word: string) => {
    if (!strategyDraft) return;
    setStrategyDraft({
      ...strategyDraft,
      stopwords: strategyDraft.stopwords.filter((w) => w !== word),
    });
  };

  const addHoliday = () => {
    const d = newHoliday.trim();
    if (!d || !strategyDraft) return;
    if (!strategyDraft.holiday_dates.includes(d)) {
      setStrategyDraft({
        ...strategyDraft,
        holiday_dates: [...strategyDraft.holiday_dates, d],
      });
    }
    setNewHoliday('');
  };

  const removeHoliday = (dateStr: string) => {
    if (!strategyDraft) return;
    setStrategyDraft({
      ...strategyDraft,
      holiday_dates: strategyDraft.holiday_dates.filter((d) => d !== dateStr),
    });
  };

  return (
    <div
      className="flex-1 min-w-0 flex flex-col bg-[var(--bg-canvas)] h-full overflow-hidden"
      data-testid="server-admin-console"
    >
      {/* Inline Top Connection & Binary TCP PRNH Auth Bar */}
      <form
        onSubmit={onLoginSubmit}
        className="shrink-0 bg-[var(--bg-header)] hairline-b px-3 py-2 flex flex-wrap items-center justify-between gap-2"
        data-testid="admin-connection-bar"
      >
        <div className="flex flex-wrap items-center gap-2">
          <div className="text-[length:var(--fs-sm)] font-semibold text-[var(--text-1)] pr-2 hairline-r">
            PRNH 二进制 TCP 加密直连
          </div>

          <input
            type="text"
            value={addr}
            onChange={(e) => setAddr(e.target.value)}
            placeholder="服务器 IP:端口"
            aria-label="服务器地址"
            data-testid="admin-addr-input"
            className="piranha-input mono-num w-[170px]"
          />
          <input
            type="text"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            placeholder="管理员账号"
            aria-label="管理员账号"
            data-testid="admin-username-input"
            className="piranha-input w-[110px]"
          />
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={
              showSavedPasswordPlaceholder
                ? '已保存（留空则使用已保存密码）'
                : '管理员密码'
            }
            aria-label="管理员密码"
            data-testid="admin-password-input"
            className="piranha-input w-[180px]"
          />
          <input
            type="text"
            value={expectedFingerprint}
            onChange={(e) => setExpectedFingerprint(e.target.value)}
            placeholder="Ed25519 指纹 (首次连接需先探测并核对)"
            aria-label="服务端 Ed25519 指纹"
            data-testid="admin-fingerprint-input"
            className="piranha-input mono-num w-[220px]"
          />

          <button
            type="button"
            disabled={adminBusy || probingFp || !addr.trim()}
            onClick={() => void onProbeFingerprint()}
            data-testid="admin-probe-fp-btn"
            className="piranha-btn"
          >
            <Shield className="w-3.5 h-3.5" strokeWidth={1.5} />
            <span>{probingFp ? '探测中' : '探测指纹'}</span>
          </button>

          <select
            value={currentRunMode}
            onChange={(e) => void handleRunModeChange(e.target.value as RunMode)}
            aria-label="运行模式"
            data-testid="admin-runmode-select"
            className="piranha-input w-[150px]"
          >
            <option value="CloudPreferred">云端优先自动容灾</option>
            <option value="LocalOnly">强制本地独立</option>
            <option value="CloudOnly">仅云端模式</option>
          </select>

          <button
            type="submit"
            disabled={adminBusy}
            data-testid="admin-connect-btn"
            className="piranha-btn piranha-btn-primary"
          >
            <Wifi className="w-3.5 h-3.5" strokeWidth={1.5} />
            <span>连接登录</span>
          </button>

          <button
            type="button"
            disabled={adminBusy}
            onClick={() => void handleDisconnectCloud()}
            data-testid="admin-disconnect-btn"
            className="piranha-btn"
          >
            <LogOut className="w-3.5 h-3.5" strokeWidth={1.5} />
            <span>断开</span>
          </button>

          <button
            type="button"
            disabled={adminBusy}
            onClick={() => void onForgetSaved()}
            data-testid="admin-forget-btn"
            className="piranha-btn text-[length:var(--fs-xs)]"
          >
            <Trash2 className="w-3 h-3" strokeWidth={1.5} />
            <span>忘记已保存的服务器</span>
          </button>
        </div>

        <button
          type="button"
          disabled={adminBusy}
          onClick={() => void refreshAdminOverview()}
          data-testid="admin-refresh-btn"
          className="piranha-btn"
        >
          <RefreshCw className="w-3.5 h-3.5" strokeWidth={1.5} />
          <span>刷新遥测</span>
        </button>
      </form>

      {probeNotice && (
        <div
          className="shrink-0 px-3 py-1 bg-[var(--bg-pane)] hairline-b text-[length:var(--fs-xs)] text-[var(--focus)] mono-num"
          data-testid="admin-probe-notice"
        >
          {probeNotice}
        </div>
      )}

      {/* 6 Structured 1px-Hairline Operational Panels */}
      <div className="flex-1 min-h-0 piranha-scroll p-3">
        {!adminOverview ? (
          <div className="py-12 text-center text-[var(--text-2)]">
            正在通过加密通道读取服务端 6 维管理遥测...
          </div>
        ) : (
          <div className="grid grid-cols-1 xl:grid-cols-2 gap-3">
            {/* Panel 1: Host Telemetry & Online Sessions */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-telemetry"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  1. 主机遥测与在线会话
                </span>
                <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-2)]">
                  {adminOverview.session_phase} · 运行 {formatUptime(adminOverview.uptime_secs)}
                </span>
              </div>

              <div className="p-3 space-y-3">
                <div className="grid grid-cols-4 gap-2">
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">CPU 占用</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--text-1)]">
                      {adminOverview.cpu_usage_pct.toFixed(1)}%
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">内存</div>
                    <div className="mono-num text-[14px] font-semibold text-[var(--text-1)]">
                      {adminOverview.mem_used_mb}/{adminOverview.mem_total_mb}M
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">磁盘剩余</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--down)]">
                      {adminOverview.disk_free_gb.toFixed(1)}G
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">在线端数</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--focus)]">
                      {adminOverview.sessions.length}
                    </div>
                  </div>
                </div>

                {/* Verified Ed25519 Server Fingerprint (TOFU / Pin) */}
                <div
                  className="flex items-center justify-between gap-2 px-2 py-1.5 bg-[var(--bg-canvas)] border border-[var(--line)] text-[length:var(--fs-xs)]"
                  data-testid="verified-server-fingerprint"
                >
                  <span className="text-[var(--text-2)] shrink-0">已验证服务端 Ed25519 指纹</span>
                  <span className="mono-num text-[var(--down)] truncate">
                    {connectionState?.cloud_server_fingerprint
                      ? `sha256:${connectionState.cloud_server_fingerprint}`
                      : '未连接云端节点 (本地独立模式)'}
                  </span>
                </div>

                {/* Engine Work Mode Switcher */}
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[length:var(--fs-xs)] text-[var(--text-2)]">云端引擎调度模式</span>
                  <div className="flex items-center gap-1">
                    {(
                      [
                        { mode: 'Auto', label: '自动调度' },
                        { mode: 'ForceWake', label: '强制唤醒测试' },
                        { mode: 'ForceSleep', label: '强制休眠' },
                      ] as { mode: EngineWorkMode; label: string }[]
                    ).map((item) => (
                      <button
                        key={item.mode}
                        type="button"
                        disabled={adminBusy}
                        onClick={() =>
                          void runAdminCommand({
                            SetEngineWorkMode: { mode: item.mode },
                          })
                        }
                        data-testid={`workmode-btn-${item.mode}`}
                        className={`px-2 py-1 rounded-[3px] border text-[length:var(--fs-xs)] cursor-pointer ${
                          adminOverview.engine_work_mode === item.mode
                            ? 'bg-[var(--bg-selected)] border-[var(--focus)] text-[var(--focus)] font-medium'
                            : 'bg-[var(--bg-canvas)] border-[var(--line)] text-[var(--text-2)] hover:text-[var(--text-1)]'
                        }`}
                      >
                        {item.label}
                      </button>
                    ))}
                  </div>
                </div>

                {/* Online Sessions Table */}
                <div className="border border-[var(--line)] overflow-hidden">
                  <table className="w-full text-[length:var(--fs-xs)] border-collapse">
                    <thead className="bg-[var(--bg-canvas)] text-[var(--text-3)]">
                      <tr className="hairline-b">
                        <th className="py-1 px-2 text-left font-medium">设备 / 账号</th>
                        <th className="py-1 px-2 text-left font-medium">远端 IP</th>
                        <th className="py-1 px-2 text-right font-medium">RTT</th>
                        <th className="py-1 px-2 text-right font-medium">操作</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--line)]">
                      {adminOverview.sessions.map((sess) => (
                        <tr key={sess.session_id} className="hover:bg-[var(--bg-hover)]">
                          <td className="py-1.5 px-2">
                            <span className="text-[var(--text-1)] font-medium">
                              {sess.device_name}
                            </span>
                            <span className="text-[var(--text-3)] ml-1.5 mono-num">
                              {sess.username}
                            </span>
                          </td>
                          <td className="py-1.5 px-2 mono-num text-[var(--text-2)]">
                            {sess.remote_ip}
                          </td>
                          <td className="py-1.5 px-2 text-right mono-num text-[var(--down)]">
                            {sess.latency_ms}ms
                          </td>
                          <td className="py-1.5 px-2 text-right">
                            <button
                              type="button"
                              disabled={adminBusy}
                              onClick={() =>
                                void runAdminCommand({
                                  KickSession: { session_id: sess.session_id },
                                })
                              }
                              data-testid={`kick-session-${sess.session_id}`}
                              className="px-1.5 py-0.5 rounded-[3px] border border-[var(--up)] bg-[var(--flash-up)] text-[var(--up)] cursor-pointer"
                            >
                              强制下线
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </section>

            {/* Panel 2: Free Data Provider Speedtest & Primary Control */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-providers"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  2. 免费数据源测速与主备控制
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() =>
                      void runAdminCommand({
                        SetTelegraphEnabled: {
                          enabled: !adminOverview.telegraph_enabled,
                        },
                      })
                    }
                    data-testid="toggle-telegraph-btn"
                    className={`piranha-btn h-[22px] text-[length:var(--fs-xs)] ${
                      adminOverview.telegraph_enabled
                        ? 'piranha-btn-primary'
                        : 'piranha-btn-warn'
                    }`}
                  >
                    <Radio className="w-3 h-3" strokeWidth={1.5} />
                    <span>
                      电报流: {adminOverview.telegraph_enabled ? '运行中' : '已暂停'}
                    </span>
                  </button>
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() => void runAdminCommand('RunProviderSpeedtest')}
                    data-testid="run-speedtest-btn"
                    className="piranha-btn h-[22px] text-[length:var(--fs-xs)]"
                  >
                    一键全节点测速择优
                  </button>
                </div>
              </div>

              <div className="p-3">
                <div className="border border-[var(--line)] overflow-hidden">
                  <table className="w-full text-[length:var(--fs-xs)] border-collapse">
                    <thead className="bg-[var(--bg-canvas)] text-[var(--text-3)]">
                      <tr className="hairline-b">
                        <th className="py-1.5 px-2 text-left font-medium">行情节点</th>
                        <th className="py-1.5 px-2 text-right font-medium">延迟</th>
                        <th className="py-1.5 px-2 text-right font-medium">异常次数</th>
                        <th className="py-1.5 px-2 text-right font-medium">状态 / 切换</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--line)]">
                      {adminOverview.providers.map((prov) => (
                        <tr key={prov.provider_id} className="hover:bg-[var(--bg-hover)]">
                          <td className="py-1.5 px-2">
                            <div className="text-[var(--text-1)] font-medium">{prov.name}</div>
                            <div className="mono-num text-[10px] text-[var(--text-3)]">
                              {prov.provider_id} · {prov.last_ok_time}
                            </div>
                          </td>
                          <td className="py-1.5 px-2 text-right mono-num text-[var(--down)] font-medium">
                            {prov.latency_ms}ms
                          </td>
                          <td className="py-1.5 px-2 text-right mono-num text-[var(--text-2)]">
                            {prov.error_count}
                          </td>
                          <td className="py-1.5 px-2 text-right">
                            {prov.is_active_primary ? (
                              <span className="text-[var(--down)] font-medium">
                                当前主源
                              </span>
                            ) : (
                              <button
                                type="button"
                                disabled={adminBusy}
                                onClick={() =>
                                  void runAdminCommand({
                                    SwitchPrimaryProvider: {
                                      category: prov.category,
                                      provider_id: prov.provider_id,
                                    },
                                  })
                                }
                                data-testid={`switch-provider-${prov.provider_id}`}
                                className="px-1.5 py-0.5 rounded-[3px] border border-[var(--line-strong)] bg-[var(--bg-canvas)] text-[var(--text-1)] hover:border-[var(--focus)] cursor-pointer"
                              >
                                设为主源
                              </button>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </section>

            {/* Panel 3: Static Gene Dictionary & Residential IP Sync */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-dict"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  3. 静态基因字典与住宅IP补采
                </span>
                <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-2)]">
                  最近同步 {adminOverview.dict_status.last_sync_date}{' '}
                  {adminOverview.dict_status.last_sync_time}
                </span>
              </div>

              <div className="p-3 space-y-3">
                <div className="grid grid-cols-2 md:grid-cols-4 gap-2">
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">全A股字典</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--text-1)]">
                      {adminOverview.dict_status.stock_count}
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">申万三级行业</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--text-1)]">
                      {adminOverview.dict_status.industry_l3_count}
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">概念题材库</div>
                    <div className="mono-num text-[15px] font-semibold text-[var(--text-1)]">
                      {adminOverview.dict_status.concept_count}
                    </div>
                  </div>
                  <div className="p-2 bg-[var(--bg-canvas)] border border-[var(--line)]">
                    <div className="text-[10px] text-[var(--text-3)]">同花顺概念覆盖</div>
                    <div
                      className="mono-num text-[15px] font-semibold text-[var(--text-1)]"
                      data-testid="dict-ths-concept-count"
                    >
                      {adminOverview.dict_status.ths_concept_stock_count}
                    </div>
                    <div
                      className="mono-num text-[10px] text-[var(--text-3)] truncate"
                      data-testid="dict-ths-concept-sync"
                      title={adminOverview.dict_status.ths_concept_last_sync || '未同步'}
                    >
                      {adminOverview.dict_status.ths_concept_last_sync || '未同步'}
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() => void runAdminCommand('TriggerStaticSync')}
                    data-testid="trigger-static-sync-btn"
                    className="piranha-btn"
                  >
                    <RefreshCw className="w-3.5 h-3.5" strokeWidth={1.5} />
                    <span>云端立即重同步</span>
                  </button>
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() => void handleSyncLocalDictToCloud()}
                    data-testid="sync-residential-dict-btn"
                    className="piranha-btn piranha-btn-primary"
                  >
                    <Upload className="w-3.5 h-3.5" strokeWidth={1.5} />
                    <span>本机住宅IP补采并上传云端</span>
                  </button>
                </div>

                <div className="flex items-center gap-2">
                  <input
                    type="password"
                    value={thsCookieInput}
                    onChange={(e) => setThsCookieInput(e.target.value)}
                    placeholder={
                      adminOverview.dict_status.ths_cookie_configured
                        ? '同花顺 Cookie 已配置（输入新值覆盖）'
                        : '粘贴同花顺问财 Cookie'
                    }
                    aria-label="同花顺 Cookie"
                    data-testid="ths-cookie-input"
                    className="piranha-input flex-1"
                  />
                  <button
                    type="button"
                    disabled={adminBusy || !thsCookieInput.trim()}
                    onClick={() => {
                      void runAdminCommand({
                        UpdateThsCookie: { cookie: thsCookieInput },
                      });
                      setThsCookieInput('');
                    }}
                    data-testid="update-ths-cookie-btn"
                    className="piranha-btn"
                  >
                    更新同花顺 Cookie
                  </button>
                </div>
              </div>
            </section>

            {/* Panel 4: Time-Machine Replay Storage Management */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-replay"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  4. 时间机器录像存储管理
                </span>
                <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-2)]">
                  {adminOverview.replay_days.length} 个交易日归档
                </span>
              </div>

              <div className="p-3">
                <div className="border border-[var(--line)] overflow-hidden">
                  <table className="w-full text-[length:var(--fs-xs)] border-collapse">
                    <thead className="bg-[var(--bg-canvas)] text-[var(--text-3)]">
                      <tr className="hairline-b">
                        <th className="py-1.5 px-2 text-left font-medium">交易日期</th>
                        <th className="py-1.5 px-2 text-right font-medium">快照帧数</th>
                        <th className="py-1.5 px-2 text-right font-medium">Zstd 体积</th>
                        <th className="py-1.5 px-2 text-right font-medium">操作</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--line)]">
                      {adminOverview.replay_days.map((day) => (
                        <tr key={day.trading_date} className="hover:bg-[var(--bg-hover)]">
                          <td className="py-1.5 px-2 mono-num text-[var(--text-1)] font-medium">
                            {day.trading_date}
                          </td>
                          <td className="py-1.5 px-2 text-right mono-num text-[var(--text-2)]">
                            {day.frame_count}
                          </td>
                          <td className="py-1.5 px-2 text-right mono-num text-[var(--text-1)]">
                            {(day.compressed_bytes / (1024 * 1024)).toFixed(1)} MB
                          </td>
                          <td className="py-1.5 px-2 text-right">
                            <div className="inline-flex items-center gap-1">
                              <button
                                type="button"
                                disabled={adminBusy}
                                onClick={() =>
                                  void runAdminCommand({
                                    ExportReplayDay: { trading_date: day.trading_date },
                                  })
                                }
                                data-testid={`export-replay-${day.trading_date}`}
                                className="px-1.5 py-0.5 rounded-[3px] border border-[var(--line-strong)] bg-[var(--bg-canvas)] text-[var(--text-1)] hover:border-[var(--focus)] cursor-pointer inline-flex items-center gap-1"
                              >
                                <Download className="w-3 h-3" strokeWidth={1.5} />
                                导出到本地
                              </button>
                              <button
                                type="button"
                                disabled={adminBusy}
                                onClick={() =>
                                  void runAdminCommand({
                                    DeleteReplayDay: { trading_date: day.trading_date },
                                  })
                                }
                                data-testid={`delete-replay-${day.trading_date}`}
                                className="px-1.5 py-0.5 rounded-[3px] border border-[var(--up)] bg-[var(--flash-up)] text-[var(--up)] cursor-pointer inline-flex items-center gap-1"
                              >
                                <Trash2 className="w-3 h-3" strokeWidth={1.5} />
                                删除
                              </button>
                            </div>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </section>

            {/* Panel 5: Global Strategy Thresholds & Stopwords Hot-Sync */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-strategy"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  5. 全局策略阈值与停用词同步
                </span>
                <button
                  type="button"
                  disabled={adminBusy || !strategyDraft}
                  onClick={() => {
                    if (strategyDraft) {
                      void runAdminCommand({ UpdateStrategyConfig: strategyDraft });
                    }
                  }}
                  data-testid="save-strategy-btn"
                  className="piranha-btn piranha-btn-primary h-[22px] text-[length:var(--fs-xs)]"
                >
                  <Save className="w-3 h-3" strokeWidth={1.5} />
                  <span>保存并全端热更新</span>
                </button>
              </div>

              {strategyDraft && (
                <div className="p-3 space-y-3 text-[length:var(--fs-xs)]">
                  <div className="grid grid-cols-3 gap-2">
                    <label className="space-y-1">
                      <span className="text-[var(--text-2)] block">3秒撤单预警阈值 (%)</span>
                      <input
                        type="number"
                        step="1"
                        min="5"
                        max="95"
                        value={Math.round(strategyDraft.seal_drop_ratio_threshold * 100)}
                        onChange={(e) =>
                          setStrategyDraft({
                            ...strategyDraft,
                            seal_drop_ratio_threshold: Number(e.target.value) / 100,
                          })
                        }
                        className="piranha-input mono-num w-full"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[var(--text-2)] block">最小安全封单 (万元)</span>
                      <input
                        type="number"
                        step="100"
                        min="100"
                        value={Math.round(strategyDraft.seal_min_safe_yuan / 10000)}
                        onChange={(e) =>
                          setStrategyDraft({
                            ...strategyDraft,
                            seal_min_safe_yuan: Number(e.target.value) * 10000,
                          })
                        }
                        className="piranha-input mono-num w-full"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[var(--text-2)] block">录像保留天数</span>
                      <input
                        type="number"
                        step="1"
                        min="1"
                        max="365"
                        value={strategyDraft.replay_retention_days}
                        onChange={(e) =>
                          setStrategyDraft({
                            ...strategyDraft,
                            replay_retention_days: Number(e.target.value),
                          })
                        }
                        className="piranha-input mono-num w-full"
                      />
                    </label>
                  </div>

                  {/* Inline Stopwords tag editor */}
                  <div className="space-y-1.5">
                    <div className="text-[var(--text-2)]">噪音停用词字典（热更新至全端）</div>
                    <div className="flex flex-wrap gap-1.5">
                      {strategyDraft.stopwords.map((word) => (
                        <span
                          key={word}
                          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[3px] bg-[var(--bg-canvas)] border border-[var(--line-strong)] text-[var(--text-1)]"
                        >
                          <span>{word}</span>
                          <button
                            type="button"
                            onClick={() => removeStopword(word)}
                            aria-label={`移除停用词 ${word}`}
                            className="text-[var(--text-2)] hover:text-[var(--up)] cursor-pointer bg-transparent border-0 p-0"
                          >
                            <X className="w-2.5 h-2.5" strokeWidth={1.5} />
                          </button>
                        </span>
                      ))}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <input
                        type="text"
                        value={newStopword}
                        onChange={(e) => setNewStopword(e.target.value)}
                        placeholder="新增停用词，如 科技"
                        className="piranha-input flex-1"
                      />
                      <button
                        type="button"
                        onClick={addStopword}
                        className="piranha-btn"
                      >
                        <Plus className="w-3 h-3" strokeWidth={1.5} />
                        添加
                      </button>
                    </div>
                  </div>

                  {/* Holiday calendar dates */}
                  <div className="space-y-1.5">
                    <div className="text-[var(--text-2)]">法定休市日历</div>
                    <div className="flex flex-wrap gap-1.5">
                      {strategyDraft.holiday_dates.map((d) => (
                        <span
                          key={d}
                          className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[3px] bg-[var(--bg-canvas)] border border-[var(--line)] mono-num text-[var(--text-2)]"
                        >
                          <span>{d}</span>
                          <button
                            type="button"
                            onClick={() => removeHoliday(d)}
                            aria-label={`移除休市日 ${d}`}
                            className="hover:text-[var(--up)] cursor-pointer bg-transparent border-0 p-0"
                          >
                            <X className="w-2.5 h-2.5" strokeWidth={1.5} />
                          </button>
                        </span>
                      ))}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <input
                        type="text"
                        value={newHoliday}
                        onChange={(e) => setNewHoliday(e.target.value)}
                        placeholder="YYYY-MM-DD"
                        className="piranha-input mono-num flex-1"
                      />
                      <button type="button" onClick={addHoliday} className="piranha-btn">
                        <Plus className="w-3 h-3" strokeWidth={1.5} />
                        添加休市日
                      </button>
                    </div>
                  </div>
                </div>
              )}
            </section>

            {/* Panel 6: Security Audit Logs, Password Change & Engine Control */}
            <section
              className="border border-[var(--line)] bg-[var(--bg-pane)] flex flex-col"
              data-testid="admin-panel-security"
            >
              <div className="h-[30px] px-3 bg-[var(--bg-header)] hairline-b flex items-center justify-between">
                <span className="font-semibold text-[var(--text-1)]">
                  6. 安全审计日志、改密与引擎控制
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() => void runAdminCommand('ClearBannedIps')}
                    data-testid="clear-banned-ips-btn"
                    className="piranha-btn h-[22px] text-[length:var(--fs-xs)]"
                  >
                    清空封禁IP
                  </button>
                  <button
                    type="button"
                    disabled={adminBusy}
                    onClick={() => void runAdminCommand('SoftRestartEngine')}
                    data-testid="soft-restart-engine-btn"
                    className="piranha-btn piranha-btn-danger h-[22px] text-[length:var(--fs-xs)]"
                  >
                    <RotateCcw className="w-3 h-3" strokeWidth={1.5} />
                    软重启云端采集引擎
                  </button>
                </div>
              </div>

              <div className="p-3 space-y-3">
                {/* Inline Change Credentials Form */}
                <div className="grid grid-cols-1 md:grid-cols-4 gap-1.5">
                  <input
                    type="text"
                    value={newUsername}
                    onChange={(e) => setNewUsername(e.target.value)}
                    placeholder="新账号(可选)"
                    className="piranha-input"
                  />
                  <input
                    type="password"
                    value={oldPassword}
                    onChange={(e) => setOldPassword(e.target.value)}
                    placeholder="原密码"
                    className="piranha-input"
                  />
                  <input
                    type="password"
                    value={newPassword}
                    onChange={(e) => setNewPassword(e.target.value)}
                    placeholder="新密码"
                    className="piranha-input"
                  />
                  <button
                    type="button"
                    disabled={adminBusy || !oldPassword || !newPassword}
                    onClick={() => {
                      void runAdminCommand({
                        ChangePassword: {
                          new_username: newUsername.trim() ? newUsername.trim() : null,
                          old_password: oldPassword,
                          new_password: newPassword,
                        },
                      });
                      setOldPassword('');
                      setNewPassword('');
                    }}
                    data-testid="change-password-btn"
                    className="piranha-btn piranha-btn-warn"
                  >
                    <KeyRound className="w-3.5 h-3.5" strokeWidth={1.5} />
                    修改账号/密码
                  </button>
                </div>

                {/* Live Redacted Audit Logs */}
                <div className="border border-[var(--line)] bg-[var(--bg-canvas)] max-h-[152px] piranha-scroll divide-y divide-[var(--line)] text-[length:var(--fs-xs)]">
                  {adminOverview.recent_logs.map((log, idx) => (
                    <div
                      key={`${log.ts_ms}-${idx}`}
                      className="px-2 py-1 flex items-start gap-2"
                    >
                      <span className="mono-num text-[var(--text-3)] shrink-0">
                        {log.time_str}
                      </span>
                      <span
                        className={`mono-num font-semibold shrink-0 w-[38px] ${
                          log.level === 'WARN' || log.level === 'ERROR'
                            ? 'text-[var(--warn)]'
                            : 'text-[var(--focus)]'
                        }`}
                      >
                        {log.level}
                      </span>
                      <span className="text-[var(--text-1)] break-all">{log.message}</span>
                    </div>
                  ))}
                </div>
              </div>
            </section>
          </div>
        )}
      </div>
    </div>
  );
}
