import type { TriggerKind, WorkflowTrigger } from '../../lib/api/types';
import { pickerTime } from '../../lib/cadenceFields.ts';
import { runAtLocal } from '../../lib/cadence.ts';
import { safeJsonParseResult } from '../../lib/safeJson.ts';

/** The event kinds a workflow trigger can fire on, with their UI labels. The
 *  ids must equal the daemon's fireable list in
 *  `crates/otto-workflows/src/triggers.rs`; its test
 *  `the_ui_event_kinds_match_the_fireable_list` parses the list below and
 *  fails when the two drift — change both together. (Keep the list's name out
 *  of this comment: the test finds the list by its first mention.) */
export const EVENT_KINDS = [
  ['review_changed', 'Review changed'], ['budget_exceeded', 'Budget exceeded'],
  ['product_changed', 'Product changed'],
  ['improvement_run_finished', 'Improvement finished'], ['insight_ready', 'Insight ready'],
] as const;

/** The payload fields a filter can match, per event kind (the event's
 *  serialized fields in `crates/otto-core/src/event.rs`): a misspelled key
 *  would otherwise save fine and never match. */
export const EVENT_FIELDS: Record<string, readonly string[]> = {
  review_changed: ['status', 'review_id', 'session_id'],
  budget_exceeded: ['direction', 'provider', 'spend_usd', 'cap_usd'],
  product_changed: ['status', 'section', 'story_id'],
  improvement_run_finished: ['status', 'run_id', 'applied', 'pending'],
  insight_ready: ['period', 'session_id'],
};

export function defaultTriggerForm() {
  return { kind: 'schedule' as TriggerKind, cadence: 'interval', everyMin: 60, atTime: '09:00', weekday: 0,
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC', cron: '0 9 * * 1-5', prompt: '',
    /** A one-shot's `run_at` as a local 'YYYY-MM-DDTHH:MM' in the timezone. */
    runAt: '',
    queueIfBusy: false, limitQueue: false, maxQueueMinutes: 60,
    eventKind: 'review_changed', filter: '{}', chatChannel: 'slack', chatId: '', chatThread: '', chatMentionOnly: false,
    /** '' = one live message plus each step's file (the default); 'per_step' = as before. */
    chatUpdates: '',
    resultChannel: '', resultChat: '', resultThread: '', resultWebhook: '' };
}
export type TriggerForm = ReturnType<typeof defaultTriggerForm>;

export function formFromTrigger(trigger: WorkflowTrigger): TriggerForm {
  const spec = trigger.spec as Record<string, unknown>;
  const form = defaultTriggerForm();
  const fields = { cadence: 'cadence', timezone: 'timezone', cron: 'expr', prompt: 'prompt',
    eventKind: 'event_kind', chatChannel: 'channel', chatId: 'chat', chatThread: 'thread', chatUpdates: 'chat_updates',
    resultChannel: 'result_channel', resultChat: 'result_chat', resultThread: 'result_thread', resultWebhook: 'result_webhook' } as const;
  for (const [field, key] of Object.entries(fields)) if (typeof spec[key] === 'string') {
    (form as unknown as Record<string, unknown>)[field] = spec[key];
  }
  form.kind = trigger.kind;
  form.queueIfBusy = spec.queue_if_busy === true;
  form.limitQueue = typeof spec.max_queue_minutes === 'number';
  if (typeof spec.max_queue_minutes === 'number') form.maxQueueMinutes = spec.max_queue_minutes;
  form.atTime = pickerTime(spec.at);
  form.timezone = typeof spec.timezone === 'string' ? spec.timezone : 'UTC';
  form.everyMin = typeof spec.every_min === 'number' ? spec.every_min : 60;
  form.weekday = typeof spec.weekday === 'number' ? spec.weekday : 0;
  form.chatMentionOnly = spec.mention_only === true;
  form.runAt = typeof spec.run_at === 'string' ? runAtLocal(spec.run_at, form.timezone) : '';
  form.filter = JSON.stringify(spec.filter_json ?? {}, null, 2);
  return form;
}

