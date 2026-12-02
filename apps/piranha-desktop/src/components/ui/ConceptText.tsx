import { useWorkstationStore } from '../../stores/useWorkstationStore';
import type { ConceptTag } from '../../types/piranha';
import { formatSignedPct } from '../../types/piranha';

export interface ConceptTextProps {
  concepts: ConceptTag[];
  maxItems?: number;
  onSelectTag?: (tagName: string) => void;
  emptyText?: string;
  showPct?: boolean;
  /** Decimals for the inline change %; the tooltip always shows 2. */
  pctDigits?: number;
  className?: string;
}

function pctColorClass(pct: number): string {
  if (pct > 0) return 'text-[var(--up)]';
  if (pct < 0) return 'text-[var(--down)]';
  return 'text-[var(--text-3)]';
}

/**
 * Renders THS concepts as plain text separated by ` · ` (`人形机器人 +3.21% · 减速器 +2.10%`).
 * No pills/chips. Clicking a concept sets the active tag filter.
 */
export function ConceptText({
  concepts,
  maxItems = 3,
  onSelectTag,
  emptyText = '--',
  showPct = true,
  pctDigits = 2,
  className = '',
}: ConceptTextProps) {
  const setActiveTagFilter = useWorkstationStore((s) => s.setActiveTagFilter);
  const handleSelect = onSelectTag ?? setActiveTagFilter;

  if (!concepts || concepts.length === 0) {
    return (
      <span className={`text-[var(--text-3)] truncate ${className}`.trim()}>
        {emptyText}
      </span>
    );
  }

  const visible = concepts.slice(0, Math.max(0, maxItems));
  const fullTooltip = concepts
    .map(
      (c) =>
        `${c.name} ${formatSignedPct(c.change_pct, 2)} (涨停${c.limit_up_count})`,
    )
    .join(' · ');

  return (
    <span
      title={fullTooltip}
      className={`block min-w-0 truncate leading-none ${className}`.trim()}
    >
      {visible.map((concept, idx) => (
        <span key={`${concept.name}-${idx}`} className="inline">
          {idx > 0 && <span className="text-[var(--text-3)]"> · </span>}
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              handleSelect(concept.name);
            }}
            className="inline bg-transparent border-0 p-0 m-0 cursor-pointer text-left font-normal hover:underline focus-visible:outline focus-visible:outline-1 focus-visible:outline-[var(--focus)]"
          >
            <span
              className={
                concept.is_reason
                  ? 'text-[var(--text-1)] underline decoration-dotted underline-offset-2'
                  : 'text-[var(--text-2)]'
              }
            >
              {concept.name}
            </span>
            {showPct && (
              <>
                {' '}
                <span className={`mono-num ${pctColorClass(concept.change_pct)}`}>
                  {formatSignedPct(concept.change_pct, pctDigits)}
                </span>
              </>
            )}
          </button>
        </span>
      ))}
    </span>
  );
}
