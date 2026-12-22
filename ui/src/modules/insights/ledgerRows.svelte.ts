// Which action rows of the open report show their ledger entries.
import type { InsightReport } from '../../lib/api/types';

/** Call during the component's init. Another report starts with every row
 *  closed; the same one, read again behind the page, keeps its rows open. */
export function useLedgerRows(report: () => InsightReport): { has: (i: number) => boolean; toggle: (i: number) => void } {
  let open = $state<Set<number>>(new Set());
  // By value: the same report read again can be a new object.
  const shown = $derived.by(() => {
    const r = report();
    return `${r.kind}|${r.period_start}|${r.period_end}|${r.html_path}`;
  });
  $effect(() => {
    void shown;
    open = new Set();
  });
  return {
    has: (i) => open.has(i),
    toggle(i) {
      const next = new Set(open);
      if (!next.delete(i)) next.add(i);
      open = next;
    },
  };
}