/** Preserve server-owned webhook tokens/cursors and unedited extension fields. */
export function buildTriggerSpec(form: TriggerForm, original: Record<string, unknown> = {}): Record<string, unknown> {
  const spec = { ...original };
  if (form.kind === 'event' || form.kind === 'schedule') {
    if (form.limitQueue || (form.kind === 'event' && form.queueIfBusy)) spec.max_queue_minutes = form.maxQueueMinutes;
    else delete spec.max_queue_minutes;
    if (form.kind === 'event') {
      if (form.queueIfBusy) spec.queue_if_busy = true;
      else delete spec.queue_if_busy;
    }
  }
  if (form.kind === 'schedule') {
    Object.assign(spec, { cadence: form.cadence, timezone: form.timezone.trim() || 'UTC', enabled: true, prompt: form.prompt });
    if (form.cadence === 'interval') spec.every_min = form.everyMin;
    else if (form.cadence === 'cron') spec.expr = form.cron.trim();
    else if (form.cadence === 'once') {
      // The minute picker cannot represent seconds or the second occurrence
      // of an ambiguous time. Changing any schedule key resets a spent once.
      const raw = original.run_at;
      const zone = typeof original.timezone === 'string' && original.timezone || 'UTC';
      const unchanged = original.cadence === 'once' && zone === spec.timezone &&
        typeof raw === 'string' && form.runAt === runAtLocal(raw, zone);
      spec.run_at = unchanged ? raw : form.runAt;
    } else {
      if (original.cadence !== form.cadence || form.atTime !== pickerTime(original.at)) spec.at = form.atTime;
      if (form.cadence === 'weekly') spec.weekday = form.weekday;
    }
    if (original.cadence && spec.timezone === 'UTC') {
      if (!('timezone' in original)) delete spec.timezone;
      else if (original.timezone === '') spec.timezone = '';
    }
  } else if (form.kind === 'event') {
    const res = safeJsonParseResult<unknown>(form.filter || '{}');
    if (!res.ok) throw new Error('Event filter must be a valid JSON object of field/value pairs.');
    const filter = res.value;
    if (!filter || typeof filter !== 'object' || Array.isArray(filter)) throw new Error('Event filter must be a JSON object of field/value pairs.');
    Object.assign(spec, { event_kind: form.eventKind, filter_json: filter });
  } else if (form.kind === 'chat') {
    Object.assign(spec, { channel: form.chatChannel, chat: form.chatId.trim(), thread: form.chatThread.trim(),
      mention_only: form.chatChannel === 'slack' && form.chatMentionOnly });
    if (form.chatUpdates === 'per_step') spec.chat_updates = 'per_step';
    else delete spec.chat_updates;
  }
  Object.assign(spec, { result_channel: form.resultChannel, result_chat: form.resultChat.trim(),
    result_thread: form.resultThread.trim(), result_webhook: form.resultWebhook.trim() });
  return spec;
}

/** What a chat binding fires on, said plainly — a binding needs no keyword,
 *  which is easy to forget once it is configured. A blank thread is "any". */
export function chatBindingHow(spec: Record<string, unknown>): string {
  const where = typeof spec.thread === 'string' && spec.thread.trim() ? 'in that thread' : 'in this chat';
  return spec.mention_only === true
    ? `Any message ${where} that @mentions the bot starts a run.`
    : `Any message ${where} starts a run — no keyword needed.`;
}

export interface TriggerFieldErrors {
  cron?: string;
  timezone?: string;
  atTime?: string;
  everyMin?: string;
  filter?: string;
  runAt?: string;
  maxQueueMinutes?: string;
}

export function isValidIanaTimezone(tz: string): boolean {
  const zone = tz.trim() || 'UTC';
  try {
    Intl.DateTimeFormat(undefined, { timeZone: zone });
    return true;
  } catch {
    return false;
  }
}

