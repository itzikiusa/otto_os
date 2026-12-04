// Jumping from the Flow Monitor / Flow bar into an agent's own thread. A
// worker thread may not be in the list yet (the flow spawned it): load it
// first, and only navigate if the person is still where they clicked.
import { toastError } from '../../../lib/toastError';
import { runtimeThreads } from '../runtime/runtimeThreads.svelte';
import { threads } from '../threadsStore.svelte';

export async function openFlowThread(sid: string): Promise<void> {
  const from = threads.focusedSessionId;
  const drafting = threads.newDraftMode;
  if (!runtimeThreads.get(sid)) {
    try {
      await runtimeThreads.loadOne(sid);
    } catch (e) {
      toastError('Couldn’t open that agent’s thread', e);
      return;
    }
    // They moved on while it loaded: don't yank them back.
    if (threads.focusedSessionId !== from || threads.newDraftMode !== drafting) return;
  }
  // The phone's inspector sheet covers the thread it would open.
  if (threads.inspectorCompact) threads.setInspectorOpen(false);
  threads.selectThread(sid);
}
