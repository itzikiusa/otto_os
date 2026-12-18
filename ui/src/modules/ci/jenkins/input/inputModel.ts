import { safeJsonParse } from '../../../../lib/safeJson.ts';
// Input steps (approvals), design ci-redesign §5: the pure part of the
// approval dialog — the form's first values, what is sent, the production
// gate — and its kept drafts. A half-filled form survives looking away, a
// reload and a restart (localStorage, per controller / build / step); it is
// cleared when the answer is sent or the person cancels.
import type { JenkinsInputParam, JenkinsInputStep } from '../../../../lib/api/types/jenkins.ts';
import { lsGet, lsSet } from '../../../../lib/storage.ts';

export type InputValue = string | boolean | string[];
export type InputValues = Record<string, InputValue>;

/** Kinds the dialog fills; anything else sends the person to Jenkins. */
export const FILLABLE = new Set(['string', 'text', 'boolean', 'choice', 'password', 'multi_select', 'radio']);

const truthy = (v: unknown) => v === true || v === 'true';

function first(p: JenkinsInputParam): InputValue {
  const d = p.default;
  switch (p.kind) {
    case 'boolean':
      return truthy(d);
    case 'multi_select':
      if (Array.isArray(d)) return d.map(String);
      return typeof d === 'string' && d ? d.split(',').map((s) => s.trim()) : [];
    case 'choice':
      return d === undefined || d === null ? (p.choices?.[0] ?? '') : String(d);
    case 'password':
      return '';
    case 'radio':
      // No default: nothing picked, as in Jenkins' form.
      return typeof d === 'string' ? d : '';
    default:
      return d === undefined || d === null ? '' : String(d);
  }
}

const sameShape = (a: InputValue, b: unknown) =>
  Array.isArray(a) ? Array.isArray(b) : typeof a === typeof b;

/** The form's values: each field's default, then the kept draft (a draft
 *  value for a field the step no longer has, or of another shape, is dropped;
 *  a password is never kept). */
export function initialValues(params: JenkinsInputParam[], draft?: InputValues | null): InputValues {
  const out: InputValues = {};
  for (const p of params) {
    if (!FILLABLE.has(p.kind)) continue;
    const base = first(p);
    const kept = draft?.[p.name];
    out[p.name] = p.kind !== 'password' && kept !== undefined && sameShape(base, kept) ? kept : base;
  }
  return out;
}

/** What is sent: every fillable field; an empty password is left out (the
 *  daemon sends the step's own default). */
export function payload(params: JenkinsInputParam[], values: InputValues): InputValues {
  const out: InputValues = {};
  for (const p of params) {
    const v = values[p.name];
    if (!FILLABLE.has(p.kind) || v === undefined || (p.kind === 'password' && v === '')) continue;
    out[p.name] = v;
  }
  return out;
}

/** A production step needs the job's name typed; any other one is ready. */
export function typedOk(step: Pick<JenkinsInputStep, 'production'>, typed: string, expected: string): boolean {
  return !step.production || typed.trim() === expected;
}

// ---- kept drafts ----

const KEY = 'otto.ci.inputDrafts.v1';
const MAX_AGE_MS = 7 * 24 * 3600 * 1000;
const MAX_DRAFTS = 50;

interface Kept {
  values: InputValues;
  at: number;
}

let cache: Record<string, Kept> | null = null;

function all(): Record<string, Kept> {
  if (cache) return cache;
  let saved: unknown = null;
  try {
    saved = safeJsonParse<typeof saved>(lsGet(KEY), null);
  } catch {
    saved = null;
  }
  const now = Date.now();
  cache = {};
  if (saved && typeof saved === 'object') {
    for (const [k, v] of Object.entries(saved as Record<string, Kept>)) {
      if (v && typeof v.at === 'number' && now - v.at < MAX_AGE_MS && v.values && typeof v.values === 'object') {
        cache[k] = v;
      }
    }
  }
  return cache;
}

function persist(): void {
  const entries = Object.entries(all())
    .sort((a, b) => b[1].at - a[1].at)
    .slice(0, MAX_DRAFTS);
  cache = Object.fromEntries(entries);
  lsSet(KEY, JSON.stringify(cache));
}

/** One step of one build on one controller. */
export function draftKey(controllerId: string, job: string, number: number, inputId: string): string {
  return JSON.stringify([controllerId, job, number, inputId]);
}

export function loadDraft(key: string): InputValues | null {
  return all()[key]?.values ?? null;
}

/** Keep the form as it is now (passwords never). */
export function saveDraft(key: string, params: JenkinsInputParam[], values: InputValues): void {
  const kept: InputValues = {};
  for (const p of params) if (p.kind !== 'password' && values[p.name] !== undefined) kept[p.name] = values[p.name];
  all()[key] = { values: kept, at: Date.now() };
  persist();
}

/** Sent or cancelled: forget it. */
export function clearDraft(key: string): void {
  if (!(key in all())) return;
  delete all()[key];
  persist();
}

/** Tests: forget the in-memory copy (the next read goes to storage). */
export function resetInputDraftCacheForTests(): void {
  cache = null;
}
