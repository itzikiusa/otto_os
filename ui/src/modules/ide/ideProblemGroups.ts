import type { IdeDiagnostic } from './store/ideTypes';

/** One file's problems in line order. `flatIdx` counts across files: the order ⌥F8 steps in. */
export interface ProblemGroup {
  path: string;
  relPath: string;
  items: Array<{ diag: IdeDiagnostic; flatIdx: number }>;
  errors: number;
  warnings: number;
}

export function groupProblems(problems: readonly IdeDiagnostic[], relPath: (path: string) => string): ProblemGroup[] {
  const map = new Map<string, IdeDiagnostic[]>();
  for (const d of problems) {
    const list = map.get(d.path);
    if (list) list.push(d);
    else map.set(d.path, [d]);
  }
  const groups: ProblemGroup[] = [];
  let flatIdx = 0;
  for (const [path, items] of map) {
    const sorted = [...items].sort((a, b) => a.line - b.line || (a.column ?? 1) - (b.column ?? 1));
    groups.push({
      path,
      relPath: relPath(path),
      items: sorted.map((diag) => ({ diag, flatIdx: flatIdx++ })),
      errors: sorted.filter((d) => d.severity === 'error').length,
      warnings: sorted.filter((d) => d.severity === 'warning').length,
    });
  }
  return groups;
}
