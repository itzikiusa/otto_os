// Pure bits of the New matrix form (MatrixView).

/** The first value that appears twice, or ''. */
export function firstDuplicate(values: readonly string[]): string {
  const seen = new Set<string>();
  for (const v of values) {
    if (seen.has(v)) return v;
    seen.add(v);
  }
  return '';
}
