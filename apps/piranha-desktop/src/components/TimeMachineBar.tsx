import { useEffect } from 'react';
import { History, Pause, Play, Radio } from 'lucide-react';
import {
  offsetToTradingTime,
  useWorkstationStore,
} from '../stores/useWorkstationStore';

export function TimeMachineBar() {
  const frame = useWorkstationStore((s) => s.frame);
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

  return (
    <footer
      className="h-[28px] shrink-0 bg-[#151920] hairline-t px-2.5 flex items-center justify-between gap-3 text-[11px] select-none"
      data-testid="time-machine-bar"
    >
      <div className="flex items-center gap-2 shrink-0">
        <div className="flex items-center gap-1 text-[#8C97A8]">
          <History className="w-3.5 h-3.5 text-[#38BDF8]" strokeWidth={1.5} />
          <span className="font-medium text-[#E6EBF2]">时间机器</span>
        </div>

        <select
          value={replayDate}
          onChange={(e) => {
            setReplayDate(e.target.value);
            void scrubReplayToOffset(replayMinutesOffset);
          }}
          aria-label="复盘交易日期"
          data-testid="time-machine-date-select"
          className="h-[20px] px-1.5 rounded-[3px] bg-[#0B0D10] border border-[#2D3644] text-[#E6EBF2] mono-num text-[11px]"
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
          className="h-[20px] px-1.5 rounded-[3px] border border-[#2D3644] bg-[#0B0D10] hover:bg-[#1B212B] text-[#E6EBF2] flex items-center gap-1 cursor-pointer"
        >
          {replayPlaying ? (
            <Pause className="w-3 h-3 text-[#F59E0B]" strokeWidth={1.5} />
          ) : (
            <Play className="w-3 h-3 text-[#38BDF8]" strokeWidth={1.5} />
          )}
          <span>{replayPlaying ? '暂停' : '回放'}</span>
        </button>
      </div>

      {/* Range Scrubber 09:15:00 -> 15:00:00 */}
      <div className="flex-1 flex items-center gap-2 min-w-0">
        <span className="mono-num text-[10px] text-[#5C6677] shrink-0">09:15:00</span>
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
        <span className="mono-num text-[10px] text-[#5C6677] shrink-0">15:00:00</span>
        <span
          className={`mono-num font-semibold w-[62px] text-right shrink-0 ${
            replayActive ? 'text-[#F59E0B]' : 'text-[#E6EBF2]'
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
            className="h-[20px] px-2 rounded-[3px] border border-[#EE3F4D]/50 bg-[#EE3F4D]/15 text-[#EE3F4D] font-medium flex items-center gap-1 cursor-pointer"
          >
            <Radio className="w-3 h-3" strokeWidth={1.5} />
            <span>返回实时 LIVE</span>
          </button>
        ) : (
          <span
            className="h-[20px] px-2 rounded-[3px] border border-[#18A058]/40 bg-[#18A058]/10 text-[#18A058] mono-num font-medium flex items-center gap-1"
            data-testid="time-machine-live-indicator"
          >
            <Radio className="w-3 h-3" strokeWidth={1.5} />
            <span>LIVE</span>
          </span>
        )}
      </div>
    </footer>
  );
}
