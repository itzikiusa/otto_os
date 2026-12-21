// Workflow recording (backlog X3): the allowlist of NAMED semantic actions a
// person's opt-in recording may hold. Only typed identifiers cross into a
// recording — never keystrokes, typed text, request bodies, build parameters,
// URLs, titles, log lines or errors. Anything not on this list is dropped at
// the door, so a source cannot widen what a recording keeps.

import { safeJsonParseObject } from '../../../lib/safeJson.ts';
/** A module visit. Incidental: shown in review, removed from the draft. */
export type NavigateAction = { kind: 'navigate'; module: string };
/** A Jenkins build opened in the CI console (controller id, job, number). */
export type BuildOpenAction = { kind: 'build.open'; controller: string; job: string; number: number };
/** Outward effects Otto already sent with a receipt (lib/receipts). */
export type BuildQueueAction = { kind: 'build.queue'; controller: string; job: string };
export type WorkflowStartAction = { kind: 'workflow.start'; workflow: string };
export type JiraCommentAction = { kind: 'jira.comment'; issue: string };
export type PrReviewAction = { kind: 'pr.review'; verdict: 'approve' | 'decline' | 'changes'; repo: string; number: number };

export type ApiReadAction = { kind: 'api.read'; request: string };

export type ActionBody =
  | NavigateAction | ApiReadAction | BuildOpenAction | BuildQueueAction | WorkflowStartAction | JiraCommentAction | PrReviewAction;
export type RecordedAction = ActionBody & { at: number };
export type ActionKind = ActionBody['kind'];

export const ACTION_KINDS: readonly ActionKind[] = ['navigate', 'api.read', 'build.open', 'build.queue', 'workflow.start', 'jira.comment', 'pr.review'];

/** What the opt-in explains, in the order shown. */
export const ALLOWLIST: readonly { kind: ActionKind; label: string }[] = [
  { kind: 'api.read', label: 'Sending a saved GET request (request ID only, without edits or response)' },
  { kind: 'build.open', label: 'Opening a Jenkins build (controller, job and build number)' },
  { kind: 'build.queue', label: 'Queueing a Jenkins build — recorded, never repeated without approval' },
  { kind: 'workflow.start', label: 'Starting a workflow run — recorded, never repeated without approval' },
  { kind: 'jira.comment', label: 'Posting a Jira comment (the issue key only, never the text)' },
  { kind: 'pr.review', label: 'Approving, closing or requesting changes on a PR (repository and number)' },
  { kind: 'navigate', label: 'Which Otto page you moved to (removed from the draft)' },
];

/** Outward effects: a replay stops for a person's approval before each. */
export const OUTWARD: ReadonlySet<ActionKind> = new Set(['build.queue', 'workflow.start', 'jira.comment', 'pr.review']);

export const MAX_ACTIONS = 200;

