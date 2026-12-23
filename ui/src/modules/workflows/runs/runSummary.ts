// The words of the run beside the Runs list (RunSummary.svelte): its title,
// the line under it and which steps it lists. Pure; unit-tested in
// ui/unit/workflowRunSummary.test.ts.
import type { RunOrigin, RunState } from '../../../lib/api/types';
import { formatDate } from '../../../lib/intlCache.ts';
import { roughSpan } from './runTime.ts';
import { clockTime, originLabel } from './runWords.ts';
import type { StepItem } from './stepOrder';

/** "Release validation failed at step 3", "Nightly digest is running". */
export function summaryTitle(name: string, state: RunState, failedStep: number | null): string {
  switch (state) {
    case 'failed': return failedStep ? `${name} failed at step ${failedStep}` : `${name} failed`;
    case 'needs_you': return `${name} is waiting for you`;
    case 'running': return `${name} is running`;
    case 'waiting': return `${name} is waiting`;
    case 'queued': return `${name} is queued`;
    case 'paused': return `${name} is paused`;
    case 'blocked': return `${name} is blocked`;
    case 'exhausted': return `${name} is out of budget`;
    case 'succeeded': return `${name} finished`;
    case 'canceled': return `${name} was canceled`;
    default: return name;
  }
}

/** Who started it, as the end of "Started …". */
function startedBy(o: RunOrigin | null | undefined): string {
  const label = originLabel(o);
  if (!label) return '';
  switch (o?.kind) {
    case 'chat': return `by ${label}`;
    case 'schedule': return 'on its schedule';
    case 'scheduled_task': return `by ${label}`;
    case 'webhook': return o.name ? `by ${o.name}` : 'by a webhook';
    case 'goal': return 'by a goal';
    default: return label;
  }
}

/** "Started by Alex 07:21, ran 3 min, usually 2 min". */
export function summaryLine(
  run: { origin?: RunOrigin | null; startedAt: string; finishedAt?: string | null; typicalMs?: number | null; state: RunState },
  now: number,
): string {
  const at = Date.parse(run.startedAt);
  const sameDay = new Date(at).toDateString() === new Date(now).toDateString();
  const when = sameDay ? clockTime(run.startedAt) : `${formatDate(run.startedAt, { month: 'short', day: 'numeric' })}, ${clockTime(run.startedAt)}`;
  const span = roughSpan((run.finishedAt ? Date.parse(run.finishedAt) : now) - at);
  const took = run.finishedAt ? `ran ${span}` : run.state === 'queued' ? `waiting ${span}` : `${span} so far`;
  return [
    ['Started', startedBy(run.origin), when].filter(Boolean).join(' '),
    took,
    run.typicalMs ? `usually ${roughSpan(run.typicalMs)}` : '',
  ].filter(Boolean).join(', ');
}

/** The steps that ran (or run), and the ones that never started. While the
 *  run goes on only the ones still ahead are held back. */
export function splitSteps(steps: readonly StepItem[], live: boolean): { shown: StepItem[]; rest: StepItem[] } {
  const shown: StepItem[] = [];
  const rest: StepItem[] = [];
  for (const s of steps) {
    const never = s.node.status === 'pending' || (!live && s.node.status === 'skipped' && !s.node.started_at);
    (never ? rest : shown).push(s);
  }
  return { shown, rest };
}

/** The fold of the steps that never started. */
export function restWords(n: number, live: boolean): string {
  const steps = n === 1 ? '1 step' : `${n} steps`;
  return live ? `${steps} to go` : `${steps} didn’t run`;
}

/** The end of a log, for the box under a failed step. */
export function logTail(logs: readonly string[], lines = 6): string {
  return logs.flatMap((l) => l.trimEnd().split('\n')).slice(-lines).join('\n');
}
