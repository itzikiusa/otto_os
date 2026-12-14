// Recording → editable workflow draft (backlog X4). Pure: the review dialog
// edits a copy, and nothing is saved until a person presses Create.
//  - Incidental navigation is removed (listed, never a step).
//  - Each distinct build opened becomes a run parameter (a second build id can
//    replace the recorded one, in review or on the start-a-run form) and a
//    read-only agent step.
//  - Each outward effect Otto cannot repeat by itself becomes a Human Approval
//    gate and a manual note: a replay stops there, it never sends on its own.
import type { WorkflowGraph, WorkflowNode, WorkflowEdge } from '../../../lib/api/types';
import { OUTWARD, describeAction, type RecordedAction } from './recordingModel.ts';

export type DraftParam = { key: string; label: string; recorded: number; controller: string; job: string };
export type DraftStep =
  | { id: string; kind: 'investigate'; param: string; controller: string; job: string; label: string }
  | { id: string; kind: 'manual'; action: RecordedAction; label: string };
export type Draft = {
  params: DraftParam[];
  steps: DraftStep[];
  removed: RecordedAction[];
  unsupported: string[];
  permissions: string[];
};

/** Per-step choices made in review (all optional). */
export type DraftEdits = {
  name?: string;
  values?: Record<string, string>;
  excluded?: ReadonlySet<string>;
  conditions?: Record<string, string>;
};

const verbOf = (a: RecordedAction): string => {
  switch (a.kind) {
    case 'build.queue': return 'Queue a Jenkins build of ' + a.job;
    case 'workflow.start': return 'Start workflow ' + a.workflow;
    case 'jira.comment': return 'Post a Jira comment on ' + a.issue;
    case 'pr.review': return ({ approve: 'Approve', decline: 'Close', changes: 'Request changes on' })[a.verdict] + ' PR #' + a.number + ' in ' + a.repo;
    default: return describeAction(a);
  }
};
const permissionOf = (a: RecordedAction): string | null => {
  switch (a.kind) {
    case 'build.open': return 'Read Jenkins builds on controller ' + a.controller;
    case 'build.queue': return 'Queue Jenkins builds on controller ' + a.controller + ' — you approve each one';
    case 'workflow.start': return 'Start workflow ' + a.workflow + ' — you approve each one';
    case 'jira.comment': return 'Comment on Jira issue ' + a.issue + ' — you approve each one';
    case 'pr.review': return 'Review PRs in repository ' + a.repo + ' — you approve each one';
    default: return null;
  }
};

export function draftFrom(actions: readonly RecordedAction[]): Draft {
  const params: DraftParam[] = [];
  const steps: DraftStep[] = [];
  const removed: RecordedAction[] = [];
  const unsupported: string[] = [];
  const permissions = new Set<string>();
  const builds = new Map<string, string>();
  let n = 0;
  for (const a of actions) {
    if (a.kind === 'navigate') { removed.push(a); continue; }
    const perm = permissionOf(a);
    if (a.kind === 'build.open') {
      const key = JSON.stringify([a.controller, a.job, a.number]);
      if (builds.has(key)) { removed.push(a); continue; }
      const sameJob = params.filter((p) => p.controller === a.controller && p.job === a.job).length;
      const param = 'build' + (params.length ? '_' + (params.length + 1) : '');
      builds.set(key, param);
      params.push({ key: param, label: 'Build number · ' + a.job + (sameJob ? ' (' + (sameJob + 1) + ')' : ''), recorded: a.number, controller: a.controller, job: a.job });
      steps.push({ id: 's' + ++n, kind: 'investigate', param, controller: a.controller, job: a.job, label: 'Investigate build of ' + a.job });
      if (perm) permissions.add(perm);
      continue;
    }
    if (OUTWARD.has(a.kind)) {
      const verb = verbOf(a);
      steps.push({ id: 's' + ++n, kind: 'manual', action: a, label: verb });
      unsupported.push(verb + ' — Otto can’t repeat this by itself; the run stops for your approval and you do it');
      if (perm) permissions.add(perm);
    }
  }
  if (steps.some((s) => s.kind === 'investigate')) permissions.add('Run an agent step with your default provider');
  return { params, steps, removed, unsupported, permissions: [...permissions] };
}

/** A build number typed in review: a positive whole number, or a reason. */
export function buildNumberProblem(raw: string | undefined): string | null {
  const v = (raw ?? '').trim();
  if (!v) return 'Enter a build number';
  return /^[1-9]\d{0,9}$/.test(v) ? null : 'Use a build number like 42';
}

export function valuesOf(draft: Draft, edits?: DraftEdits): Record<string, string> {
  return Object.fromEntries(draft.params.map((p) => [p.key, (edits?.values?.[p.key] ?? String(p.recorded)).trim()]));
}

