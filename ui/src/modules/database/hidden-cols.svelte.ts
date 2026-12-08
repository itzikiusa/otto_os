// Columns hidden from a result grid. A plain table view's scope is its table
// layout key (grid-layout.ts): hidden columns persist per table. Any other
// result is scoped to its query tab + column signature, in memory only, so one
// tab's hidden columns never carry onto another tab or result. Module-level so
// it outlives the grid component (a Grid ⇄ Vertical switch or a page visit).
import { hideColumn } from './grid-format';
import { readLayout, writeLayout } from './grid-layout';

const byTab: Record<string, string[]> = $state({});
const key = (scope: string, colKey: string): string => (scope.startsWith('table:') ? scope : `${scope}\u0001${colKey}`);

export const hiddenCols = {
  /** The hidden column names of `scope`'s result with column signature `colKey`. */
  of(scope: string | null | undefined, colKey: string): string[] {
    if (!scope) return [];
    const k = key(scope, colKey);
    return byTab[k] ?? (k.startsWith('table:') ? (readLayout(k)?.hidden ?? []) : []);
  },
  /** Hide `name`; false when it is the last visible column (nothing changes). */
  hide(scope: string | null | undefined, colKey: string, name: string, all: string[]): boolean {
    if (!scope) return false;
    const next = hideColumn(this.of(scope, colKey), name, all);
    if (next) this.set(key(scope, colKey), next);
    return next !== null;
  },
  showAll(scope: string | null | undefined, colKey: string): void {
    if (scope) this.set(key(scope, colKey), []);
  },
  set(k: string, names: string[]): void {
    byTab[k] = names;
    if (k.startsWith('table:')) writeLayout(k, { hidden: names });
  },
};
