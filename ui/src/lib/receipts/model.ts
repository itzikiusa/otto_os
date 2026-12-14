// Only typed identifiers cross the persistence boundary. Never store submitted
// bodies, build parameters, provider URLs, titles, or raw responses / errors.
export type Target =
  | { kind: 'jira'; account: string; issue: string; story: string }
  | { kind: 'build'; controller: string; job: string }
  | { kind: 'approve' | 'decline' | 'changes'; repo: string; number: number }
  | { kind: 'workflow'; workflow: string };

export type State = 'pending' | 'unknown' | 'accepted' | 'refused' | 'verified' | 'unsent';
export type Receipt = { id: string; target: Target; at: number; state: State; changed: number; run?: string; queue?: number };

export const verbs = {
  jira: 'Post Jira comment', build: 'Queue Jenkins build', approve: 'Approve PR', decline: 'Close PR',
  changes: 'Request changes', workflow: 'Start workflow',
};
export const outcomes: Record<State, string> = {
  pending: 'Awaiting confirmation', unknown: 'Outcome unknown', accepted: 'Accepted', refused: 'Rejected',
  verified: 'You verified delivery', unsent: 'You verified it was not sent',
};
export const unsettled = (r: Receipt) => r.state === 'pending' || r.state === 'unknown';
const validId = (v: unknown): v is string => typeof v === 'string' && /^[\w-]{1,160}$/.test(v);
const number = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v > 0;

export function targetOf(value: unknown): Target | null {
  if (!value || typeof value !== 'object') return null;
  const r = value as Record<string, unknown>;
  const kind = r.kind;
  switch (kind) {
    case 'jira':
      return validId(r.story) && validId(r.account) && typeof r.issue === 'string' && /^[a-zA-Z]\w*-\d+$/.test(r.issue)
        ? { kind, story: r.story, account: r.account, issue: r.issue } : null;
    case 'workflow':
      return validId(r.workflow) ? { kind, workflow: r.workflow } : null;
    case 'build':
      return validId(r.controller) && typeof r.job === 'string' && !!r.job.trim() &&
        !/[:?#@\\\x00-\x1f]|^\/|\/\/|(?:^|\/)\.{1,2}(?:\/|$)/.test(r.job)
        ? { kind, controller: r.controller, job: r.job } : null;
    case 'approve': case 'decline': case 'changes':
      return validId(r.repo) && number(r.number) ? { kind, repo: r.repo, number: r.number } : null;
    default: return null;
  }
}

export function receiptOf(value: unknown): Receipt | null {
  if (!value || typeof value !== 'object') return null;
  const r = value as Record<string, unknown>;
  const target = targetOf(r.target);
  if (!target || !validId(r.id) || !number(r.at) || !number(r.changed) ||
      typeof r.state !== 'string' || !Object.hasOwn(outcomes, r.state)) return null;
  return { id: r.id, target, state: r.state as State, at: r.at, changed: r.changed,
    ...reference(target, { id: r.run, queue_id: r.queue }) };
}

export function reference(t: Target, result: unknown) {
  const r = result as { id?: unknown; queue_id?: unknown } | null;
  if (t.kind === 'workflow' && validId(r?.id)) return { run: r.id };
  if (t.kind === 'build' && number(r?.queue_id)) return { queue: r.queue_id };
  return {};
}

// Do not compare free text to guess whether a write arrived. A second draft
// on the same destination waits for the first uncertain delivery to settle.
export function destination(t: Target): string {
  switch (t.kind) {
    case 'jira': return JSON.stringify([t.kind, t.account, t.issue]);
    case 'workflow': return JSON.stringify([t.kind, t.workflow]);
    case 'build': return JSON.stringify([t.kind, t.controller, t.job]);
    default: return JSON.stringify(['review', t.repo, t.number]);
  }
}

export function describe(r: Receipt) {
  const t = r.target;
  switch (t.kind) {
    case 'jira': return t.issue;
    case 'workflow': return 'Workflow ' + t.workflow + (r.run ? ' · Run ' + r.run : '');
    case 'build': return t.job + (r.queue ? ' · Queue #' + r.queue : '');
    default: return 'PR #' + t.number + ' · ' + t.repo;
  }
}

export function afterFailure(error: unknown) {
  // Transport loss, a timeout or a provider/server error may follow a
  // successful remote write. Only an explicit rejection permits resubmission.
  const code = (error as { status?: number })?.status;
  return code && [400, 401, 403, 404, 405, 413, 422].includes(code) ? 'refused' : 'unknown';
}

export function retain(rows: Receipt[]) {
  let settled = 0;
  return rows.filter(r => unsettled(r) || ++settled <= 50);
}
