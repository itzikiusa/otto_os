import { formatDate } from '../../../lib/intlCache.ts';
// The Optimize review page's words and choices (addendum-chat-optimize.md
// §2.4): changes grouped by what they may change, the first selection from
// the server's `preselected`, the saving and estimate lines, and which steps
// the After view marks. Pure; unit-tested in ui/unit/workflowOptimizeView.test.ts.
import type { OptimizeChange, OptimizeDraft, OptimizeEffect, WorkflowGraph } from '../../../lib/api/types';

export const EFFECT_LABEL: Record<OptimizeEffect, string> = {
  same_contract: 'Same result, faster',
  may_change_output: 'Faster; the output may read differently',
  changes_findings: 'May change findings',
};
const ORDER: OptimizeEffect[] = ['same_contract', 'may_change_output', 'changes_findings'];

/** The non-empty groups, in the order the page shows them. */
export function groupChanges(changes: readonly OptimizeChange[]): { effect: OptimizeEffect; label: string; changes: OptimizeChange[] }[] {
  const ranked = [...changes].sort((a, b) => (b.excess_ms ?? -1) - (a.excess_ms ?? -1));
  return ORDER.map((effect) => ({ effect, label: EFFECT_LABEL[effect], changes: ranked.filter((c) => c.effect === effect) })).filter((g) => g.changes.length);
}

/** What starts ticked: exactly the server's pre-selected changes. */
export function initialSelection(changes: readonly OptimizeChange[]): string[] {
  return changes.filter((c) => c.preselected).map((c) => c.id);
}

export const canApply = (selected: readonly string[]): boolean => selected.length > 0;

/** Canonical order-independent key for a change selection set. */
export function selectionKey(ids: readonly string[]): string {
  return [...ids].sort().join(',');
}

/** True only when a successful preview matches the exact currently selected changes. */
export function isPreviewSynced(
  selected: readonly string[],
  previewedKey: string | null,
  recalculating: boolean,
  previewError: string | null,
): boolean {
  return canApply(selected) && !recalculating && !previewError && previewedKey === selectionKey(selected);
}

/** "−4.7m" / "−40s"; empty when unknown or under a second (never "−0s"). */
export function savingText(ms?: number | null): string {
  if (!ms || ms < 1000) return '';
  return ms < 60_000 ? `−${Math.round(ms / 1000)}s` : `−${(ms / 60_000).toFixed(1)}m`;
}

// Keep seconds on either side of a minute boundary. For a sub-second
// difference preserve the fractional seconds so both sides remain distinct.
function estimatePair(before: number, after: number): string {
  const precise = Math.abs(before - after) < 1000;
  function duration(ms: number): string {
    const total = precise ? ms : Math.round(ms / 1000) * 1000;
    const hours = Math.floor(total / 3_600_000);
    const minutes = Math.floor(total / 60_000) % 60;
    const seconds = total % 60_000 / 1000;
    return [hours && `${hours}h`, minutes && `${minutes}m`, seconds && `${seconds}s`].filter(Boolean).join(' ') || '0s';
  }
  return `${duration(before)} → ${duration(after)}`;
}

/** The estimate card's lines. `none` (why there is no estimate) under 3 runs,
 *  and when the server sent no times or an "after" that is not faster: a
 *  slower run is never shown as the expected result. */
export function estimateLines(e: OptimizeDraft['estimate']): { typical?: string; slow?: string; basis?: string; none?: string } {
  if (e.runs < 3) return { none: `Not enough runs yet to estimate time (${e.runs} so far). The changes below are still checked.` };
  if (e.typical_before_ms == null || e.typical_after_ms == null || e.typical_after_ms >= e.typical_before_ms) {
    return { none: `No clear time saving on the last ${e.runs} runs. The changes below are still checked.` };
  }
  const since = e.since ? ` since ${formatDate(e.since, { month: 'short', day: 'numeric' })}` : '';
  return {
    typical: `about ${estimatePair(e.typical_before_ms, e.typical_after_ms)} (typical)`,
    ...(e.slow_before_ms != null && e.slow_after_ms != null ? { slow: `slow runs ${estimatePair(e.slow_before_ms, e.slow_after_ms)}` } : {}),
    basis: `from ${e.runs} runs${since}`,
  };
}

/** A step's "prior step summaries" it no longer gets, as one entry of its Reads cell. */
export function listingRemovedText(removed: readonly string[]): string {
  return removed.length ? `No longer listed: ${removed.join(', ')}` : '';
}

/** The After view's marks: steps that are new, and steps a ticked change touches. */
export function afterMarks(base: WorkflowGraph, after: WorkflowGraph, changes: readonly OptimizeChange[], selected: readonly string[]): Record<string, string> {
  const had = new Set(base.nodes.map((n) => n.id));
  const selectedSet = new Set(selected);
  const marks: Record<string, string> = {};
  for (const c of changes) if (selectedSet.has(c.id)) for (const id of c.nodes) marks[id] = c.rule === 'parallel' ? 'side by side' : c.rule === 'single_repo_skip' ? 'skipped on one repo' : 'changed';
  for (const n of after.nodes) if (!had.has(n.id)) marks[n.id] = 'new';
  return marks;
}
