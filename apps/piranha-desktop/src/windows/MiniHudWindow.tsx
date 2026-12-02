import { useEffect, useState } from 'react';
import { Pin, PinOff, X } from 'lucide-react';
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
  emptyLabel: string;
  tone: 'up' | 'warn' | 'down';
  testId: string;
  onSelect: (code: string) => void;
}

function MiniPoolColumn({
  title,
  entries,
  emptyLabel,
  tone,
  testId,
  onSelect,
}: MiniPoolColumnProps) {
  const titleColor =
    tone === 'up'
      ? 'text-[var(--up)]'
      : tone === 'warn'
        ? 'text-[var(--warn)]'
        : 'text-[var(--down)]';

  return (
    <section
      className="flex flex-col min-h-0 min-w-0 hairline-r last:border-r-0"
      data-testid={testId}
    >
      <div className="h-[24px] shrink-0 px-1.5 bg-[var(--bg-header)] hairline-b flex items-center justify-between text-[length:var(--fs-xs)]">
        <span className={`font-semibold truncate ${titleColor}`}>{title}</span>
        <span className="mono-num text-[10px] text-[var(--text-3)]">
          {entries.length}
        </span>
      </div>

      <div className="flex-1 min-h-0 piranha-scroll divide-y divide-[var(--line)]">
        {entries.length === 0 ? (
          <div className="py-4 text-center text-[10px] text-[var(--text-3)]">
            {emptyLabel}
          </div>
        ) : (
          entries.map((item) => (
            <button
              key={item.code}
              type="button"
              onClick={() => onSelect(item.code)}
              className="w-full text-left px-1.5 py-1 hover:bg-[var(--bg-hover)] cursor-pointer block transition-colors bg-transparent border-0"
            >
              <div className="flex items-center justify-between gap-1">
                <span className="text-[length:var(--fs-xs)] font-semibold text-[var(--text-1)] truncate">
                  {item.name}
                </span>
                <span
                  className={`mono-num text-[10px] font-semibold shrink-0 ${
                    item.change_pct >= 0
                      ? 'text-[var(--up)]'
                      : 'text-[var(--down)]'
                  }`}
                >
                  {formatSignedPct(item.change_pct, 1)}
                </span>
              </div>
              <div className="flex items-center justify-between gap-1 text-[10px] text-[var(--text-2)] mt-0.5">
                <span className="truncate">{item.industry_short}</span>
                <span className="mono-num text-[var(--text-3)] shrink-0">
                  {item.tag}
                </span>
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
  const [ipcError, setIpcError] = useState<string | null>(null);

  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let active = true;

    void getLatestFrame()
      .then((initial) => {
        if (active && initial) {
          setFrame(initial);
          setIpcError(null);
        }
      })
      .catch((err) => {
        if (active) {
          setIpcError(
            `行情拉取失败: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      });

    void subscribeWorkstationEvents({
      onFrame: (nextFrame) => {
        if (active) {
          setFrame(nextFrame);
          setIpcError(null);
        }
      },
      onStatus: () => {},
    })
      .then((unlisten) => {
        if (active) {
          cleanup = unlisten;
        } else {
          unlisten();
        }
      })
      .catch((err) => {
        if (active) {
          setIpcError(
            `事件订阅失败: ${err instanceof Error ? err.message : String(err)}`,
          );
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
    } catch (err) {
      setIpcError(
        `置顶切换失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  const handleClose = async () => {
    try {
      await closeMiniHud();
    } catch (err) {
      setIpcError(
        `关闭窗口失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  const handleSelectStock = (code: string) => {
    void linkExternalStock(code, 'Tdx').catch(() => {});
  };

  const hud = frame?.mini_hud;
  const emptyLabel = frame === null ? '等待行情数据…' : '暂无标的';

  return (
    <div
      className="h-screen w-screen flex flex-col bg-[var(--bg-canvas)] text-[var(--text-1)] border border-[var(--line-strong)] overflow-hidden"
      style={{ opacity: opacity / 100 }}
      data-testid="mini-hud-window"
    >
      {/* Frameless Draggable Header */}
      <header
        data-tauri-drag-region
        className="h-[28px] shrink-0 bg-[var(--bg-header)] hairline-b px-2 flex items-center justify-between gap-2 cursor-move select-none"
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-1.5 text-[length:var(--fs-xs)] font-semibold tracking-wider text-[var(--text-1)]"
        >
          <span>MINI HUD</span>
          {frame && (
            <span className="mono-num text-[10px] text-[var(--text-3)] font-normal">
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
                ? 'bg-[var(--bg-selected)] border-[var(--focus)] text-[var(--focus)]'
                : 'bg-[var(--bg-canvas)] border-[var(--line)] text-[var(--text-2)] hover:text-[var(--text-1)]'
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
            onClick={() => void handleClose()}
            aria-label="关闭 MiniHUD"
            data-testid="mini-hud-close-btn"
            className="w-[20px] h-[20px] rounded-[3px] border border-[var(--line)] bg-[var(--bg-canvas)] hover:border-[var(--up)] hover:text-[var(--up)] text-[var(--text-2)] flex items-center justify-center cursor-pointer"
          >
            <X className="w-3 h-3" strokeWidth={1.5} />
          </button>
        </div>
      </header>

      {ipcError && (
        <div
          role="alert"
          data-testid="mini-hud-ipc-error"
          className="shrink-0 px-2 py-1 bg-[var(--bg-header)] hairline-b text-[10px] text-[var(--warn)] truncate"
          title={ipcError}
        >
          {ipcError}
        </div>
      )}

      {/* Ultra-compact 3-Pool Matrix */}
      <main className="flex-1 min-h-0 grid grid-cols-3 bg-[var(--bg-pane)] overflow-hidden">
        <MiniPoolColumn
          title="实时封板池"
          entries={hud?.sealed_pool ?? []}
          emptyLabel={emptyLabel}
          tone="up"
          testId="mini-pool-sealed"
          onSelect={handleSelectStock}
        />
        <MiniPoolColumn
          title="今日炸板池"
          entries={hud?.broken_pool ?? []}
          emptyLabel={emptyLabel}
          tone="warn"
          testId="mini-pool-broken"
          onSelect={handleSelectStock}
        />
        <MiniPoolColumn
          title="断板退潮池"
          entries={hud?.retreat_pool ?? []}
          emptyLabel={emptyLabel}
          tone="down"
          testId="mini-pool-retreat"
          onSelect={handleSelectStock}
        />
      </main>
    </div>
  );
}
