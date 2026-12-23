// What starts a workflow, in the few words its list row has: its own enabled
// triggers, and the Scheduled tasks that launch it. Pure; unit-tested in
// ui/unit/workflowStarts.test.ts.
import type { ScheduledTask, WorkflowStart } from '../../../lib/api/types';
import { cadenceLabel } from '../../../lib/cadence.ts';

const CHAT: Record<string, string> = { slack: 'Slack', telegram: 'Telegram' };

/** A cadence as the column says it, and with its timezone for the tooltip. */
function cadence(schedule: Record<string, unknown>, timezone: string | null | undefined): Start {
  const full = cadenceLabel(schedule, timezone, { cronWords: true }).replace(/^Daily at /, 'Every day at ');
  return { short: full.replace(/ · [^·]+$/, ''), full };
}

interface Start {
  short: string;
  full: string;
}

function triggerStart({ kind, spec }: WorkflowStart): Start {
  const same = (s: string): Start => ({ short: s, full: s });
  switch (kind) {
    case 'schedule': return cadence(spec, typeof spec.timezone === 'string' ? spec.timezone : 'UTC');
    case 'webhook': return same('Webhook');
    case 'event': return same(`On ${String(spec.event_kind ?? 'an event').replace(/_run_|_/g, ' ')}`);
    case 'chat': return same(`From ${CHAT[String(spec.channel)] ?? 'chat'}`);
    default: return same(kind);
  }
}

/** The enabled Scheduled tasks that launch each workflow. */
export function tasksByWorkflow(tasks: readonly ScheduledTask[]): Map<string, ScheduledTask[]> {
  const out = new Map<string, ScheduledTask[]>();
  for (const t of tasks) {
    if (t.kind !== 'workflow' || !t.workflow_id || !t.enabled) continue;
    const list = out.get(t.workflow_id);
    if (list) list.push(t); else out.set(t.workflow_id, [t]);
  }
  return out;
}

/** The Starts cell: the first way it starts, how many more there are, and
 *  every one for the tooltip. Nothing but a person: "By hand". */
export function startsLabel(starts: readonly WorkflowStart[] = [], tasks: readonly ScheduledTask[] = []): { text: string; more: number; all: string } {
  const list = [
    ...starts.map(triggerStart),
    ...tasks.map((t) => { const c = cadence(t.schedule, t.timezone); return { short: c.short, full: `${c.full} (scheduled task ${t.name})` }; }),
  ];
  if (!list.length) return { text: 'By hand', more: 0, all: 'Started by hand' };
  return { text: list[0].short, more: list.length - 1, all: list.map((s) => s.full).join('\n') };
}
