import type { WorkflowTrigger } from '../../lib/api/types';
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { TriggerForm } from './triggerForm';

const examples: Record<string, Record<string, unknown>> = {
  review_changed: { status: 'done', review_id: 'sample-review', session_id: null },
  budget_exceeded: { direction: 'exceeded', provider: 'claude', spend_usd: 101, cap_usd: 100 },
  product_changed: { status: 'done', section: 'analysis', story_id: 'sample-story' },
  improvement_run_finished: { status: 'done', run_id: 'sample-run', applied: 1, pending: 0 },
  insight_ready: { period: 'week', session_id: 'sample-session' },
};

export function exampleEvent(kind: string): string {
  return JSON.stringify({ type: kind, ...examples[kind] }, null, 2);
}

/** Only flat scalar fields are emitted by fireable events. A missing value
 *  differs from null. Sample data never becomes part of the trigger spec. */
export function testEventFilter(kind: string, raw: string, sample: string, workspace?: string | null) {
  const filter = safeJsonParseObject<Record<string, unknown> | null>(raw || '{}', null);
  const event = safeJsonParseObject<Record<string, unknown> | null>(sample, null);
  if (!event) return 'Enter a sample JSON object.';
  if (!filter) return 'Fix the match fields first.';
  if ('type' in event && event.type !== kind) return 'No match. The event kind differs.';
  if (kind !== 'insight_ready' && workspace && 'workspace_id' in event && event.workspace_id !== workspace)
    return 'No match. The event belongs to another workspace.';
  const missed = Object.keys(filter).filter(key => !Object.hasOwn(event, key) || filter[key] !== event[key]);
  return missed.length ? `No match. Check ${missed.join(', ')}.` : 'Matches the filter.';
}

export function scheduleZoneSummary(form: TriggerForm): string {
  const zone = form.timezone.trim() || 'UTC';
  if (form.cadence === 'interval') return 'Intervals count elapsed minutes. Clock changes and travel leave the interval unchanged.';
  const when = form.cadence === 'once' ? form.runAt.replace('T', ' ') : form.cadence === 'cron' ? 'Cron times' : form.atTime;
  const dst = form.cadence === 'cron'
    ? 'On clock changes, all-hour expressions follow elapsed time. Fixed hours run once at the first occurrence or just after a gap.'
    : 'Otto uses the first occurrence of a repeated time and moves a skipped time to the end of the gap.';
  return `${when} in ${zone}. Travel leaves the schedule in this timezone.${zone === 'UTC' ? ' UTC never changes for daylight saving.' : ' ' + dst}`;
}

export function deliveryNotes(t: WorkflowTrigger): string[] {
  const stats = t.event_stats;
  if (!stats) return [];
  const lines: string[] = [];
  const counts = [
    stats.waiting && `${stats.waiting} of 16 waiting`,
    stats.duplicates && `${stats.duplicates} ${stats.duplicates === 1 ? 'duplicate' : 'duplicates'} merged`,
    stats.expired && `${stats.expired} expired`,
    stats.overflow && `${stats.overflow} skipped when full`,
  ].filter(Boolean);
  if (counts.length) lines.push(counts.join(' · '));
  if (stats.overlap_sha) lines.push(`Another trigger matched this repository at ${stats.overlap_sha.slice(0, 12)}. Check for overlapping filters.`);
  if (stats.no_op_runs >= 3) {
    const key = Object.keys(examples[String(t.spec.event_kind)] ?? {}).find(k => !Object.hasOwn(t.spec.filter_json ?? {}, k));
    lines.push(`${stats.no_op_runs} recent runs skipped every action. ${key ? 'Try filtering by ' + key + '.' : 'Review the filter and branch conditions.'}`);
  }
  return lines;
}
