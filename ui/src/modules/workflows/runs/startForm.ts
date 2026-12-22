// The start-a-run form (pure; ux.md §7): its fields come from the Start
// step's declared `inputs`, else the run-input keys the chat trigger fills
// (pr, jira_ticket, pr_branch, base, goals, msg). Empty optional fields are
// left out, goals become a list and the message is also the prompt — the
// same keys a chat message with the same values gives the run. JSON is the
// escape hatch: keys without a field live there only.
import { findPlaceholder } from '../runInput.ts';
import { safeJsonParse, safeJsonParseResult } from '../../../lib/safeJson.ts';

type Input = Record<string, unknown>;

export interface StartField {
  key: string;
  label: string;
  required?: boolean;
  multiline?: boolean;
  hint?: string;
  /** One value per line → a list (goals). */
  lines?: boolean;
  placeholder?: string;
}

/** The run-input keys the exported workflows use, in the chat message's order. */
export const DEFAULT_FIELDS: readonly StartField[] = [
  { key: 'pr', label: 'Pull request', placeholder: '#412, a link, or repo #412' },
  { key: 'jira_ticket', label: 'Jira ticket', placeholder: 'PROJ-123' },
  { key: 'pr_branch', label: 'Branch', placeholder: 'The PR’s source branch' },
  { key: 'base', label: 'Base branch', placeholder: 'main' },
  { key: 'goals', label: 'Goals', multiline: true, lines: true, hint: 'one per line' },
  { key: 'msg', label: 'Message to the agents', multiline: true, placeholder: 'Anything the agents should know' },
];

const KEY = /^[a-z][a-z0-9_]{0,63}$/;

/** The form's fields for a Start step's params: its declared inputs, else the
 *  defaults (+ "Working folder" when the Start step fixes one). */
export function startFields(trigger: unknown): StartField[] {
  const p = (trigger && typeof trigger === 'object' ? trigger : {}) as Input;
  const declared = Array.isArray(p.inputs)
    ? (p.inputs as Input[]).filter((f) => typeof f?.key === 'string' && KEY.test(f.key as string))
    : [];
  if (declared.length) {
    const unique = new Map<string, StartField>();
    for (const f of declared) {
      const key = f.key as string;
      // Result routing belongs exclusively to the destination picker.
      if (EXTERNAL_ROUTING_KEYS.some(k => k === key)) continue;
      const prior = unique.get(key);
      if (prior) {
        if (f.required === true) prior.required = true;
        continue;
      }
      unique.set(key, {
        key,
        label: typeof f.label === 'string' && f.label.trim() ? f.label.trim() : key,
        ...(f.required === true ? { required: true } : {}),
        ...(f.multiline === true ? { multiline: true } : {}),
        // Goals are a list everywhere (the chat message sends one).
        ...(key === 'goals' ? { lines: true } : {}),
        ...(typeof f.hint === 'string' && f.hint.trim() ? { hint: f.hint.trim() } : {}),
      });
    }
    return [...unique.values()];
  }
  const fields = [...DEFAULT_FIELDS];
  const wd = typeof p.working_directory === 'string' ? p.working_directory.trim() : '';
  if (wd) fields.push({ key: 'working_directory', label: 'Working folder', placeholder: wd });
  return fields;
}

/** Where a chat-started run reported: offered (never preselected) on Run again. */
export interface ChatOrigin {
  channel: string;
  chat: string;
  thread?: string;
}

export const EXTERNAL_ROUTING_KEYS = [
  'result_channel',
  'result_chat',
  'result_thread',
  'result_webhook',
  'chat_updates',
] as const;

/** Strip external result-routing keys from an input/extra map when "Only this page" is selected. */
export function stripExternalRouting(obj: Input): Input {
  const next = { ...obj };
  for (const k of EXTERNAL_ROUTING_KEYS) delete next[k];
  return next;
}

/** Keys a run's own start wrote (who, where, the raw message) or its result
 *  routing: dropped when its inputs are reused, so Run again posts to this
 *  page unless the person picks the thread. */
const START_ONLY = new Set([
  'trigger', 'origin_workspace_id', 'origin_user_name', 'origin_channel_name', 'origin_permalink',
  'channel', 'chat', 'thread', 'user', 'name', 'raw',
  ...EXTERNAL_ROUTING_KEYS, 'attachments',
]);

export function chatOrigin(input: unknown): ChatOrigin | null {
  const o = (input && typeof input === 'object' ? input : {}) as Input;
  const s = (k: string): string => (typeof o[k] === 'string' ? (o[k] as string).trim() : '');
  const chat = s('result_chat') || s('chat');
  const channel = s('result_channel') || s('channel');
  if (!chat || (channel !== 'slack' && channel !== 'telegram')) return null;
  const thread = s('result_chat') ? s('result_thread') : s('thread');
  return { channel, chat, ...(thread ? { thread } : {}) };
}

export interface TypedFieldEntry {
  raw: unknown;
  text: string;
}

export interface FormState {
  values: Record<string, string>;
  /** Keys without a field (JSON only). */
  extra: Input;
  /** Preserved non-string JSON values for configured fields (numbers, booleans, objects/arrays). */
  typed?: Record<string, TypedFieldEntry>;
}

