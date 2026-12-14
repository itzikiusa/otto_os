import type { ReviewTask, ReviewTaskUpdate } from '../../../lib/api/types';

export const taskPath = (base: string, scan: string, fingerprint: string) =>
  `${base}/scans/${encodeURIComponent(scan)}/review-task?fingerprint=${encodeURIComponent(fingerprint)}`;

export function localMinute(iso?: string | null): string {
  if (!iso) return '';
  const t = new Date(iso);
  return new Date(t.getTime() - t.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export function activeSnooze(task: ReviewTask | null, now: number) {
  const end = task?.snoozed_until;
  return end && Date.parse(end) > now ? end : null;
}

export function taskDraft(task: ReviewTask | null, username: string, now = Date.now()) {
  return {
    assignee: task?.assignee ?? username, due: localMinute(task?.due_at),
    snooze: localMinute(activeSnooze(task, now)), reason: task?.reason ?? '',
  };
}

// Preserve seconds and the original offset for an untouched value, including
// the repeated hour at the end of daylight saving. Reject nonexistent minutes.
function asTime(value: string, old?: string | null) {
  if (!value) return null;
  if (old && value === localMinute(old)) return old;
  const date = new Date(value);
  if (!Number.isFinite(date.getTime()) || localMinute(date.toISOString()) !== value) return undefined;
  return date.toISOString();
}

export function taskUpdate(
  draft: ReturnType<typeof taskDraft>, old: ReviewTask | null, now: number,
): ReviewTaskUpdate | string {
  const assignee = draft.assignee.trim();
  if (!assignee) return 'Enter the reviewer’s Otto username.';
  const reason = draft.reason.trim();
  if (new TextEncoder().encode(reason).length > 800) return 'Shorten the handoff note to 800 bytes or fewer.';
  const due = asTime(draft.due, old?.due_at);
  const entered = asTime(draft.snooze, old?.snoozed_until);
  // An existing snooze can expire while a reviewer is editing the handoff.
  // Only retire that exact saved value. Still reject a newly entered past time.
  const snooze = entered && entered === old?.snoozed_until ? activeSnooze(old, now) : entered;
  if (due === undefined || snooze === undefined) return 'Choose a valid time in your local time zone.';
  if (snooze && !due) return 'Add a due date before snoozing a reminder.';
  if (snooze && due && Date.parse(snooze) <= Math.max(now, Date.parse(due))) {
    return 'Snooze until a future time after the due date.';
  }
  return { expected_id: old?.id ?? null, assignee, due_at: due, snoozed_until: snooze, reason };
}
