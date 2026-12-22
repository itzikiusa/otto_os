// Who may change a workspace's work items: the Agents grant to edit and at
// least the Editor role in THAT workspace (an open item may belong to another
// one than the current). The daemon enforces both; the pages use this to leave
// out what it would refuse, and to say so once.
import { auth } from '../../lib/stores/auth.svelte';
import { ws } from '../../lib/stores/workspace.svelte';

export function canEditIn(workspaceId: string | null | undefined): boolean {
  if (!auth.can('agents', 'edit')) return false;
  const role = ws.workspaces.find((w) => w.id === workspaceId)?.my_role;
  return role !== 'viewer';
}
export const READ_ONLY = 'You can follow the work here. Starting or changing it needs the Editor role in this workspace.';
