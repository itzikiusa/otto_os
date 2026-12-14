// Local investigation storage + the dialog's mount (backlog X5/X6). One list
// per person per workspace on this device; nothing is sent to the daemon.
import { mount, unmount } from 'svelte';
import { lsGet, lsSet } from '../../../lib/storage';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { LIMITS, parseStore, storeKey, type Investigation } from './investigationModel.ts';

export function loadInvestigations(user: string, workspace: string): Investigation[] {
  return parseStore(lsGet(storeKey(user, workspace)));
}
export function saveInvestigations(user: string, workspace: string, list: Investigation[]): void {
  lsSet(storeKey(user, workspace), JSON.stringify(list.slice(0, LIMITS.investigations)));
}

let open: ReturnType<typeof mount> | null = null;

/** Open the Investigations dialog for the current person and workspace. */
export async function openInvestigations(): Promise<void> {
  const user = auth.me?.id;
  const workspace = ws.currentId;
  if (!user || !workspace) {
    toasts.error('Open a workspace first', 'Investigations belong to one workspace.');
    return;
  }
  if (open) return;
  const { default: Dialog } = await import('./InvestigationsDialog.svelte');
  if (open) return;
  open = mount(Dialog, {
    target: document.body,
    props: { userId: user, workspaceId: workspace, onclose: () => { const app = open; open = null; if (app) void unmount(app); } },
  });
}
