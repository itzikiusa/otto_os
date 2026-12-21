// "Message…" from the Related threads popover (and a sidebar row's "Send
// message from active thread…", a council answer's "Send to a thread"): ask
// for the text in Otto's own prompt sheet, verify the source turn has not
// changed while the sheet was open, then relay it (threadRelay.ts: a runtime
// thread queues it as "From <thread>", a suspended terminal thread asks to be
// revived first, `'broadcast'` reaches every open thread of the sender's project).
import { mount, unmount } from 'svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import {
  runGuardedMessageRelay,
  type RelayReviewModalInput,
  type RelayReviewModalResult,
  type RelaySourceGuard,
} from './relayContext';

export type { RelaySourceGuard, RelaySourceSnapshotReading } from './relayContext';

/** Open the multiline relay review modal lazily (zero bytes in initial bundle). */
async function openMultilineRelayModal(opts: RelayReviewModalInput): Promise<RelayReviewModalResult | null> {
  if (typeof document === 'undefined' || !document.body) return null;
  const { default: ThreadRelayModal } = await import('./ThreadRelayModal.svelte');
  const host = document.createElement('div');
  document.body.appendChild(host);
  return new Promise<RelayReviewModalResult | null>((resolve) => {
    let settled = false;
    let instance: Record<string, unknown> | null = null;
    const finish = (result: RelayReviewModalResult | null): void => {
      if (settled) return;
      settled = true;
      if (instance) void unmount(instance);
      host.remove();
      resolve(result);
    };
    instance = mount(ThreadRelayModal, {
      target: host,
      props: { ...opts, onresolve: finish },
    });
  });
}

/** `target` is a thread id or `'broadcast'` (every open thread in the
 *  sender's project); `initial` prefills the text (a quoted answer). */
export async function messageThread(
  fromId: string | null,
  target: string,
  initial = '',
  sourceGuard?: RelaySourceGuard,
): Promise<boolean> {
  const { anyThread, broadcastTargets, relayToThread } = await import('./threadRelay');
  const from = anyThread(fromId);
  const all = target === 'broadcast';
  const n = all ? broadcastTargets(fromId).length : 0;
  const to = all ? `every open thread in this project (${n})` : `“${anyThread(target)?.title ?? 'the thread'}”`;
  return runGuardedMessageRelay(initial, sourceGuard, {
    fromTitle: from?.title ?? 'this thread',
    toLabel: to,
    all,
    broadcastCount: n,
    reviewRelay: typeof document !== 'undefined' && document.body ? openMultilineRelayModal : undefined,
    promptText: (msg, opts) => confirmer.promptText(msg, opts),
    choose: (msg, opts) => confirmer.choose(msg, opts),
    dispatch: (text) =>
      relayToThread({
        fromSessionId: fromId,
        target,
        text,
        workspaceId: from?.workspace_id ?? ws.currentId,
      }),
  });
}
