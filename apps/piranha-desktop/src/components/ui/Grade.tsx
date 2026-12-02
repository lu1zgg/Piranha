import type { SealQualityGrade } from '../../types/piranha';
import { sealGradeLabel } from '../../types/piranha';

export type GradeInput = SealQualityGrade | 'S' | 'A' | 'B' | 'C';

export interface GradeProps {
  grade: GradeInput;
  className?: string;
  title?: string;
}

const GRADE_LETTER: Record<GradeInput, 'S' | 'A' | 'B' | 'C'> = {
  GradeS: 'S',
  GradeA: 'A',
  GradeB: 'B',
  GradeC: 'C',
  S: 'S',
  A: 'A',
  B: 'B',
  C: 'C',
};

const GRADE_COLOR: Record<'S' | 'A' | 'B' | 'C', string> = {
  S: 'text-[var(--up-strong)]',
  A: 'text-[var(--warn)]',
  B: 'text-[var(--text-2)]',
  C: 'text-[var(--text-3)]',
};

/** Renders seal quality grade (S/A/B/C) as plain bold colored text in a 16px column. */
export function Grade({ grade, className = '', title }: GradeProps) {
  const letter =
    GRADE_LETTER[grade] ??
    (sealGradeLabel(grade as SealQualityGrade) as 'S' | 'A' | 'B' | 'C');
  return (
    <span
      className={`inline-block w-[16px] text-center font-bold mono-num leading-none ${GRADE_COLOR[letter]} ${className}`.trim()}
      title={title ?? `封板评级 ${letter}`}
    >
      {letter}
    </span>
  );
}