const ID = /^[\w-]{1,160}$/;
const MODULE = /^[a-z][a-z0-9-]{0,23}$/;
const ISSUE = /^[A-Za-z]\w*-\d+$/;
const id = (v: unknown): v is string => typeof v === 'string' && ID.test(v);
const positive = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v > 0;
/** A Jenkins job path: folders separated by '/', no URL parts or dot segments. */
export function jobName(v: unknown): v is string {
  return typeof v === 'string' && v.length <= 400 && !!v.trim() &&
    !/[:?#@\\\x00-\x1f]|^\/|\/\/|\/$|(?:^|\/)\.{1,2}(?:\/|$)/.test(v);
}

/** The allowlisted, sanitized form of `value`, or null. Extra fields are dropped. */
export function actionOf(value: unknown): RecordedAction | null {
  if (!value || typeof value !== 'object') return null;
  const r = value as Record<string, unknown>;
  const at = positive(r.at) ? r.at : null;
  if (!at) return null;
  switch (r.kind) {
    case 'api.read':
      return id(r.request) ? { kind: 'api.read', request: r.request, at } : null;
    case 'navigate':
      return typeof r.module === 'string' && MODULE.test(r.module) ? { kind: 'navigate', module: r.module, at } : null;
    case 'build.open':
      return id(r.controller) && jobName(r.job) && positive(r.number)
        ? { kind: 'build.open', controller: r.controller, job: r.job, number: r.number, at } : null;
    case 'build.queue':
      return id(r.controller) && jobName(r.job) ? { kind: 'build.queue', controller: r.controller, job: r.job, at } : null;
    case 'workflow.start':
      return id(r.workflow) ? { kind: 'workflow.start', workflow: r.workflow, at } : null;
    case 'jira.comment':
      return typeof r.issue === 'string' && ISSUE.test(r.issue) ? { kind: 'jira.comment', issue: r.issue, at } : null;
    case 'pr.review':
      return (r.verdict === 'approve' || r.verdict === 'decline' || r.verdict === 'changes') && id(r.repo) && positive(r.number)
        ? { kind: 'pr.review', verdict: r.verdict, repo: r.repo, number: r.number, at } : null;
    default:
      return null;
  }
}

/** A route as a page visit: the module segment only, never an id after it. */
export function navigateOf(parts: readonly string[], at: number): RecordedAction | null {
  const mod = (parts[0] ?? '').split('?')[0];
  return actionOf({ kind: 'navigate', module: mod, at });
}

/** The build the CI console has open (lib/taskTargets `ci` reader). */
export function buildOpenOf(link: { controller?: unknown; job?: unknown; number?: unknown } | null | undefined, at: number): RecordedAction | null {
  if (!link) return null;
  return actionOf({ kind: 'build.open', controller: link.controller, job: link.job, number: link.number, at });
}

/** An action receipt's typed target (lib/receipts/model `Target`). Only a
 *  receipt Otto reserved for a real send is an action; a refused one is not. */
export function receiptActionOf(receipt: { target?: unknown; at?: unknown; state?: unknown } | null | undefined): RecordedAction | null {
  if (!receipt || receipt.state === 'refused' || receipt.state === 'unsent') return null;
  const t = receipt.target as Record<string, unknown> | null | undefined;
  if (!t || typeof t !== 'object') return null;
  const at = receipt.at;
  switch (t.kind) {
    case 'build': return actionOf({ kind: 'build.queue', controller: t.controller, job: t.job, at });
    case 'workflow': return actionOf({ kind: 'workflow.start', workflow: t.workflow, at });
    case 'jira': return actionOf({ kind: 'jira.comment', issue: t.issue, at });
    case 'approve': case 'decline': case 'changes':
      return actionOf({ kind: 'pr.review', verdict: t.kind, repo: t.repo, number: t.number, at });
    default: return null;
  }
}

/** Same action, ignoring when it happened. */
export function sameAction(a: ActionBody, b: ActionBody): boolean {
  const strip = (x: ActionBody) => JSON.stringify({ ...x, at: undefined });
  return strip(a) === strip(b);
}

/** Append `next` unless it repeats the last action (a re-render, a reselect)
 *  or the recording is full. Returns the same array when nothing changed. */
export function appendAction(list: readonly RecordedAction[], next: RecordedAction | null): readonly RecordedAction[] {
  if (!next || list.length >= MAX_ACTIONS) return list;
  const last = list.at(-1);
  if (last && sameAction(last, next)) return list;
  return [...list, next];
}

/** Paused stretches are excluded: `windows` are [start, end?] of recording. */
export function within(windows: readonly (readonly [number, number | null])[], at: number): boolean {
  return windows.some(([s, e]) => at >= s && (e === null || at <= e));
}

// --- Local draft persistence --------------------------------------------------

export const DRAFT_VERSION = 1;
export type StoredRecording = { v: typeof DRAFT_VERSION; recordedAt: number; actions: RecordedAction[] };

export function draftKey(user: string, workspace: string): string {
  return 'otto.workflowRecording.v1.' + JSON.stringify([user, workspace]);
}

/** Parse a stored recording; anything unexpected is dropped, never trusted. */
export function storedOf(raw: string | null): StoredRecording | null {
  if (!raw) return null;
  const r = safeJsonParseObject<Record<string, unknown>>(raw, {});
  if (Object.keys(r).length === 0) return null;
  if (r.v !== DRAFT_VERSION || !positive(r.recordedAt) || !Array.isArray(r.actions)) return null;
  const actions = r.actions.slice(0, MAX_ACTIONS).map(actionOf).filter((a): a is RecordedAction => !!a);
  return actions.length ? { v: DRAFT_VERSION, recordedAt: r.recordedAt, actions } : null;
}

export function describeAction(a: ActionBody): string {
  switch (a.kind) {
    case 'api.read': return 'Read saved request ' + a.request;
    case 'navigate': return 'Opened ' + a.module;
    case 'build.open': return 'Opened build #' + a.number + ' of ' + a.job;
    case 'build.queue': return 'Queued a build of ' + a.job;
    case 'workflow.start': return 'Started workflow ' + a.workflow;
    case 'jira.comment': return 'Commented on ' + a.issue;
    case 'pr.review': return ({ approve: 'Approved', decline: 'Closed', changes: 'Requested changes on' })[a.verdict] + ' PR #' + a.number;
  }
}
