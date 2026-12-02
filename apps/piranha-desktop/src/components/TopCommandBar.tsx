import { useWorkstationStore } from '../stores/useWorkstationStore';
import {
  cyclePhaseLabel,
  formatSignedPct,
  type EngineSourceBadge,
  type MarketCyclePhase,
  type WorkstationTab,
} from '../types/piranha';

function phaseTextClass(phase: MarketCyclePhase): string {
  switch (phase) {
    case 'Climax':
    case 'Fermentation':
      return 'text-[var(--up)]';
    case 'Trial':
      return 'text-[var(--warn)]';
    case 'IcePoint':
    case 'Retreat':
      return 'text-[var(--down)]';
  }
}

function renderSourceStatus(
  badge: EngineSourceBadge | undefined,
  lastError: string | null | undefined,
) {
  if (!badge) {
    return {
      label: '引擎初始化',
      dotClass: 'bg-[var(--text-3)]',
      textClass: 'text-[var(--text-3)]',
    };
  }
  if (badge === 'LocalStandalone') {
    if (lastError) {
      return {
        label: '连接断开',
        dotClass: 'bg-[var(--up)]',
        textClass: 'text-[var(--up)]',
      };
    }
    return {
      label: '本机独立',
      dotClass: 'bg-[var(--text-2)]',
      textClass: 'text-[var(--text-2)]',
    };
  }
  if ('CloudConnected' in badge) {
    const { latency_ms, node_name } = badge.CloudConnected;
    return {
      label: `云端·${node_name} ${latency_ms}ms`,
      dotClass: 'bg-[var(--down)]',
      textClass: 'text-[var(--text-2)]',
    };
  }
  return {
    label: '本机容灾',
    dotClass: 'bg-[var(--warn)]',
    textClass: 'text-[var(--warn)]',
  };
}

function PiranhaMark() {
  return (
    <svg
      viewBox="0 0 512 512"
      className="w-[16px] h-[16px] shrink-0"
      aria-hidden="true"
    >
      <path
        fill="#E5202E"
        fillRule="evenodd"
        d="M 104 256 L 40 160 L 144 220 L 176 184 L 208 88 L 252 148 L 332 144 L 446 204 L 424 242 L 400 212 L 374 248 L 352 222 L 296 266 L 248 242 L 230 216 L 144 252 Z M 304 186 L 356 174 L 340 194 L 310 198 Z"
      />
      <path
        fill="#8B0A14"
        d="M 104 256 L 144 252 L 230 216 L 248 242 L 296 266 L 374 286 L 400 250 L 424 280 L 464 234 L 444 312 L 364 364 L 256 370 L 196 426 L 188 352 L 144 286 L 40 352 Z"
      />
      <path
        fill="#FF4D5A"
        d="M 176 184 L 208 88 L 252 148 L 332 144 L 446 204 L 328 158 L 242 166 Z"
      />
    </svg>
  );
}

const TABS: { id: WorkstationTab; label: string; keyHint: string }[] = [
  { id: 'radar', label: '盘中雷达', keyHint: 'F1' },
  { id: 'ladder_reg', label: '天梯·竞价·监管', keyHint: 'F2' },
  { id: 'admin', label: '云端控台', keyHint: 'F4' },
];

