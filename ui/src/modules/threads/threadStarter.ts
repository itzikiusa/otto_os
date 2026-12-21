import { auth } from '../../lib/stores/auth.svelte';
import { getTransientComposerDraft } from '../../lib/stores/runtimeDraftCursor';
import { takeStarter } from '../../lib/firstRun/starter';
import { toasts } from '../../lib/toast.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { threads } from './threadsStore.svelte';

/** A consumed starter owns this navigation even when a pending draft prevents staging it. */
export function consumeThreadStarter(
  select: (pick: { provider: string; account: string; request: number }) => void,
): boolean {
  const starter = takeStarter('threads', auth.me?.id, ws.currentId);
  if (!starter) return false;
  if (!auth.can('agents', 'edit') || ws.myRole === 'viewer') return true;
  const key = 'threads-stage:' + starter.workspace + ':' + starter.cwd.replace(/\/+$/, '');
  const existing = getTransientComposerDraft(key);
  if (existing && existing !== starter.prompt) {
    toasts.info('Your previous thread draft is still here', 'Finish it and return to Getting started for the new request.');
    return true;
  }
  threads.startNewThread({ workspaceId: starter.workspace, cwd: starter.cwd, draft: starter.prompt });
  select({ provider: starter.provider, account: starter.account, request: threads.draftRequestSeq });
  return true;
}
