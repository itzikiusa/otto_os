import type { ActiveWorkflowRun, AgentTask, McpApproval, ScheduledTask, Session, Turn } from '../../lib/api/types';
import type { WorkNotice } from '../../lib/workAttention';
import type { WorkspaceTask } from '../../lib/workspaceTasks';
import type { TodayRow } from './today.svelte';
import { delegatedParentId } from '../../lib/stores/sessionBuckets.ts';

/** The start of the next local weekday. Advance calendar dates across DST. */
export function nextWorkday(now: number) {
  const day = new Date(now);
  day.setHours(9, 0, 0, 0);
  do day.setDate(day.getDate() + 1); while (day.getDay() === 0 || day.getDay() === 6);
  return day.getTime();
}

export function deadline(a?: McpApproval) {
  const at = Date.parse(a?.expires_at ?? '');
  return Number.isFinite(at) ? at : Infinity;
}

// Only count explicitly waiting children and workflow steps naming this
// request. The number of unfinished nodes is not evidence of a dependency.
export function impact(sessions: Session[], waiting: Record<string, boolean>, runs: ActiveWorkflowRun[]) {
  const counts = new Map<string, Set<string>>();
  function add(key: string, worker: string) {
    const group = counts.get(key) ?? new Set<string>();
    group.add(worker);
    counts.set(key, group);
  }
  for (const session of sessions) {
    const parent = delegatedParentId(session);
    if (parent && waiting[session.id] && !session.archived) add(parent, session.id);
  }
  for (const run of runs) {
    for (const step of run.overview?.attention ?? []) {
      const worker = step.thread_id ?? run.run_id + '/' + step.node_id;
      if (step.via === 'mcp' && step.request_id) add('approval:' + step.request_id, worker);
      if (step.thread_id) add(step.thread_id, worker);
    }
  }
  return (row: TodayRow) => {
    const session = row.approval?.requested_by_session_id ?? row.id.replace(/^(session|thread):/, '');
    return new Set([...(counts.get(row.id) ?? []), ...(counts.get(session) ?? [])]).size;
  };
}

export function rankRequests(rows: TodayRow[], count: (row: TodayRow) => number, now: number) {
  return rows.filter(r => deadline(r.approval) > now)
    .map(row => ({ ...row, workers: count(row) }))
    .sort((a, b) => b.workers - a.workers || deadline(a.approval) - deadline(b.approval));
}

export function ticketGroups(rows: TodayRow[], runs: ActiveWorkflowRun[], tasks: WorkspaceTask[]) {
  const linked = new Map<string, string>();
  for (const run of runs) {
    const key = run.overview?.subject?.ticket?.key;
    if (key) linked.set('run:' + run.run_id, key);
  }
  for (const task of tasks) {
    const ticket = task.links.find(link => link.kind === 'product');
    if (!ticket) continue;
    for (const link of task.links) {
      if (link.kind === 'threads' || link.kind === 'agents') {
        linked.set((link.kind === 'threads' ? 'thread:' : 'session:') + link.id, ticket.label);
      }
    }
  }
  const groups = new Map<string, TodayRow[]>();
  const other: TodayRow[] = [];
  for (const row of rows) {
    const key = linked.get(row.id);
    if (!key) { other.push(row); continue; }
    const list = groups.get(key) ?? [];
    list.push(row);
    groups.set(key, list);
  }
  return { groups, other };
}

export function scheduledFor(row: WorkNotice, tasks: Map<string, ScheduledTask>) {
  const action = row.notice.action;
  if (action?.type !== 'open_route') return;
  const id = /^scheduled-tasks\/([\w-]+)\/runs\//.exec(action.route)?.[1];
  const task = id ? tasks.get(id) : undefined;
  return task?.workspace_id === row.workspace ? task : undefined;
}

export function incidents(rows: WorkNotice[], tasks: Map<string, ScheduledTask>) {
  const groups = new Map<string, WorkNotice[]>();
  for (const row of rows) {
    const task = scheduledFor(row, tasks);
    const body = row.notice.body.trim();
    // Require the same diagnostic and provider, never a bare status code.
    // The exact accounts can still be checked separately from their jobs.
    const login = row.label === 'Failed' && task?.provider && /(?:login|log in|sign in|unauthori[sz]ed|(?:token|session|credentials?) (?:has |have )?expired|authentication)/i.test(body);
    const key = login ? JSON.stringify([row.workspace, task.provider, body]) : row.revision;
    const list = groups.get(key) ?? [];
    list.push(row);
    groups.set(key, list);
  }
  return [...groups.values()];
}

export function outputSummary(turns: Turn[]) {
  let latest: { text: string; at: string | null } | undefined;
  let failure: { name: string; at: string | null; id: string; result: string } | undefined;
  for (const turn of turns) {
    for (const block of turn.blocks) {
      if (block.kind === 'tool_call' && block.result?.ok === false && !failure) {
        failure = { id: block.id, name: block.name, at: turn.ts, result: (block.result.text ?? '').slice(0, 4096) };
      }
      if (turn.role !== 'assistant') continue;
      if (block.kind === 'tool_call' && block.result) {
        latest = { text: block.name + (block.result.ok ? ' finished' : ' failed'), at: turn.ts };
      } else if (block.kind === 'artifact') {
        latest = { text: block.artifact.label, at: block.artifact.produced_at ?? turn.ts };
      } else if (block.kind === 'text' && block.md.trim()) {
        latest = { text: block.md.trim().slice(0, 180), at: turn.ts };
      }
    }
  }
  return { latest, failure };
}

// A transcript can end with an old task list. The current board includes
// tasks added later by people, plus authoritative cancellation/resolution.
export function abandonedTasks(session: Session, tasks: AgentTask[]) {
  if (session.live || !['exited', 'reconnectable'].includes(session.status)) return [];
  return tasks.filter(t => t.workspace_id === session.workspace_id && t.session_id === session.id &&
    ['pending', 'in_progress', 'blocked'].includes(t.status));
}

export function pendingAdvance(a: McpApproval, session: Session | undefined, now: number) {
  const at = Date.parse(a.decided_at ?? '');
  if (!['approved', 'denied'].includes(a.status) || a.consumed_at || !Number.isFinite(at)) return false;
  if (!session) return now - at < 24 * 3600_000;
  return session.status !== 'exited' && !session.archived && !(Date.parse(session.last_active_at) > at);
}
