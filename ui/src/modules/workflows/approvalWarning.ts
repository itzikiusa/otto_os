import { listActiveWorkflowRuns } from '../../lib/api/workflows';
import { ws } from '../../lib/stores/workspace.svelte';
import { pendingApprovalCopy } from './approvalPolicy';

// The active list includes every gate, even when more than 50 newer runs
// would hide one on the first page of workflow history.
export async function pendingApprovalWarning(id: string): Promise<string> {
  const wid = ws.currentId;
  const active = wid ? await listActiveWorkflowRuns(wid).catch(() => null) : null;
  return pendingApprovalCopy(id, active);
}
