// What a run needs from a person, and what happened in it (the run page's
// "Needs you" stack and its activity log). Every wait is listed — not just
// the oldest — the run's failure first (it is why the run stopped), then the
// waits oldest first. The log is built from what the page already holds:
// each step's phase marks, start and end, the people's entries (answers,
// checks, notes). Pure; unit-tested in
// ui/unit/workflowRunWaits.test.ts.
import type { AttentionRef, HumanEntry, NodeRunState, RunState, WorkflowRun } from '../../../lib/api/types';

export type WaitKind = 'failure' | 'approval' | 'question' | 'limit' | 'verify';

export interface RunWait {
  key: string;
  kind: WaitKind;
  nodeId: string | null;
  /** The step's name. */
  name: string;
  since: number;
  /** The person-wait itself (absent on a failure and on an engine gate without a request). */
  ref: AttentionRef | null;
}

const t = (iso: string | null | undefined): number => (iso ? Date.parse(iso) || 0 : 0);

function kindOf(a: Pick<AttentionRef, 'kind'>): WaitKind {
  switch (a.kind) {
    case 'question': return 'question';
    case 'usage_limit': return 'limit';
    case 'verify': return 'verify';
    default: return 'approval';
  }
}

/** Every wait of the run: its failure first, then each person-wait oldest
 *  first (the overview's, a running step's own not yet in it, the engine's
 *  approval gate). `nameOf`: a step id's name. */
export function runWaits(run: Pick<WorkflowRun, 'nodes' | 'overview' | 'waiting_approval' | 'approval_node_id' | 'started_at' | 'finished_at' | 'error'>, state: RunState, nameOf: (id: string) => string): RunWait[] {
  const out: RunWait[] = [];
  const seen = new Set<string>();
  const add = (a: AttentionRef): void => {
    const key = `${a.node_id}:${a.request_id ?? a.criterion_id ?? a.kind}`;
    if (seen.has(key)) return;
    seen.add(key);
    out.push({ key, kind: kindOf(a), nodeId: a.node_id, name: a.name && a.name !== a.node_id ? a.name : nameOf(a.node_id), since: t(a.since), ref: a });
  };
  for (const a of run.overview?.attention ?? []) add(a);
  for (const n of run.nodes) if (n.status === 'running' && n.attention) add({ ...n.attention, node_id: n.node_id, name: nameOf(n.node_id) });
  const gate = run.approval_node_id;
  if (run.waiting_approval && gate && !out.some((w) => w.nodeId === gate && w.kind === 'approval')) {
    const n = run.nodes.find((x) => x.node_id === gate);
    out.push({ key: `${gate}:gate`, kind: 'approval', nodeId: gate, name: nameOf(gate), since: t(n?.started_at) || t(run.started_at), ref: null });
  }
  out.sort((a, b) => a.since - b.since);
  if (state === 'failed') {
    const fs = run.overview?.failed_step;
    const node = run.nodes.find((n) => n.node_id === fs?.node_id) ?? run.nodes.find((n) => n.status === 'error');
    const id = node?.node_id ?? fs?.node_id ?? null;
    out.unshift({ key: `${id ?? 'run'}:failure`, kind: 'failure', nodeId: id, name: id ? nameOf(id) : (fs?.name ?? ''), since: t(run.finished_at), ref: null });
  }
  return out;
}

export type LogTone = '' | 'danger' | 'warning' | 'success';

export interface LogEntry {
  key: string;
  at: number;
  nodeId: string | null;
  text: string;
  tone: LogTone;
  /** A person's entry (an answer, a check, a note). */
  human: boolean;
}

const quote = (s: string, max = 140): string => {
  const one = s.replace(/\s+/g, ' ').trim();
  return `“${one.length > max ? `${one.slice(0, max - 1)}…` : one}”`;
};

/** One person's entry on a step, in words: "Dana answered Deploy: “staging”"
 *  (`step` '' on the step's own page: "Dana answered: “staging”"). */
export function humanLine(h: HumanEntry, step = ''): string {
  const who = h.by?.trim() || 'Someone';
  const on = step ? ` ${step}` : '';
  switch (h.kind) {
    case 'answer': return `${who} answered${on}${h.text ? `: ${quote(h.text)}` : ''}`;
    case 'verify': return `${who} checked${on}: ${h.met === false ? 'not met' : 'met'}${h.text ? ` — ${quote(h.text)}` : ''}`;
    case 'steer':
      // A live message to the running step, else a note for the next step.
      if (h.delivered) return `${who} messaged${on}: ${quote(h.text)}${h.delivered === 'queued' ? ' (queued for its next turn)' : ''}`;
      return `${who} left a note${step ? ` for ${step}` : ''}: ${quote(h.text)}`;
    default: return `${who}${step ? ` on ${step}` : ''}: ${quote(h.text)}`;
  }
}

function phaseLine(n: NodeRunState, phase: string, note: string | undefined, name: string): { text: string; tone: LogTone } | null {
  const retry = note && /attempt \d+/i.test(note);
  switch (phase) {
    case 'starting': return { text: retry ? `${name} retried — ${note}` : `${name} started`, tone: retry ? 'warning' : '' };
    case 'waiting': return { text: `${name} waited${note ? ` — ${note}` : ''}`, tone: '' };
    case 'needs_you': return { text: `${name} asked you${note ? ` (${note})` : ''}`, tone: 'warning' };
    default: return null;
  }
}

/** The run's activity, newest first (at most `cap` lines). */
export function runActivityLog(run: Pick<WorkflowRun, 'nodes' | 'started_at' | 'finished_at' | 'status'>, nameOf: (id: string) => string, cap = 200): LogEntry[] {
  const out: LogEntry[] = [];
  const push = (key: string, at: number, nodeId: string | null, text: string, tone: LogTone = '', human = false) => {
    if (at > 0) out.push({ key, at, nodeId, text, tone, human });
  };
  push('run:start', t(run.started_at), null, 'Run started');
  for (const n of run.nodes) {
    const name = nameOf(n.node_id);
    const marks = n.phases ?? [];
    let started = false;
    marks.forEach((m, i) => {
      const line = phaseLine(n, m.phase, m.note, name);
      if (line) {
        if (m.phase === 'starting') started = true;
        push(`${n.node_id}:p${i}`, t(m.at), n.node_id, line.text, line.tone);
      }
    });
    if (!started && n.started_at) push(`${n.node_id}:start`, t(n.started_at), n.node_id, `${name} started`);
    if (n.started_at && n.duration_ms != null) {
      const end = t(n.started_at) + n.duration_ms;
      if (n.status === 'success') push(`${n.node_id}:end`, end, n.node_id, `${name} finished${n.brief ? ` — ${n.brief}` : ''}`, 'success');
      else if (n.status === 'error') push(`${n.node_id}:end`, end, n.node_id, `${name} failed${n.error ? ` — ${n.error.split('\n')[0]}` : ''}`, 'danger');
      else if (n.status === 'skipped') push(`${n.node_id}:end`, end, n.node_id, `${name} stopped`);
    }
    (n.human_log ?? []).forEach((h, i) => push(`${n.node_id}:h${i}`, t(h.at), n.node_id, humanLine(h, name), '', true));
  }
  if (run.finished_at) {
    const word = run.status === 'success' ? 'Run finished' : run.status === 'error' ? 'Run failed' : 'Run stopped';
    push('run:end', t(run.finished_at), null, word, run.status === 'success' ? 'success' : run.status === 'error' ? 'danger' : '');
  }
  out.sort((a, b) => b.at - a.at || a.key.localeCompare(b.key));
  return out.slice(0, cap);
}
