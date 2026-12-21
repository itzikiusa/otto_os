import { getCollator, getDateTimeFormat } from '../../lib/intlCache.ts';
import type { ScheduledTaskInput } from '../../lib/api/scheduledTasks';
import type { ScheduledTask } from '../../lib/api/types';

let taskKeyCollator: Intl.Collator | null | undefined;
function compareTaskKeys(a: string, b: string): number {
  if (taskKeyCollator === undefined) {
    taskKeyCollator = typeof Intl !== 'undefined' && typeof Intl.Collator === 'function' ? getCollator() : null;
  }
  return taskKeyCollator ? taskKeyCollator.compare(a, b) : a.localeCompare(b);
}
const tzValidCache = new Map<string, boolean>();
const TZ_VALID_CACHE_MAX = 64;

export function tzValid(tz: string): boolean {
  const trimmed = tz.trim();
  if (!trimmed) return true; // empty → UTC
  const cached = tzValidCache.get(trimmed);
  if (cached !== undefined) return cached;
  let ok = false;
  try {
    getDateTimeFormat('en-US', { timeZone: trimmed });
    ok = true;
  } catch {
    ok = false;
  }
  if (tzValidCache.size >= TZ_VALID_CACHE_MAX) tzValidCache.clear();
  tzValidCache.set(trimmed, ok);
  return ok;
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
    task.notify_on_change, task.keep_background_jobs, task.created_by, task.pending_owner_id], (_k, v: unknown) => {
    if (!v || typeof v !== 'object' || Array.isArray(v)) return v;
    return Object.fromEntries(Object.entries(v).sort(([a], [b]) => compareTaskKeys(a, b)));
  });
}