export function problems(draft: Draft, edits?: DraftEdits): string[] {
  const out: string[] = [];
  const values = valuesOf(draft, edits);
  for (const p of draft.params) {
    const why = buildNumberProblem(values[p.key]);
    if (why) out.push(p.label + ': ' + why);
  }
  if (!included(draft, edits).length) out.push('Keep at least one step');
  if (!(edits?.name ?? defaultName(draft)).trim()) out.push('Name the workflow');
  return out;
}

export const included = (draft: Draft, edits?: DraftEdits): DraftStep[] =>
  draft.steps.filter((s) => !edits?.excluded?.has(s.id));

export function defaultName(draft: Draft): string {
  const first = draft.params[0];
  return first ? 'Investigate ' + first.job + ' build' : 'Recorded workflow';
}

export type PreviewLine = { id: string; text: string; stop: boolean; manual: boolean; condition: string };

/** What a replay would do with these inputs, in order. Performs nothing. */
export function preview(draft: Draft, edits?: DraftEdits): PreviewLine[] {
  const values = valuesOf(draft, edits);
  const out: PreviewLine[] = [];
  for (const s of included(draft, edits)) {
    const condition = (edits?.conditions?.[s.id] ?? '').trim();
    if (s.kind === 'investigate') {
      const v = values[s.param];
      out.push({ id: s.id, text: 'Investigate build ' + (buildNumberProblem(v) ? '(no build number)' : '#' + v) + ' of ' + s.job + ' — read-only', stop: false, manual: false, condition });
    } else {
      out.push({ id: s.id + '-approve', text: 'Stops for your approval: ' + s.label, stop: true, manual: false, condition });
      out.push({ id: s.id + '-manual', text: 'You do it: ' + s.label, stop: false, manual: true, condition: '' });
    }
  }
  return out;
}

function investigatePrompt(s: Extract<DraftStep, { kind: 'investigate' }>, p: DraftParam | undefined): string {
  return [
    'Investigate the Jenkins build whose number is the run input field "' + s.param + '"' +
      (p ? ' (recorded: #' + p.recorded + ')' : '') + ', job "' + s.job + '" on the Otto Jenkins controller "' + s.controller + '".',
    'Read its result, failed stages, tests and log, then summarize why it failed and the change most likely responsible.',
    'Read-only: never rebuild, replay, abort, comment or post anywhere.',
  ].join('\n');
}

/** The graph Create saves. Steps chain from Start in recorded order; an edge
 *  carries the step's condition; an outward step is gated by an approval. */
export function graphFrom(draft: Draft, edits?: DraftEdits): WorkflowGraph {
  const values = valuesOf(draft, edits);
  const steps = included(draft, edits);
  const used = new Set(steps.flatMap((s) => (s.kind === 'investigate' ? [s.param] : [])));
  const nodes: WorkflowNode[] = [{
    id: 'trigger', kind: 'manual_trigger', name: 'Start', x: 60, y: 80,
    params: { inputs: draft.params.filter((p) => used.has(p.key)).map((p) => ({
      key: p.key, label: p.label, required: true, hint: 'Recorded: #' + p.recorded + (values[p.key] !== String(p.recorded) ? ' · reviewed: #' + values[p.key] : ''),
    })) },
  }];
  const edges: WorkflowEdge[] = [];
  let prev = 'trigger';
  let y = 80;
  const link = (target: string, condition?: string) => {
    const c = condition?.trim();
    edges.push({ id: 'e-' + target, source: prev, target, ...(c ? { condition: c } : {}) });
    prev = target;
  };
  for (const s of steps) {
    const condition = edits?.conditions?.[s.id];
    if (s.kind === 'investigate') {
      y += 120;
      nodes.push({ id: s.id, kind: 'agent_prompt', name: s.label, x: 60, y, params: { prompt: investigatePrompt(s, draft.params.find((p) => p.key === s.param)) } });
      link(s.id, condition);
    } else {
      y += 120;
      nodes.push({ id: s.id + '-approve', kind: 'human_approval', name: 'Approve: ' + s.label, x: 60, y,
        params: { prompt: 'The recording included an outward action: ' + s.label + '. Approve to continue, then do it yourself.' } });
      link(s.id + '-approve', condition);
      y += 120;
      nodes.push({ id: s.id + '-manual', kind: 'log', name: 'You do it: ' + s.label, x: 60, y, params: null });
      link(s.id + '-manual');
    }
  }
  return { nodes, edges };
}

/** The body for `POST /workspaces/{wid}/workflows`. */
export function createBody(draft: Draft, edits?: DraftEdits) {
  const name = (edits?.name ?? defaultName(draft)).trim();
  return {
    name,
    description: 'Recorded from your actions. Review each step, parameter and approval before running it.',
    graph: graphFrom(draft, edits),
  };
}
