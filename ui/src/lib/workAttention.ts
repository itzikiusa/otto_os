// A notice can be reissued with the same ID. Use the entity to fold
// simultaneous copies and its server revision to scope a snooze.
import type { Notice } from './api/types';

export interface WorkEvent {
  id: string;
  workspace: string;
  label: 'Approval' | 'Blocked' | 'Review' | 'Failed' | 'Finished';
  run?: string;
}

export function noticeEvent(n: Notice): WorkEvent | null {
  const key = n.source_key ?? '';
  const route = n.action?.type === 'open_route' ? n.action : null;
  const workspace = route?.workspace_id ?? '';
  const approval = /^(?:mcp:approval|mcp_approval|approval):([\w-]+)$/.exec(key);
  if (approval) return { id: 'approval:' + approval[1], workspace, label: 'Approval' };
  const session = /^session:([\w-]+):(waiting|exited|tasks_done)$/.exec(key);
  if (session) return { id: 'session:' + session[1], workspace, label: session[2] === 'waiting' ? 'Blocked' : 'Finished' };
  if (!workspace || !route) return null;
  const run = /^(?:workflows|scheduled-tasks)\/[\w-]+\/runs\/([\w-]+)$/.exec(route.route)?.[1];
  if (/^factory:(?:item|run):[\w-]+$/.test(key)) {
    return { id: key, workspace, label: n.severity === 'error' ? 'Failed' : 'Blocked' };
  }
  if (/^automation:workflow_approval:/.test(key) && run) {
    return { id: 'run:' + run, workspace, label: 'Approval', run };
  }
  if (/^automation:(?:wf_hold|workflow_needs_you):/.test(key) && run) {
    return { id: 'run:' + run, workspace, label: 'Blocked', run };
  }
  if (key.startsWith('automation:')) return {
    id: run ? 'run:' + run : key, workspace, label: n.severity === 'info' ? 'Finished' : 'Failed', run,
  };
  if (/^git\/[\w-]+\/(?:review\/[\w-]+|pr\/\d+)$/.test(route.route)) {
    return { id: 'review:' + route.route, workspace, label: 'Review' };
  }
  return null;
}

export type WorkNotice = WorkEvent & { notice: Notice; ids: string[]; revision: string };
export function collectWork(notices: Notice[]): WorkNotice[] {
  const byId = new Map<string, WorkNotice>();
  for (const n of notices) {
    const event = noticeEvent(n);
    if (!event || event.id.startsWith('session:')) continue;
    const identity = JSON.stringify([event.workspace, event.id]);
    const prior = byId.get(identity);
    const ids = prior?.ids ?? [];
    ids.push(n.id);
    if (prior && Date.parse(prior.notice.created_at) >= Date.parse(n.created_at)) continue;
    byId.set(identity, { ...event, notice: n, ids, revision: 'notice:' + n.id + ':' + n.created_at });
  }
  return [...byId.values()];
}
