import type { BoardType } from '../../types/piranha';

export interface BoardTagProps {
  board: BoardType;
  isSt?: boolean;
  className?: string;
}

function boardLabel(board: BoardType): string | null {
  switch (board) {
    case 'Main10':
      return null;
    case 'ChiNext20':
    case 'Star20':
      return '20cm';
    case 'Bse30':
      return '30cm';
    case 'UnlimitedNew':
      return '新股';
  }
}

/** Renders special board / ST markers (20cm/30cm/ST) as plain --warn text without a box. */
export function BoardTag({ board, isSt = false, className = '' }: BoardTagProps) {
  const parts: string[] = [];
  if (isSt) parts.push('ST');
  const b = boardLabel(board);
  if (b) parts.push(b);

  if (parts.length === 0) return null;

  return (
    <span
      className={`inline text-[length:var(--fs-xs)] font-medium text-[var(--warn)] shrink-0 leading-none ${className}`.trim()}
    >
      {parts.join(' ')}
    </span>
  );
}
