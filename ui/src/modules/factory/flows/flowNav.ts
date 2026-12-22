// Jump from a flow to the agent's own conversation, including workers whose
// threads have already closed or belong to another workspace.
import { confirmer } from '../../../lib/confirm.svelte';
import { router } from '../../../lib/router.svelte';
import { SCRATCH_WORKSPACE_ID, ws } from '../../../lib/stores/workspace.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { asThreadSession, isRuntimeThread, runtimeThreads } from '../../threads/runtime/runtimeThreads.svelte';
import { reviveLegacyThread } from '../../threads/threadMenu';
import { knownThread, revealThread } from '../../threads/threadReveal';
import { threadsChrome } from '../../threads/threadsChrome.svelte';
import { threads } from '../../threads/threadsStore.svelte';

let navigation = 0;

export async function openFlowThread(sid: string, { split = false }: { split?: boolean } = {}): Promise<void> {
  const request = ++navigation;
  const from = threads.focusedSessionId;
  const drafting = threads.newDraftMode;
  const originatedInThreads = router.module === 'threads';
  const current = () => request === navigation && (!originatedInThreads || router.module === 'threads');
  const stillOnSource = () => current() && threads.focusedSessionId === from && threads.newDraftMode === drafting;
  try {
    const s = knownThread(sid) ?? await ws.ensureSession(sid) ?? asThreadSession(await runtimeThreads.loadOne(sid));
    if (!stillOnSource()) return;
    const runtime = isRuntimeThread(s);
    const owner = s.workspace_id;
    if (owner !== ws.currentId && owner !== SCRATCH_WORKSPACE_ID) {
      if (!(await ws.select(owner)) || !current()) return;
    }
    if (!runtime && s.archived) {
      const ok = await confirmer.ask(`Reopen “${s.title}” and resume its conversation?`, {
        title: 'Reopen archived thread?',
        confirmLabel: 'Reopen',
        danger: false,
      });
      if (!ok || !current() || !(await reviveLegacyThread(s, false))) return;
    } else if (!runtime && !ws.getSession(sid)) {
      if (!(await ws.ensureSession(sid))) {
        if (current()) toasts.info('That agent’s thread was deleted');
        return;
      }
    }
    if (!current()) return;
    revealThread(sid);
    threadsChrome.stageView = null;
    if (threads.inspectorCompact || (threadsChrome.maximized && threads.inspectorTab === 'flow')) {
      threadsChrome.maximized = false;
      threads.setInspectorOpen(false);
    }
    threads.selectThread(sid, { split });
  } catch (e) {
    if (!current()) return;
    if ((e as { status?: unknown } | null)?.status === 404) toasts.info('That agent’s thread was deleted');
    else toastError('Couldn’t open that agent’s thread', e);
  }
}
