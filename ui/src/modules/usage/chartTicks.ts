// Use whole tokens or cents, with at most four intervals. Choosing the
// precision from the peak keeps a $30.69 peak close to the $32 grid line.
export function chartTicks(peak: number, cost: boolean): number[] {
  const unit = Math.max(10 ** Math.floor(Math.log10(peak / 4)), cost ? 0.01 : 1);
  const step = Math.max(1, Math.ceil(peak / (4 * unit))) * unit;
  const count = Math.max(1, Math.ceil(peak / step));
  return Array.from({ length: count + 1 }, (_, i) => i * step);
}
