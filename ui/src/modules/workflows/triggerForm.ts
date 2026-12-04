import type { TriggerKind, WorkflowTrigger } from '../../lib/api/types';
import { runAtLocal } from '../../lib/cadence.ts';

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
    eventKind: 'review_changed', filter: '{}', chatChannel: 'slack', chatId: '', chatThread: '', chatMentionOnly: false,
    /** '' = one live message plus each step's file (the default); 'per_step' = as before. */
    chatUpdates: '',
    resultChannel: '', resultChat: '', resultThread: '', resultWebhook: '' };
}
export type TriggerForm = ReturnType<typeof defaultTriggerForm>;

export function formFromTrigger(trigger: WorkflowTrigger): TriggerForm {
  const spec = trigger.spec as Record<string, unknown>;
  const form = defaultTriggerForm();
  const fields = { cadence: 'cadence', atTime: 'at', timezone: 'timezone', cron: 'expr', prompt: 'prompt',
    eventKind: 'event_kind', chatChannel: 'channel', chatId: 'chat', chatThread: 'thread', chatUpdates: 'chat_updates',
    resultChannel: 'result_channel', resultChat: 'result_chat', resultThread: 'result_thread', resultWebhook: 'result_webhook' } as const;
  for (const [field, key] of Object.entries(fields)) if (typeof spec[key] === 'string') {
    (form as unknown as Record<string, unknown>)[field] = spec[key];
  }
  form.kind = trigger.kind;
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
  if (form.kind === 'schedule') {
    Object.assign(spec, { cadence: form.cadence, timezone: form.timezone.trim() || 'UTC', enabled: true, prompt: form.prompt });
    if (form.cadence === 'interval') spec.every_min = form.everyMin;
    else if (form.cadence === 'cron') spec.expr = form.cron.trim();
    else if (form.cadence === 'once') spec.run_at = form.runAt;
    else { spec.at = form.atTime; if (form.cadence === 'weekly') spec.weekday = form.weekday; }
  } else if (form.kind === 'event') {
    const filter: unknown = JSON.parse(form.filter || '{}');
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
  if (form.kind === 'schedule') {
    if (form.cadence === 'cron') {
      const parts = form.cron.trim().split(/\s+/).filter(Boolean);
      if (parts.length !== 5) {
        errors.cron = 'Enter 5 space-separated cron fields (minute hour day month weekday).';
      }
    } else if (form.cadence === 'interval') {
      if (!Number.isFinite(form.everyMin) || form.everyMin < 5 || form.everyMin > 10080) {
        errors.everyMin = 'Interval must be between 5 and 10,080 minutes.';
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
    try {
      const parsed: unknown = JSON.parse(form.filter || '{}');
      const known = EVENT_FIELDS[form.eventKind] ?? [];
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        errors.filter = 'Event filter must be a JSON object of field/value pairs.';
      } else {
        const bad = Object.keys(parsed).find((k) => !known.includes(k));
        if (bad) errors.filter = `“${bad}” isn’t a field of this event. Use ${known.join(', ')}.`;
      }
    } catch (e) {
      errors.filter = e instanceof Error ? e.message : 'Event filter must be valid JSON.';
    }
  }
  return errors;
}

export interface TriggerDraftSnapshot {
  adding: boolean;
  editingId: string | null;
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