/** Local field-level validation for the trigger add/edit form. */
export function validateTriggerForm(form: TriggerForm): TriggerFieldErrors {
  const errors: TriggerFieldErrors = {};
  if ((form.kind === 'schedule' || form.kind === 'event') && (form.limitQueue || (form.kind === 'event' && form.queueIfBusy))
    && (!Number.isInteger(form.maxQueueMinutes) || form.maxQueueMinutes < 1 || form.maxQueueMinutes > 1440)) {
    errors.maxQueueMinutes = 'Enter a whole number of minutes from 1 to 1,440.';
  }
  if (form.kind === 'schedule') {
    if (form.cadence === 'cron') {
      const parts = form.cron.trim().split(/\s+/).filter(Boolean);
      if (parts.length !== 5) {
        errors.cron = 'Enter 5 space-separated cron fields (minute hour day month weekday).';
      }
    } else if (form.cadence === 'interval') {
      if (!Number.isInteger(form.everyMin) || form.everyMin < 5 || form.everyMin > 525_600) {
        errors.everyMin = 'Enter a whole number of minutes from 5 to 525,600.';
      }
    } else if (form.cadence === 'once') {
      if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(form.runAt)) errors.runAt = 'Pick the date and time to run once.';
    } else if (!/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(form.atTime.trim())) {
      errors.atTime = 'Use 24-hour HH:MM format (e.g. 09:00).';
    }
    if (!isValidIanaTimezone(form.timezone)) {
      errors.timezone = 'Enter a valid IANA timezone (e.g. UTC or America/New_York).';
    }
  } else if (form.kind === 'event') {
    const res = safeJsonParseResult<unknown>(form.filter || '{}');
    if (!res.ok) {
      errors.filter = res.error instanceof Error ? res.error.message : 'Event filter must be valid JSON.';
    } else {
      const parsed = res.value;
      const known = EVENT_FIELDS[form.eventKind] ?? [];
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        errors.filter = 'Event filter must be a JSON object of field/value pairs.';
      } else {
        const bad = Object.keys(parsed).find((k) => !known.includes(k));
        if (bad) errors.filter = `“${bad}” isn’t a field of this event. Use ${known.join(', ')}.`;
      }
    }
  }
  return errors;
}

export interface TriggerDraftSnapshot {
  adding: boolean;
  editingId: string | null;
  originalRevision?: number;
  originalSpec: Record<string, unknown>;
  form: TriggerForm;
  baselineSig: string;
}

export function triggerFormSignature(form: TriggerForm): string {
  return JSON.stringify(form);
}

const triggerDrafts = new Map<string, TriggerDraftSnapshot>();

export function getTriggerDraft(workflowId: string): TriggerDraftSnapshot | null {
  return triggerDrafts.get(workflowId) ?? null;
}

export function setTriggerDraft(workflowId: string, draft: TriggerDraftSnapshot | null): void {
  if (!draft || !draft.adding) triggerDrafts.delete(workflowId);
  else triggerDrafts.set(workflowId, draft);
}

export function clearTriggerDraft(workflowId: string): void {
  triggerDrafts.delete(workflowId);
}

// The inspector unmounts on a tab switch. Keep the submission alongside
// its draft so a reopened panel can join it instead of adding a second trigger.
const pendingSaves = new Map<string, Promise<WorkflowTrigger>>();

export function pendingTriggerSave(id: string): Promise<WorkflowTrigger> | undefined {
  return pendingSaves.get(id);
}

export function saveTriggerOnce(id: string, send: () => Promise<WorkflowTrigger>): Promise<WorkflowTrigger> {
  const active = pendingSaves.get(id);
  if (active) return active;
  const result = send().then(t => {
    clearTriggerDraft(id);
    return t;
  }).finally(() => pendingSaves.delete(id));
  pendingSaves.set(id, result);
  return result;
}
