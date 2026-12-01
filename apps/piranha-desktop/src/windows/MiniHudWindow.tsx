import { useEffect, useState } from 'react';
import {
  Activity,
  Lock,
  Pin,
  PinOff,
  TrendingDown,
  X,
  ZapOff,
} from 'lucide-react';
import {
  closeMiniHud,
  getLatestFrame,
  linkExternalStock,
  setMiniHudAlwaysOnTop,
  subscribeWorkstationEvents,
} from '../api/tauriBridge';
import {
  formatSignedPct,
  type MiniHudEntry,
  type RadarFrame,
} from '../types/piranha';

interface MiniPoolColumnProps {
  title: string;
  entries: MiniHudEntry[];
  tone: 'up' | 'warn' | 'down';
  testId: string;
  icon: typeof Lock;
  onSelect: (code: string) => void;
}

function MiniPoolColumn({
  title,
  entries,
  tone,
  testId,
  icon: Icon,
  onSelect,
}: MiniPoolColumnProps) {
  const headerAccent =
    tone === 'up'
      ? 'text-[#EE3F4D]'
      : tone === 'warn'
        ? 'text-[#F59E0B]'
        : 'text-[#18A058]';

  return (
    <section
      className="flex flex-col min-h-0 min-w-0 hairline-r last:border-r-0"
      data-testid={testId}
    >
      <div className="h-[24px] shrink-0 px-1.5 bg-[#151920] hairline-b flex items-center justify-between text-[11px]">
        <div className="flex items-center gap-1 font-semibold text-[#E6EBF2] truncate">
          <Icon className={`w-3 h-3 shrink-0 ${headerAccent}`} strokeWidth={1.5} />
          <span className="truncate">{title}</span>
        </div>
        <span className="mono-num text-[10px] text-[#8C97A8]">{entries.length}</span>
      </div>

      <div className="flex-1 min-h-0 piranha-scroll divide-y divide-[#212731]">
        {entries.length === 0 ? (
          <div className="py-4 text-center text-[10px] text-[#5C6677]">暂无标的</div>
        ) : (
          entries.map((item) => (
            <button
              key={item.code}
              type="button"
              onClick={() => onSelect(item.code)}
              className="w-full text-left px-1.5 py-1 hover:bg-[#1B212B] cursor-pointer block transition-colors"
            >
              <div className="flex items-center justify-between gap-1">
                <span className="text-[11px] font-semibold text-[#E6EBF2] truncate">
                  {item.name}
                </span>
                <span
                  className={`mono-num text-[10px] font-semibold shrink-0 ${
                    item.change_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
                  }`}
                >
                  {formatSignedPct(item.change_pct, 1)}
                </span>
              </div>
              <div className="flex items-center justify-between gap-1 text-[9px] text-[#8C97A8] mt-0.5">
                <span className="truncate">{item.industry_short}</span>
                <span className="mono-num text-[#5C6677] shrink-0">{item.tag}</span>
              </div>
            </button>
          ))
        )}
      </div>
    </section>
  );
}

export function MiniHudWindow() {
  const [frame, setFrame] = useState<RadarFrame | null>(null);
  const [pinned, setPinned] = useState(true);
  const [opacity, setOpacity] = useState(96);

  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let active = true;

    void getLatestFrame().then((initial) => {
      if (active && initial) {
        setFrame(initial);
      }
    });

    void subscribeWorkstationEvents({
      onFrame: (nextFrame) => {
        if (active) setFrame(nextFrame);
      },
      onStatus: () => {},
    }).then((unlisten) => {
      if (active) {
        cleanup = unlisten;
      } else {
        unlisten();
      }
    });

    return () => {
      active = false;
      cleanup?.();
    };
  }, []);

  const togglePin = async () => {
    const next = !pinned;
    setPinned(next);
    try {
      await setMiniHudAlwaysOnTop(next);
    } catch {
      // ignore outside Tauri
    }
  };

  const handleSelectStock = (code: string) => {
    void linkExternalStock(code, 'Tdx').catch(() => {});
  };

  const hud = frame?.mini_hud;

  return (
    <div
      className="h-screen w-screen flex flex-col bg-[#0B0D10] text-[#E6EBF2] border border-[#2D3644] overflow-hidden"
      style={{ opacity: opacity / 100 }}
      data-testid="mini-hud-window"
    >
      {/* Frameless Draggable Header */}
      <header
        data-tauri-drag-region
        className="h-[28px] shrink-0 bg-[#151920] hairline-b px-2 flex items-center justify-between gap-2 cursor-move select-none"
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wider text-[#E6EBF2]"
        >
          <Activity className="w-3.5 h-3.5 text-[#EE3F4D]" strokeWidth={1.75} />
          <span>MINI HUD</span>
          {frame && (
            <span className="mono-num text-[10px] text-[#8C97A8] font-normal">
              {frame.time_str}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          <input
            type="range"
            min={55}
            max={100}
            value={opacity}
            onChange={(e) => setOpacity(Number(e.target.value))}
            aria-label="悬浮窗不透明度"
            data-testid="mini-hud-opacity"
            className="piranha-range w-[44px]"
          />

          <button
            type="button"
            onClick={() => void togglePin()}
            aria-label={pinned ? '取消置顶' : '窗口置顶'}
            aria-pressed={pinned}
            data-testid="mini-hud-pin-btn"
            className={`w-[20px] h-[20px] rounded-[3px] border flex items-center justify-center cursor-pointer ${
              pinned
                ? 'bg-[#1F2735] border-[#38BDF8]/55 text-[#38BDF8]'
                : 'bg-[#0B0D10] border-[#212731] text-[#8C97A8] hover:text-[#E6EBF2]'
            }`}
          >
            {pinned ? (
              <Pin className="w-3 h-3" strokeWidth={1.5} />
            ) : (
              <PinOff className="w-3 h-3" strokeWidth={1.5} />
            )}
          </button>

          <button
            type="button"
            onClick={() => void closeMiniHud()}
            aria-label="关闭 MiniHUD"
            data-testid="mini-hud-close-btn"
            className="w-[20px] h-[20px] rounded-[3px] border border-[#212731] bg-[#0B0D10] hover:border-[#EE3F4D]/50 hover:text-[#EE3F4D] text-[#8C97A8] flex items-center justify-center cursor-pointer"
          >
            <X className="w-3 h-3" strokeWidth={1.5} />
          </button>
        </div>
      </header>

      {/* Ultra-compact 3-Pool Matrix */}
      <main className="flex-1 min-h-0 grid grid-cols-3 bg-[#101318] overflow-hidden">
        <MiniPoolColumn
          title="实时封板池"
          entries={hud?.sealed_pool ?? []}
          tone="up"
          testId="mini-pool-sealed"
          icon={Lock}
          onSelect={handleSelectStock}
        />
        <MiniPoolColumn
          title="今日炸板池"
          entries={hud?.broken_pool ?? []}
          tone="warn"
          testId="mini-pool-broken"
          icon={ZapOff}
          onSelect={handleSelectStock}
        />
        <MiniPoolColumn
          title="断板退潮池"
          entries={hud?.retreat_pool ?? []}
          tone="down"
          testId="mini-pool-retreat"
          icon={TrendingDown}
          onSelect={handleSelectStock}
        />
      </main>
    </div>
  );
}
