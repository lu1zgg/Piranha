import {
  AlertTriangle,
  Filter,
  PictureInPicture2,
  X,
} from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import type { VelocityWindowSecs } from '../types/piranha';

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
  const statusBanner = useWorkstationStore((s) => s.statusBanner);
  const clearBanner = useWorkstationStore((s) => s.clearBanner);

  const latestAlert = frame?.alerts[0] ?? null;

  return (
    <div
      className="h-[30px] shrink-0 bg-[#101318] hairline-b px-2.5 flex items-center justify-between gap-2 text-[11px]"
      data-testid="alert-filter-strip"
    >
      {/* Left: Real-time SealWithdrawAlert ticker or status notification */}
      <div className="flex items-center gap-2 min-w-0 flex-1 overflow-hidden">
        {statusBanner ? (
          <div
            className={`flex items-center gap-1.5 px-2 py-0.5 rounded-[4px] border text-[11px] truncate ${
              statusBanner.tone === 'error'
                ? 'bg-[#EE3F4D]/12 border-[#EE3F4D]/40 text-[#EE3F4D]'
                : statusBanner.tone === 'warn'
                  ? 'bg-[#F59E0B]/12 border-[#F59E0B]/40 text-[#F59E0B]'
                  : 'bg-[#38BDF8]/12 border-[#38BDF8]/40 text-[#38BDF8]'
            }`}
            data-testid="status-banner"
          >
            <span className="truncate">{statusBanner.text}</span>
            <button
              type="button"
              onClick={clearBanner}
              aria-label="关闭提示"
              className="hover:text-[#E6EBF2] cursor-pointer shrink-0"
            >
              <X className="w-3 h-3" strokeWidth={1.5} />
            </button>
          </div>
        ) : latestAlert ? (
          <button
            type="button"
            onClick={() => void selectStock(latestAlert.code)}
            className="flex items-center gap-1.5 text-left min-w-0 truncate hover:bg-[#1B212B] px-1.5 py-0.5 rounded-[4px] cursor-pointer"
            data-testid="seal-withdraw-alert-ticker"
          >
            <AlertTriangle className="w-3.5 h-3.5 text-[#F59E0B] shrink-0" strokeWidth={1.5} />
            <span className="mono-num text-[#8C97A8] shrink-0">{latestAlert.time_str}</span>
            <span className="text-[#EE3F4D] font-semibold shrink-0">{latestAlert.name}</span>
            <span className="mono-num text-[#8C97A8] shrink-0">{latestAlert.code}</span>
            <span className="text-[#F59E0B] truncate">{latestAlert.message}</span>
          </button>
        ) : (
          <span className="text-[#5C6677]">盘中封单撤单监控就绪（3秒衰减预警开启）</span>
        )}

        {activeTagFilter && (
          <div
            className="flex items-center gap-1 px-2 py-0.5 rounded-[4px] bg-[#38BDF8]/15 border border-[#38BDF8]/45 text-[#38BDF8] shrink-0"
            data-testid="active-tag-filter-chip"
          >
            <Filter className="w-3 h-3" strokeWidth={1.5} />
            <span>共振聚焦: {activeTagFilter}</span>
            <button
              type="button"
              onClick={() => setActiveTagFilter(null)}
              title="按 Esc 清空筛选"
              aria-label="清空标签筛选"
              className="ml-0.5 hover:text-[#E6EBF2] cursor-pointer flex items-center gap-0.5"
            >
              <span className="mono-num text-[10px] text-[#8C97A8]">Esc</span>
              <X className="w-3 h-3" strokeWidth={1.5} />
            </button>
          </div>
        )}
      </div>

      {/* Right: Velocity window switcher + Noise/ST checkboxes + MiniHUD */}
      <div className="flex items-center gap-2.5 shrink-0">
        <div
          className="flex items-center rounded-[4px] border border-[#212731] bg-[#0B0D10] p-0.5"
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
                className={`px-1.5 py-0.5 rounded-[3px] mono-num text-[11px] cursor-pointer transition-colors ${
                  active
                    ? 'bg-[#1F2735] text-[#38BDF8] font-semibold'
                    : 'text-[#8C97A8] hover:text-[#E6EBF2]'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </div>

        <label className="flex items-center gap-1.5 text-[#E6EBF2] cursor-pointer select-none">
          <input
            type="checkbox"
            checked={filterNoise}
            onChange={toggleFilterNoise}
            data-testid="toggle-filter-noise"
            className="accent-[#38BDF8] w-3 h-3 rounded-[2px] cursor-pointer"
          />
          <span>滤除噪音词</span>
        </label>

        <label className="flex items-center gap-1.5 text-[#E6EBF2] cursor-pointer select-none">
          <input
            type="checkbox"
            checked={filterSt}
            onChange={toggleFilterSt}
            data-testid="toggle-filter-st"
            className="accent-[#38BDF8] w-3 h-3 rounded-[2px] cursor-pointer"
          />
          <span>过滤ST</span>
        </label>

        <button
          type="button"
          onClick={() => void openMiniHudWindow()}
          data-testid="open-mini-hud-btn"
          className="h-[22px] px-2 rounded-[4px] border border-[#2D3644] bg-[#151920] hover:bg-[#1B212B] text-[#E6EBF2] flex items-center gap-1 cursor-pointer"
        >
          <PictureInPicture2 className="w-3 h-3 text-[#38BDF8]" strokeWidth={1.5} />
          <span>独立 MiniHud</span>
        </button>
      </div>
    </div>
  );
}
