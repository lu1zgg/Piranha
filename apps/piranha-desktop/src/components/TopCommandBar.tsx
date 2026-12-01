import {
  Activity,
  Cloud,
  Cpu,
  Radar,
  Server,
  ShieldAlert,
  TrendingUp,
} from 'lucide-react';
import { useWorkstationStore } from '../stores/useWorkstationStore';
import {
  cyclePhaseLabel,
  formatSignedPct,
  type EngineSourceBadge,
  type MarketCyclePhase,
  type WorkstationTab,
} from '../types/piranha';

function phaseBadgeClasses(phase: MarketCyclePhase): string {
  switch (phase) {
    case 'Climax':
    case 'Fermentation':
      return 'bg-[#EE3F4D]/15 text-[#EE3F4D] border-[#EE3F4D]/40';
    case 'Trial':
      return 'bg-[#F59E0B]/15 text-[#F59E0B] border-[#F59E0B]/40';
    case 'IcePoint':
    case 'Retreat':
      return 'bg-[#18A058]/15 text-[#18A058] border-[#18A058]/40';
  }
}

function renderSourceStatus(badge: EngineSourceBadge | undefined) {
  if (!badge) {
    return {
      label: '初始化引擎',
      toneClass: 'text-[#8C97A8] border-[#2D3644] bg-[#101318]',
      icon: Cpu,
    };
  }
  if (badge === 'LocalStandalone') {
    return {
      label: '本机独立模式',
      toneClass: 'text-[#38BDF8] border-[#38BDF8]/40 bg-[#38BDF8]/10',
      icon: Cpu,
    };
  }
  if ('CloudConnected' in badge) {
    const { latency_ms, node_name } = badge.CloudConnected;
    return {
      label: `云端 ${node_name} ${latency_ms}ms`,
      toneClass: 'text-[#18A058] border-[#18A058]/40 bg-[#18A058]/10',
      icon: Cloud,
    };
  }
  return {
    label: '本机兜底容灾',
    toneClass: 'text-[#F59E0B] border-[#F59E0B]/40 bg-[#F59E0B]/10',
    icon: ShieldAlert,
  };
}