export function TopCommandBar() {
  const frame = useWorkstationStore((s) => s.frame);
  const activeTab = useWorkstationStore((s) => s.activeTab);
  const setActiveTab = useWorkstationStore((s) => s.setActiveTab);
  const connectionState = useWorkstationStore((s) => s.connectionState);
  const replayActive = useWorkstationStore((s) => s.replayActive);

  const sentiment = frame?.sentiment;
  const sourceBadge = connectionState?.source_badge ?? frame?.source_badge;
  const statusInfo = renderSourceStatus(sourceBadge, connectionState?.last_error);

  return (
    <header
      className="h-[36px] shrink-0 bg-[var(--bg-header)] hairline-b px-2.5 flex items-center justify-between gap-3 select-none"
      data-testid="top-command-bar"
    >
      {/* Left: Brand mark & primary underline navigation */}
      <div className="flex items-center gap-3 min-w-0 h-full">
        <div className="flex items-center gap-1.5 shrink-0 pr-2.5 hairline-r h-[20px]">
          <PiranhaMark />
          <span className="text-[length:var(--fs-md)] font-semibold tracking-[0.08em] text-[var(--text-1)]">
            PIRANHA
          </span>
          {replayActive && (
            <span className="ml-1 text-[length:var(--fs-xs)] font-semibold text-[var(--warn)] mono-num">
              REPLAY
            </span>
          )}
        </div>

        <nav className="flex items-center gap-1 h-full" aria-label="主工作区导航">
          {TABS.map((tab) => {
            const active = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setActiveTab(tab.id)}
                data-testid={`nav-tab-${tab.id}`}
                aria-pressed={active}
                className={`h-full px-2 text-[length:var(--fs-sm)] font-medium flex items-center gap-1.5 cursor-pointer border-b-2 transition-colors whitespace-nowrap ${
                  active
                    ? 'border-[var(--focus)] text-[var(--text-1)]'
                    : 'border-transparent text-[var(--text-2)] hover:text-[var(--text-1)]'
                }`}
              >
                <span>{tab.label}</span>
                <span className="mono-num text-[10px] px-1 leading-[14px] rounded-[2px] border border-[var(--line-strong)] text-[var(--text-3)]">
                  {tab.keyHint}
                </span>
              </button>
            );
          })}
        </nav>
      </div>

      {/* Center: Global Market Sentiment Strip (plain label-value pairs separated by hairlines) */}
      {sentiment && (
        <div
          className="hidden xl:flex items-center divide-x divide-[var(--line)] text-[length:var(--fs-xs)] min-w-0 overflow-hidden"
          data-testid="sentiment-thermometer"
        >
          <div className="flex items-center gap-1 pr-2 shrink-0">
            <span className="text-[var(--text-3)]">周期</span>
            <span className={`font-medium ${phaseTextClass(sentiment.cycle_phase)}`}>
              {cyclePhaseLabel(sentiment.cycle_phase)}
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">量能</span>
            <span
              className={`mono-num font-medium ${
                sentiment.est_turnover_diff_pct >= 0
                  ? 'text-[var(--up)]'
                  : 'text-[var(--down)]'
              }`}
            >
              {formatSignedPct(sentiment.est_turnover_diff_pct, 1)}
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">涨停</span>
            <span className="mono-num text-[var(--up)] font-medium">
              {sentiment.limit_up_count}
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">跌停</span>
            <span className="mono-num text-[var(--down)] font-medium">
              {sentiment.limit_down_count}
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">炸板率</span>
            <span
              className={`mono-num font-medium ${
                sentiment.broken_rate_pct >= 30
                  ? 'text-[var(--warn)]'
                  : 'text-[var(--text-1)]'
              }`}
            >
              {sentiment.broken_rate_pct.toFixed(1)}%
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">昨涨停溢价</span>
            <span
              className={`mono-num font-medium ${
                sentiment.prev_zt_premium_pct >= 0
                  ? 'text-[var(--up)]'
                  : 'text-[var(--down)]'
              }`}
            >
              {formatSignedPct(sentiment.prev_zt_premium_pct, 2)}
            </span>
          </div>

          <div className="flex items-center gap-1 px-2 shrink-0">
            <span className="text-[var(--text-3)]">空间</span>
            <span className="mono-num text-[var(--up)] font-semibold">
              {sentiment.max_space_height}板
            </span>
            <span className="text-[var(--text-1)] font-medium">
              {sentiment.space_dragon_name}
            </span>
          </div>

          {sentiment.defensive_seesaw_warning && (
            <div className="pl-2 shrink-0">
              <span className="text-[var(--warn)] font-medium">防御跷跷板</span>
            </div>
          )}
        </div>
      )}

      {/* Right: Clock (mono) and connection status with 6px dot */}
      <div className="flex items-center gap-2.5 shrink-0">
        {frame && (
          <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-2)] hidden md:inline">
            {frame.time_str}
          </span>
        )}
        <button
          type="button"
          onClick={() => setActiveTab('admin')}
          data-testid="engine-status-pill"
          title="点击进入 F4 云端控台"
          className={`flex items-center gap-1.5 text-[length:var(--fs-xs)] mono-num bg-transparent border-0 p-0 cursor-pointer hover:text-[var(--text-1)] whitespace-nowrap ${statusInfo.textClass}`}
        >
          <span
            aria-hidden="true"
            className={`w-[6px] h-[6px] rounded-full shrink-0 ${statusInfo.dotClass}`}
          />
          <span>{statusInfo.label}</span>
        </button>
      </div>
    </header>
  );
}
