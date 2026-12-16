import type { ScheduledTaskInput } from '../../lib/api/scheduledTasks';
import type { ScheduledTask } from '../../lib/api/types';

export function tzValid(tz: string): boolean {
  if (!tz.trim()) return true; // empty → UTC
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: tz.trim() });
    return true;
  } catch {
    return false;
  }
}

/** Compare two serializations of the form, not the server row. Loading a
 *  destination or a cadence into controls may omit extension fields. */
export function taskPatch(before: ScheduledTaskInput, next: ScheduledTaskInput): Partial<ScheduledTaskInput> {
  return Object.fromEntries(Object.entries(next).filter(([k, v]) =>
    JSON.stringify(v) !== JSON.stringify(before[k as keyof ScheduledTaskInput])));
}

/** Don't combine a new prompt with another editor's provider (e.g. shell),
 *  or deliver to an unseen destination. Ignore run progress and timestamps. */
export function taskDefinition(task: ScheduledTask): string {
  return JSON.stringify([task.kind, task.prompt, task.skill, task.provider, task.model, task.cwd, task.schedule,
    task.timezone, task.workflow_id, task.destination, task.enabled, task.sandbox, task.max_retries,
    task.notify_on_change, task.keep_background_jobs], (_k, v: unknown) => {
    if (!v || typeof v !== 'object' || Array.isArray(v)) return v;
    return Object.fromEntries(Object.entries(v).sort(([a], [b]) => a.localeCompare(b)));
  });
}
