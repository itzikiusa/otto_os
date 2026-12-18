// Safe numeric & keyboard composition guards for UI calculations and input handlers.
//
// Avoids `Math.min(...arr)` / `Math.max(...arr)` stack overflows on large arrays,
// `±Infinity` / `NaN` poisoning from empty or non-finite inputs, division-by-zero,
// and premature Enter submission during CJK / dead-key IME composition.

/** Minimum finite value in `values`, or `fallback` when empty or all non-finite. */
export function safeMin(values: readonly number[], fallback = 0): number {
  let min = Infinity;
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (Number.isFinite(v) && v < min) min = v;
  }
  return min === Infinity ? fallback : min;
}

/** Maximum finite value in `values`, or `fallback` when empty or all non-finite. */
export function safeMax(values: readonly number[], fallback = 0): number {
  let max = -Infinity;
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (Number.isFinite(v) && v > max) max = v;
  }
  return max === -Infinity ? fallback : max;
}

/** Safe division returning `fallback` when denominator is 0 or either operand is non-finite. */
export function safeDiv(numerator: number, denominator: number, fallback = 0): number {
  if (!Number.isFinite(numerator) || !Number.isFinite(denominator) || denominator === 0) {
    return fallback;
  }
  const out = numerator / denominator;
  return Number.isFinite(out) ? out : fallback;
}

/** Clamp a percentage (0..100) safely, returning 0 for NaN / non-finite values. */
export function clampPct(value: number): number {
  if (!Number.isFinite(value)) return 0;
  if (value <= 0) return 0;
  if (value >= 100) return 100;
  return value;
}

/** True when a KeyboardEvent is part of an active IME composition session (CJK / dead keys). */
export function isImeComposing(
  e: Pick<KeyboardEvent, 'isComposing'> & { keyCode?: number; key?: string },
): boolean {
  return Boolean(e.isComposing) || e.keyCode === 229 || e.key === 'Process';
}
