import type React from 'react';

export interface PanelHeaderProps {
  title: React.ReactNode;
  count?: React.ReactNode;
  controls?: React.ReactNode;
  className?: string;
  testId?: string;
}

/** 28px terminal panel header bar: title left, mono count + optional controls right, no decorative icon. */
export function PanelHeader({
  title,
  count,
  controls,
  className = '',
  testId,
}: PanelHeaderProps) {
  return (
    <header
      data-testid={testId}
      className={`h-[28px] shrink-0 bg-[var(--bg-header)] border-b border-[var(--line)] px-2.5 flex items-center justify-between gap-2 select-none ${className}`.trim()}
    >
      <div className="text-[length:var(--fs-md)] font-semibold text-[var(--text-1)] truncate">
        {title}
      </div>
      {(count !== undefined && count !== null) || controls ? (
        <div className="flex items-center gap-2 shrink-0">
          {count !== undefined && count !== null && (
            <span className="mono-num text-[length:var(--fs-xs)] text-[var(--text-3)]">
              {count}
            </span>
          )}
          {controls}
        </div>
      ) : null}
    </header>
  );
}
