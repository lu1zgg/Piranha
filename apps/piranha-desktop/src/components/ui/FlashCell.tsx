import type React from 'react';
import { useEffect, useRef, useState } from 'react';

export interface FlashCellProps {
  value: number;
  children: React.ReactNode;
  className?: string;
  title?: string;
  flashOnMount?: boolean;
  testId?: string;
}

type FlashDir = 'up' | 'down';

function prefersReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return Boolean(window.matchMedia('(prefers-reduced-motion: reduce)')?.matches);
}

/**
 * Wraps a numeric value and flashes --flash-up / --flash-down for 600ms
 * when its numeric value changes between frames, respecting reduced motion.
 */
export function FlashCell({
  value,
  children,
  className = '',
  title,
  flashOnMount = false,
  testId,
}: FlashCellProps) {
  const prevValueRef = useRef<number>(value);
  const mountedRef = useRef<boolean>(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [flashDir, setFlashDir] = useState<FlashDir | null>(null);

  useEffect(() => {
    const clearPending = () => {
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
    };

    if (!mountedRef.current) {
      mountedRef.current = true;
      prevValueRef.current = value;
      if (flashOnMount && Number.isFinite(value) && !prefersReducedMotion()) {
        clearPending();
        setFlashDir(value < 0 ? 'down' : 'up');
        timerRef.current = setTimeout(() => {
          setFlashDir(null);
          timerRef.current = null;
        }, 600);
      }
      return clearPending;
    }

    const prev = prevValueRef.current;
    prevValueRef.current = value;

    if (
      Number.isFinite(value) &&
      Number.isFinite(prev) &&
      value !== prev &&
      !prefersReducedMotion()
    ) {
      clearPending();
      const nextDir: FlashDir = value > prev ? 'up' : 'down';
      setFlashDir(nextDir);
      timerRef.current = setTimeout(() => {
        setFlashDir(null);
        timerRef.current = null;
      }, 600);
    }

    return clearPending;
  }, [value, flashOnMount]);

  const flashClass =
    flashDir === 'up'
      ? 'piranha-flash-up'
      : flashDir === 'down'
        ? 'piranha-flash-down'
        : '';

  return (
    <span
      data-testid={testId}
      data-flash={flashDir ?? 'none'}
      title={title}
      className={`inline-block mono-num ${flashClass} ${className}`.trim()}
    >
      {children}
    </span>
  );
}
