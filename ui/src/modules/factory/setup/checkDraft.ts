// A standing check while it is being typed. It belongs to the flow's edit,
// not to the Checks tab: it survives a tab change, counts as unsaved, and
// goes in with Save. Without a component, so node:test covers it.
import type { FlowCheckKind, FlowCheckMethod, FlowCheckPriority, FlowCheckRequest, FlowPresetCheck } from '../../../lib/api/types';
import { safeJsonParse } from '../../../lib/safeJson.ts';
import { sameValue } from '../flowFields.ts';
import { presetCheckProblem } from '../flows/flowModel.ts';

export interface CheckDraft {
  title: string;
  detail: string;
  kind: FlowCheckKind;
  priority: FlowCheckPriority;
  command: string;
  how: string;
  expect: string;
  metricName: string;
  target: string;
  unit: string;
  direction: 'lower' | 'higher';
  method: FlowCheckMethod | '';
  requests: string;
}
/** The open form: a new check (`at` null) or the one at that place in the list. */
export interface CheckForm {
  at: number | null;
  d: CheckDraft;
}

export const usesCommand = (k: FlowCheckKind): boolean => k === 'command' || k === 'api' || k === 'metric';

export const draftOf = (c: FlowPresetCheck | null | undefined): CheckDraft => ({
  title: c?.title ?? '', detail: c?.detail ?? '', kind: c?.kind ?? 'command', priority: c?.priority ?? 'medium', command: c?.command ?? '', how: c?.how ?? '', expect: c?.expect ?? '',
  metricName: c?.metric?.name ?? '', target: c?.metric ? String(c.metric.target) : '', unit: c?.metric?.unit ?? '', direction: c?.metric?.direction ?? 'lower',
  method: c?.method ?? '', requests: c?.requests?.length ? JSON.stringify(c.requests, null, 2) : '',
});

function requestsOf(d: CheckDraft): FlowCheckRequest[] | null {
  if (d.kind !== 'api' || !d.requests.trim()) return [];
  const v = safeJsonParse<unknown>(d.requests, null);
  return Array.isArray(v) && v.every((r) => r && typeof r === 'object' && typeof (r as FlowCheckRequest).url === 'string' && typeof (r as FlowCheckRequest).name === 'string') ? (v as FlowCheckRequest[]) : null;
}
function built(d: CheckDraft, before: FlowPresetCheck | null): FlowPresetCheck {
  return {
    ...before,
    title: d.title.trim(),
    detail: d.detail.trim(),
    kind: d.kind,
    priority: d.priority,
    command: usesCommand(d.kind) ? d.command.trim() || null : null,
    how: d.how.trim(),
    expect: d.expect.trim(),
    metric: d.kind === 'metric' ? { ...(before?.metric ?? { baseline: null, best: null }), name: d.metricName.trim(), target: d.target.trim() ? Number(d.target) : NaN, unit: d.unit.trim(), direction: d.direction } : null,
    requests: requestsOf(d) ?? [],
    method: d.method || null,
  };
}

/** Why the form can't become a check, or null. */
export function checkFormProblem(form: CheckForm | null): string | null {
  if (!form) return null;
  if (requestsOf(form.d) === null) return 'The requests must be a JSON list, each with a name and a url.';
  return presetCheckProblem(built(form.d, null));
}

/** The form holds something that Save must not lose. An open form nobody typed in does not. */
export function checkFormPending(form: CheckForm | null, checks: readonly FlowPresetCheck[]): boolean {
  if (!form) return false;
  if (form.at !== null) return !sameValue(form.d, draftOf(checks[form.at]));
  const d = form.d;
  return [d.title, d.detail, d.command, d.how, d.expect, d.metricName, d.target, d.unit, d.requests].some((v) => v.trim());
}

/** The checks with the form's one added, or put in place of the one it edits. */
export function withCheck(checks: readonly FlowPresetCheck[], form: CheckForm): FlowPresetCheck[] {
  const { at, d } = form;
  const c = built(d, at === null ? null : (checks[at] ?? null));
  return at === null ? [...checks, c] : checks.map((x, i) => (i === at ? c : x));
}
