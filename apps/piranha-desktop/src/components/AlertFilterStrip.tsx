import { X } from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import { formatYuan, type VelocityWindowSecs } from '../types/piranha';

const VELOCITY_WINDOWS: { value: VelocityWindowSecs; label: string }[] = [
  { value: 10, label: '10s' },
  { value: 30, label: '30s' },
  { value: 60, label: '1m' },
  { value: 180, label: '3m' },
];

export function AlertFilterStrip() {
  const frame = useWorkstationStore((s) => s.frame);
  const filterNoise = useWorkstationStore((s) => s.filterNoise);
  const toggleFilterNoise = useWorkstationStore((s) => s.toggleFilterNoise);
  const filterSt = useWorkstationStore((s) => s.filterSt);
  const toggleFilterSt = useWorkstationStore((s) => s.toggleFilterSt);
  const velocityWindow = useWorkstationStore((s) => s.velocityWindow);
  const setVelocityWindow = useWorkstationStore((s) => s.setVelocityWindow);
  const activeTagFilter = useWorkstationStore((s) => s.activeTagFilter);
  const setActiveTagFilter = useWorkstationStore((s) => s.setActiveTagFilter);
  const selectStock = useWorkstationStore((s) => s.selectStock);
  const openMiniHudWindow = useWorkstationStore((s) => s.openMiniHudWindow);

  const alerts = frame?.alerts ?? [];

  return (
    <div
      className="h-[28px] shrink-0 bg-[var(--bg-pane)] hairline-b px-2.5 flex items-center justify-between gap-2 text-[length:var(--fs-xs)]"
      data-testid="alert-filter-strip"
    >
      {/* Left: Active tag filter token + single-line seal-withdraw alert ticker */}
      <div className="flex items-center gap-2.5 min-w-0 flex-1 overflow-hidden">
        {activeTagFilter && (
          <div
            className="flex items-center gap-1 px-1.5 h-[20px] rounded-[3px] bg-[var(--focus-soft)] border border-[var(--focus)] text-[var(--text-1)] shrink-0"
            data-testid="active-tag-filter-chip"
          >
            <span>共振聚焦: {activeTagFilter}</span>
            <button
              type="button"
              onClick={() => setActiveTagFilter(null)}
              title="按 Esc 清空筛选"
              aria-label="清空标签筛选"
              className="text-[var(--text-2)] hover:text-[var(--text-1)] cursor-pointer flex items-center gap-1"
            >
              <X className="w-3 h-3" strokeWidth={1.5} />
              <span className="mono-num text-[10px] px-1 leading-[13px] rounded-[2px] border border-[var(--line-strong)] text-[var(--text-3)]">
                Esc
              </span>
            </button>
          </div>
        )}

        {alerts.length > 0 ? (
          <div
            className="flex items-center gap-3 min-w-0 flex-1 overflow-hidden whitespace-nowrap"
            data-testid="seal-withdraw-alert-ticker"
          >
            {alerts.map((alert) => (
              <button
                key={alert.id}
                type="button"
                onClick={() => void selectStock(alert.code)}
                data-testid={`seal-withdraw-alert-${alert.id}`}
                title={alert.message}
                className="inline-flex items-center gap-1.5 text-left shrink-0 bg-transparent border-0 p-0 cursor-pointer hover:underline"
              >
                <span className="mono-num text-[var(--text-3)]">{alert.time_str}</span>
                <span className="text-[var(--text-1)] font-medium">{alert.name}</span>
                <span className="text-[var(--text-2)]">封单</span>
                <span className="mono-num text-[var(--down)]">
                  -{Math.round(alert.drop_pct)}%
                </span>
                <span className="mono-num text-[var(--text-2)]">
                  {formatYuan(alert.prev_seal_yuan)}→{formatYuan(alert.curr_seal_yuan)}
                </span>
              </button>
            ))}
          </div>
        ) : (
          <span className="text-[var(--text-3)] truncate">
            盘中封单撤单监控就绪
          </span>
        )}
      </div>

      {/* Right: Velocity window segmented control + Noise/ST checkboxes + MiniHUD */}
      <div className="flex items-center gap-2.5 shrink-0">
        <div
          className="flex items-center rounded-[3px] border border-[var(--line-strong)] bg-[var(--bg-canvas)] p-0.5"
          role="group"
          aria-label="涨速窗口切换"
        >
          {VELOCITY_WINDOWS.map((item) => {
            const active = velocityWindow === item.value;
            return (
              <button
                key={item.value}
                type="button"
                onClick={() => setVelocityWindow(item.value)}
                data-testid={`velocity-win-${item.value}`}
                aria-pressed={active}
                className={`px-1.5 h-[18px] rounded-[2px] mono-num text-[length:var(--fs-xs)] cursor-pointer transition-colors ${
                  active
                    ? 'bg-[var(--bg-selected)] text-[var(--focus)] font-semibold'
                    : 'text-[var(--text-2)] hover:text-[var(--text-1)]'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </div>

        <label className="flex items-center gap-1 text-[var(--text-2)] hover:text-[var(--text-1)] cursor-pointer select-none">
          <input
            type="checkbox"
            checked={filterNoise}
            onChange={toggleFilterNoise}
            data-testid="toggle-filter-noise"
            className="accent-[var(--focus)] w-3 h-3 rounded-[2px] cursor-pointer"
          />
          <span>滤除噪音词</span>
        </label>

        <label className="flex items-center gap-1 text-[var(--text-2)] hover:text-[var(--text-1)] cursor-pointer select-none">
          <input
            type="checkbox"
            checked={filterSt}
            onChange={toggleFilterSt}
            data-testid="toggle-filter-st"
            className="accent-[var(--focus)] w-3 h-3 rounded-[2px] cursor-pointer"
          />
          <span>过滤ST</span>
        </label>

        <button
          type="button"
          onClick={() => void openMiniHudWindow()}
          data-testid="open-mini-hud-btn"
          className="h-[20px] px-2 rounded-[3px] border border-[var(--line-strong)] bg-[var(--bg-header)] hover:bg-[var(--bg-hover)] text-[var(--text-1)] text-[length:var(--fs-xs)] cursor-pointer whitespace-nowrap"
        >
          独立 MiniHUD
        </button>
      </div>
    </div>
  );
}
