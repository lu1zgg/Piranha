import { useEffect } from 'react';
import { Pause, Play, X } from 'lucide-react';
import {
  offsetToTradingTime,
  useWorkstationStore,
} from '../stores/useWorkstationStore';
import type { ConnectionStatusSnapshot } from '../types/piranha';

function formatBottomConnectionLine(
  conn: ConnectionStatusSnapshot | null,
): string {
  if (!conn) return 'PRNH 通道就绪';
  const badge = conn.source_badge;
  if (typeof badge === 'object' && 'CloudConnected' in badge) {
    const endpoint = conn.cloud_addr || badge.CloudConnected.node_name;
    return `PRNH 已加密 · ${endpoint}`;
  }
  if (typeof badge === 'object' && 'LocalFailoverActive' in badge) {
    return conn.cloud_addr
      ? `本机容灾 · ${conn.cloud_addr}`
      : '本机容灾运行中';
  }
  return '本机独立引擎';
}

export function TimeMachineBar() {
  const frame = useWorkstationStore((s) => s.frame);
  const connectionState = useWorkstationStore((s) => s.connectionState);
  const statusBanner = useWorkstationStore((s) => s.statusBanner);
  const clearBanner = useWorkstationStore((s) => s.clearBanner);
  const replayDays = useWorkstationStore((s) => s.replayDays);
  const replayDate = useWorkstationStore((s) => s.replayDate);
  const replayActive = useWorkstationStore((s) => s.replayActive);
  const replayMinutesOffset = useWorkstationStore((s) => s.replayMinutesOffset);
  const replayPlaying = useWorkstationStore((s) => s.replayPlaying);
  const setReplayDate = useWorkstationStore((s) => s.setReplayDate);
  const scrubReplayToOffset = useWorkstationStore((s) => s.scrubReplayToOffset);
  const toggleReplayPlaying = useWorkstationStore((s) => s.toggleReplayPlaying);
  const exitReplayToLive = useWorkstationStore((s) => s.exitReplayToLive);

  useEffect(() => {
    if (!replayPlaying) return;
    const timer = window.setInterval(() => {
      const current = useWorkstationStore.getState().replayMinutesOffset;
      const next = current >= 255 ? 0 : current + 1;
      void useWorkstationStore.getState().scrubReplayToOffset(next);
    }, 800);
    return () => window.clearInterval(timer);
  }, [replayPlaying]);

  const displayTime = replayActive
    ? offsetToTradingTime(replayMinutesOffset)
    : frame?.time_str ?? '09:30:00';

  const connectionLine = formatBottomConnectionLine(connectionState);

  return (
    <footer
      className="h-[28px] shrink-0 bg-[var(--bg-header)] hairline-t px-2.5 flex items-center justify-between gap-2.5 text-[length:var(--fs-xs)] select-none"
      data-testid="time-machine-bar"
    >
      {/* Far left: PRNH encrypted connection line moved from filter bar + optional status banner */}
      <div className="flex items-center gap-2 min-w-0 shrink-0">
        <span
          className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)] truncate max-w-[220px]"
          data-testid="bottom-connection-status"
          title={connectionLine}
        >
          {connectionLine}
        </span>

        {statusBanner && (
          <div
            className={`flex items-center gap-1 pl-2 hairline-l max-w-[280px] text-[length:var(--fs-xs)] truncate ${
              statusBanner.tone === 'error'
                ? 'text-[var(--up)]'
                : statusBanner.tone === 'warn'
                  ? 'text-[var(--warn)]'
                  : 'text-[var(--focus)]'
            }`}
            data-testid="status-banner"
            title={statusBanner.text}
          >
            <span className="truncate">{statusBanner.text}</span>
            <button
              type="button"
              onClick={clearBanner}
              aria-label="关闭提示"
              className="text-[var(--text-3)] hover:text-[var(--text-1)] cursor-pointer shrink-0 bg-transparent border-0 p-0"
            >
              <X className="w-3 h-3" strokeWidth={1.5} />
            </button>
          </div>
        )}
      </div>

      {/* Time machine controls */}
      <div className="flex items-center gap-2 shrink-0 pl-2 hairline-l">
        <span className="font-medium text-[var(--text-2)]">时间机器</span>

        <select
          value={replayDate}
          onChange={(e) => {
            setReplayDate(e.target.value);
            void scrubReplayToOffset(replayMinutesOffset);
          }}
          aria-label="复盘交易日期"
          data-testid="time-machine-date-select"
          className="h-[20px] px-1.5 rounded-[3px] bg-[var(--bg-canvas)] border border-[var(--line-strong)] text-[var(--text-1)] mono-num text-[length:var(--fs-xs)]"
        >
          {replayDays.length > 0 ? (
            replayDays.map((d) => (
              <option key={d.trading_date} value={d.trading_date}>
                {d.trading_date}
              </option>
            ))
          ) : (
            <option value={frame?.trading_date ?? '2026-12-01'}>
              {frame?.trading_date ?? '2026-12-01'}
            </option>
          )}
        </select>

        <button
          type="button"
          onClick={toggleReplayPlaying}
          aria-label={replayPlaying ? '暂停回放' : '开始回放'}
          data-testid="time-machine-play-btn"
          className="h-[20px] px-1.5 rounded-[3px] border border-[var(--line-strong)] bg-[var(--bg-canvas)] hover:bg-[var(--bg-hover)] text-[var(--text-1)] flex items-center gap-1 cursor-pointer"
        >
          {replayPlaying ? (
            <Pause className="w-3 h-3 text-[var(--warn)]" strokeWidth={1.5} />
          ) : (
            <Play className="w-3 h-3 text-[var(--focus)]" strokeWidth={1.5} />
          )}
          <span>{replayPlaying ? '暂停' : '回放'}</span>
        </button>
      </div>

      {/* Range Scrubber 09:15:00 -> 15:00:00 */}
      <div className="flex-1 flex items-center gap-2 min-w-[120px]">
        <span className="mono-num text-[10px] text-[var(--text-3)] shrink-0">09:15:00</span>
        <input
          type="range"
          min={0}
          max={255}
          value={replayMinutesOffset}
          onChange={(e) => void scrubReplayToOffset(Number(e.target.value))}
          aria-label="盘中时间轴滑块"
          data-testid="time-machine-scrubber"
          className="piranha-range flex-1"
        />
        <span className="mono-num text-[10px] text-[var(--text-3)] shrink-0">15:00:00</span>
        <span
          className={`mono-num font-semibold w-[62px] text-right shrink-0 ${
            replayActive ? 'text-[var(--warn)]' : 'text-[var(--text-1)]'
          }`}
          data-testid="time-machine-clock"
        >
          {displayTime}
        </span>
      </div>

      {/* LIVE return control */}
      <div className="flex items-center gap-2 shrink-0">
        {replayActive ? (
          <button
            type="button"
            onClick={exitReplayToLive}
            data-testid="time-machine-live-btn"
            className="h-[20px] px-2 rounded-[3px] border border-[var(--up)] bg-[var(--flash-up)] text-[var(--up)] font-medium cursor-pointer"
          >
            返回实时 LIVE
          </button>
        ) : (
          <span
            className="mono-num font-semibold text-[var(--down)] flex items-center gap-1"
            data-testid="time-machine-live-indicator"
          >
            <span
              aria-hidden="true"
              className="w-[6px] h-[6px] rounded-full bg-[var(--down)]"
            />
            <span>LIVE</span>
          </span>
        )}
      </div>
    </footer>
  );
}