export function TopCommandBar() {
  const frame = useWorkstationStore((s) => s.frame);
  const activeTab = useWorkstationStore((s) => s.activeTab);
  const setActiveTab = useWorkstationStore((s) => s.setActiveTab);
  const connectionState = useWorkstationStore((s) => s.connectionState);
  const replayActive = useWorkstationStore((s) => s.replayActive);

  const sentiment = frame?.sentiment;
  const sourceBadge = connectionState?.source_badge ?? frame?.source_badge;
  const statusInfo = renderSourceStatus(sourceBadge);
  const StatusIcon = statusInfo.icon;

  const tabs: { id: WorkstationTab; label: string; keyHint: string; icon: typeof Radar }[] = [
    { id: 'radar', label: '盘中共振雷达', keyHint: 'F1', icon: Radar },
    { id: 'ladder_reg', label: '监管·天梯·竞价', keyHint: 'F2', icon: ShieldAlert },
    { id: 'admin', label: '云端管控台', keyHint: 'F4', icon: Server },
  ];

  return (
    <header
      className="h-[38px] shrink-0 bg-[#151920] hairline-b px-2.5 flex items-center justify-between gap-3 select-none"
      data-testid="top-command-bar"
    >
      {/* Left: Brand mark & primary navigation */}
      <div className="flex items-center gap-3 min-w-0">
        <div className="flex items-center gap-1.5 shrink-0 pr-2 hairline-r">
          <Activity className="w-4 h-4 text-[#EE3F4D]" strokeWidth={1.75} />
          <span className="text-[13px] font-semibold tracking-[0.08em] text-[#E6EBF2]">
            PIRANHA
          </span>
          {replayActive && (
            <span className="px-1.5 py-0.5 text-[10px] font-medium rounded-[4px] bg-[#F59E0B]/15 text-[#F59E0B] border border-[#F59E0B]/40 mono-num">
              REPLAY
            </span>
          )}
        </div>

        <nav className="flex items-center gap-1" aria-label="主工作区导航">
          {tabs.map((tab) => {
            const Icon = tab.icon;
            const active = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setActiveTab(tab.id)}
                data-testid={`nav-tab-${tab.id}`}
                aria-pressed={active}
                className={`h-[26px] px-2.5 rounded-[4px] border text-[12px] font-medium flex items-center gap-1.5 cursor-pointer transition-colors ${
                  active
                    ? 'bg-[#1F2735] border-[#38BDF8]/55 text-[#E6EBF2]'
                    : 'bg-transparent border-transparent text-[#8C97A8] hover:bg-[#1B212B] hover:text-[#E6EBF2]'
                }`}
              >
                <Icon className="w-3.5 h-3.5" strokeWidth={1.5} />
                <span>{tab.label}</span>
                <span className="mono-num text-[10px] px-1 py-0.2 rounded-[3px] bg-[#0B0D10] text-[#8C97A8] border border-[#212731]">
                  {tab.keyHint}
                </span>
              </button>
            );
          })}
        </nav>
      </div>

      {/* Center: Global Market Sentiment Thermometer */}
      {sentiment && (
        <div
          className="hidden xl:flex items-center gap-2.5 text-[11px] min-w-0 overflow-hidden"
          data-testid="sentiment-thermometer"
        >
          <span
            className={`px-1.5 py-0.5 rounded-[4px] border font-medium ${phaseBadgeClasses(sentiment.cycle_phase)}`}
          >
            {cyclePhaseLabel(sentiment.cycle_phase)}
          </span>

          <div className="flex items-center gap-1 text-[#8C97A8]">
            <span>量能</span>
            <span
              className={`mono-num font-medium ${
                sentiment.est_turnover_diff_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
              }`}
            >
              {formatSignedPct(sentiment.est_turnover_diff_pct, 1)}
            </span>
          </div>

          <div className="flex items-center gap-1 text-[#8C97A8]">
            <span>涨跌停</span>
            <span className="mono-num text-[#EE3F4D] font-medium">
              {sentiment.limit_up_count}
            </span>
            <span className="text-[#5C6677]">/</span>
            <span className="mono-num text-[#18A058] font-medium">
              {sentiment.limit_down_count}
            </span>
          </div>

          <div className="flex items-center gap-1 text-[#8C97A8]">
            <span>炸板率</span>
            <span
              className={`mono-num font-medium ${
                sentiment.broken_rate_pct >= 30 ? 'text-[#F59E0B]' : 'text-[#E6EBF2]'
              }`}
            >
              {sentiment.broken_rate_pct.toFixed(1)}%
            </span>
          </div>

          <div className="flex items-center gap-1 text-[#8C97A8]">
            <span>昨涨停溢价</span>
            <span
              className={`mono-num font-medium ${
                sentiment.prev_zt_premium_pct >= 0 ? 'text-[#EE3F4D]' : 'text-[#18A058]'
              }`}
            >
              {formatSignedPct(sentiment.prev_zt_premium_pct, 2)}
            </span>
          </div>

          <div className="flex items-center gap-1 text-[#8C97A8]">
            <TrendingUp className="w-3 h-3 text-[#EE3F4D]" strokeWidth={1.5} />
            <span>空间</span>
            <span className="mono-num text-[#EE3F4D] font-semibold">
              {sentiment.max_space_height}板
            </span>
            <span className="text-[#E6EBF2] font-medium">{sentiment.space_dragon_name}</span>
          </div>

          {sentiment.defensive_seesaw_warning && (
            <span className="px-1.5 py-0.5 rounded-[4px] border border-[#F59E0B]/45 bg-[#F59E0B]/15 text-[#F59E0B] font-medium">
              防御跷跷板预警
            </span>
          )}
        </div>
      )}

      {/* Right: Timestamp & clickable Cloud/Local status pill */}
      <div className="flex items-center gap-2 shrink-0">
        {frame && (
          <span className="mono-num text-[11px] text-[#8C97A8] hidden md:inline">
            {frame.trading_date} {frame.time_str}
          </span>
        )}
        <button
          type="button"
          onClick={() => setActiveTab('admin')}
          data-testid="engine-status-pill"
          title="点击进入 F4 云端管控台切换云端/本机模式"
          className={`h-[24px] px-2 rounded-[4px] border text-[11px] font-medium flex items-center gap-1.5 cursor-pointer mono-num ${statusInfo.toneClass}`}
        >
          <StatusIcon className="w-3.5 h-3.5 shrink-0" strokeWidth={1.5} />
          <span>{statusInfo.label}</span>
        </button>
      </div>
    </header>
  );
}
