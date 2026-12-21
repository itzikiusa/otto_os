import type { ActiveWorkflowRun, MemberEntry, User } from '../../lib/api/types';

export interface ApprovalRequest {
  id: string;
  deadline_ms: number;
  generation: number;
  owner_id: string | null;
  owner_name: string | null;
  route_rejection: boolean;
}

export function approvalOwners(members: MemberEntry[] | null, me: User | null) {
  if (!members) return null;
  const choices = members
    .filter((m) => m.role === 'editor' || m.role === 'admin')
    .map((m) => ({ id: m.user_id, label: m.display_name ? `${m.display_name} (@${m.username})` : m.username }));
  if (me && !choices.some((m) => m.id === me.id)) {
    choices.unshift({ id: me.id, label: `${me.display_name || me.username} (you)` });
  }
  return choices;
}

export function approvalBlock(request: ApprovalRequest | null, userId: string | undefined, now: number): string {
  if (!request) return '';
  if (request.deadline_ms <= now) return 'Approval expired. Resume the paused run to make a fresh decision.';
  if (request.owner_id && request.owner_id !== userId) return 'Only the assigned owner can approve or deny this request.';
  return '';
}

type Run = Pick<ActiveWorkflowRun, 'workflow_id' | 'waiting_approval' | 'status'>;
export function pendingApprovalCopy(workflowId: string, runs: Run[] | null): string {
  const effect = 'Existing runs stay active and still require a decision.';
  if (!runs) return ` Otto couldn’t check for pending approvals. ${effect}`;
  const total = runs.filter(r => r.workflow_id === workflowId && r.status === 'running' && r.waiting_approval).length;
  if (!total) return '';
  return ` ${total === 1 ? '1 run is' : `${total} runs are`} waiting for approval. ${effect}`;
}

/** Personalize just the engine request in front. A simultaneous provider
 * prompt or a question on another step still has its own attention state. */
export function waitingForOwner(request: ApprovalRequest | null, userId: string | undefined): string {
  return request?.owner_id && request.owner_id !== userId ? request.owner_name || request.owner_id : '';
}