function split(fields: readonly StartField[], input: Input, drop: (k: string) => boolean): FormState {
  const values: Record<string, string> = {};
  const extra: Input = {};
  const typed: Record<string, TypedFieldEntry> = {};
  const byKey = new Map(fields.map((f) => [f.key, f]));
  for (const [k, v] of Object.entries(input)) {
    if (drop(k) || v === null || v === undefined) continue;
    const field = byKey.get(k);
    if (!field) {
      extra[k] = v;
    } else if (field.lines) {
      values[k] = Array.isArray(v) ? v.map(String).join('\n') : String(v);
    } else if (typeof v === 'string') {
      values[k] = v;
    } else {
      const text = typeof v === 'object' ? JSON.stringify(v) : String(v);
      values[k] = text;
      // A JSON copy, not structuredClone: `v` can be a Svelte state proxy.
      typed[k] = { raw: typeof v === 'object' ? safeJsonParse<unknown>(text, v) : v, text };
    }
  }
  // The message doubles as the prompt: the prompt is not a key of its own.
  if (byKey.has('msg') && typeof extra.prompt === 'string') {
    if (!values.msg) values.msg = extra.prompt;
    if (values.msg === extra.prompt) delete extra.prompt;
  }
  return Object.keys(typed).length ? { values, extra, typed } : { values, extra };
}

/** "Run again with these inputs": an earlier run's input on this form. */
export function prefill(fields: readonly StartField[], input: unknown): FormState {
  const o = input && typeof input === 'object' && !Array.isArray(input) ? (input as Input) : {};
  // A manual workflow can declare a business field called "name". Only
  // chat-originated runs populate it with a sender or workflow identity.
  const manualName = !o.trigger && !o.chat && fields.some(f => f.key === 'name');
  return split(fields, o, k => START_ONLY.has(k) && !(manualName && k === 'name'));
}

/** The JSON field edited: every key it holds, sorted into fields and extra. */
export function fromJson(fields: readonly StartField[], text: string): FormState | { error: string } {
  const t = text.trim();
  if (!t) return { values: {}, extra: {} };
  const res = safeJsonParseResult<unknown>(t);
  if (!res.ok) {
    return { error: `The input isn’t valid JSON (${res.error instanceof Error ? res.error.message : 'parse error'}).` };
  }
  const parsed = res.value;
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return { error: 'The input must be a JSON object: { "key": value, … }.' };
  return split(fields, parsed as Input, () => false);
}

function resolveTypedValue(raw: string, entry: TypedFieldEntry): unknown {
  // Parse the text, not structuredClone(raw): the form is deep $state, so
  // `raw` is a proxy the browser refuses to clone.
  if (raw === entry.text.trim()) return typeof entry.raw === 'object' ? safeJsonParse<unknown>(entry.text, entry.raw) : entry.raw;
  if (typeof entry.raw === 'boolean') {
    if (raw === 'true') return true;
    if (raw === 'false') return false;
  } else if (typeof entry.raw === 'number') {
    if (/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/.test(raw)) {
      const n = Number(raw);
      if (Number.isFinite(n)) return n;
    }
  } else if (typeof entry.raw === 'object' && entry.raw !== null) {
    const res = safeJsonParseResult<unknown>(raw);
    if (res.ok && Array.isArray(entry.raw) === Array.isArray(res.value) && typeof res.value === 'object' && res.value !== null) {
      return res.value;
    }
  }
  return raw;
}

/** Declared keys can also be inherited object members, e.g. constructor. */
export function fieldValue(state: FormState, key: string): string {
  const value = state.values[key];
  return typeof value === 'string' ? value : '';
}

/** The run input: extra keys, then the filled fields (empty ones left out),
 *  then where the result goes. External routing keys are always stripped when
 *  `sendTo` is null ("Only this page"). */
export function buildInput(fields: readonly StartField[], state: FormState, sendTo: ChatOrigin | null = null): Input {
  const out = stripExternalRouting(state.extra);
  for (const f of fields) {
    if (EXTERNAL_ROUTING_KEYS.some(k => k === f.key)) continue;
    const raw = fieldValue(state, f.key).trim();
    if (!raw) {
      delete out[f.key];
      continue;
    }
    if (f.lines) {
      out[f.key] = raw.split('\n').map((l) => l.trim()).filter(Boolean);
    } else {
      const entry = state.typed && Object.hasOwn(state.typed, f.key) ? state.typed[f.key] : undefined;
      out[f.key] = entry ? resolveTypedValue(raw, entry) : raw;
    }
  }
  if (typeof out.msg === 'string' && !('prompt' in out)) out.prompt = out.msg;
  if (sendTo) {
    out.result_channel = sendTo.channel;
    out.result_chat = sendTo.chat;
    if (sendTo.thread) out.result_thread = sendTo.thread;
  }
  return out;
}

/** Why Run can't start yet: a required field left empty, or a template value. */
export function startProblem(fields: readonly StartField[], state: FormState, input: Input): string | null {
  const missing = fields.filter((f) => f.required && !fieldValue(state, f.key).trim()).map((f) => f.label);
  if (missing.length) return `Fill in ${missing.join(', ')}.`;
  const slot = findPlaceholder(input);
  return slot ? `Replace the placeholder in “${slot}” with a real value, or remove it.` : null;
}
