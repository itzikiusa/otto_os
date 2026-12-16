import type { GoalLoopDefinition } from '../../lib/api/types';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { Tone } from '../../lib/status.ts';
import { formatCount } from '../../lib/metric-format.ts';

/** The diff's one truncation flag covers patch, stat and untracked paths.
 *  A byte limit can also cut the list before the file limit is reached. */
export function untrackedLabel(count: number, truncated: boolean): string {
  return `Untracked files (${formatCount(count)}${truncated ? ' shown' : ''})`;
}

export const PHASES = ['planning', 'executing', 'evaluating', 'digesting'] as const;
export const PHASE_LABEL: Record<(typeof PHASES)[number], string> = {
  planning: 'Plan', executing: 'Execute', evaluating: 'Evaluate', digesting: 'Digest',
};

/** The progress bar's fill class, from the same tone as the status badge. */
export function progressFill(tone: Tone): string {
  switch (tone) {
    case 'info': return 'running';
    case 'warning': return 'warn';
    case 'danger': return 'bad';
    case 'success': return 'ok';
    default: return 'dim';
  }
}

export function criterionMark(met: boolean | undefined): { icon: IconName; label: string; kind: string } {
  if (met === true) return { icon: 'check', label: 'Met', kind: 'met' };
  if (met === false) return { icon: 'x', label: 'Not met', kind: 'unmet' };
  return { icon: 'minus', label: 'Not checked', kind: 'unchecked' };
}

/** The definition's restrictions beside its criteria (empty ones left out):
 *  shown in the history and carried into "Continue as a goal". */
export function definitionNotes(d: Partial<GoalLoopDefinition>): { label: string; items: string[] }[] {
  const clean = (xs: string[] | undefined) => (xs ?? []).map((x) => x.trim()).filter(Boolean);
  return [
    { label: 'Objectives', items: clean(d.objectives) },
    { label: 'Constraints', items: clean(d.constraints) },
    { label: 'Out of scope', items: clean(d.out_of_scope) },
    { label: 'Success signal', items: clean([d.success_signal ?? '']) },
  ].filter((n) => n.items.length);
}
