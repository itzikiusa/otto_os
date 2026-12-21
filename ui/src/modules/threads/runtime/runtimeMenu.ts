// The ⋯ menu of a runtime-backed thread (sidebar row, top bar, pane header).
// PTY-only actions (archive, rooms, hand-over) don't apply. The ways out, in
// one vocabulary: "Move to History" tidies the list and leaves the agent
// running; "Close" stops the agent and moves the thread to History, where
// "Reopen" brings it back; "Delete" removes it with its transcript. "Revive"
// restarts a stopped (dormant) agent. Delete asks first unless Settings ›
// "Closing a session tab" is "Always delete" (the same rule as a terminal
// session's Delete). Closing a thread with open child threads asks whether
// they close too (threadClosePlan.ts).
import { copyWithToast } from '../../../lib/clipboard';
import { confirmer } from '../../../lib/confirm.svelte';
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { ui } from '../../../lib/stores/ui.svelte';
import { uiControl } from '../../../lib/stores/uiControl.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { closeWithChildrenDialog, openDescendants } from '../threadClosePlan';
import { threads } from '../threadsStore.svelte';
import { phoneHandoff } from '../../../lib/stores/phoneHandoff.svelte';
import { councilMenuItems } from './councilStore.svelte';
import { mcpServersSheet } from './mcpServersSheet.svelte';
import { runtimeThreads } from './runtimeThreads.svelte';
import { runtimeViews } from './runtimeView.svelte';
import { stopFamily } from './taskStops.svelte';

/** The toolbar ⋯ leaves out what the sidebar row keeps (threadsPageMenu.ts). */
export const MOVE_TO_HISTORY = 'Move to History';
export const MOVE_TO_ACTIVE = 'Move back to Active';

async function copyRuntimeTranscript(id: string): Promise<void> {
  const r = runtimeThreads.get(id);
  const owner = auth.me?.id;
  try {
    // An unopened thread needs one bounded read, never a live subscription
    // or a draft sync. Keep the live pane's older pages when they exist.
    const loaded = runtimeViews.projections[id] ?? await import('../copyRecentTranscript').then((m) => m.recentRuntimeMessages(id));
    if (owner !== auth.me?.id || !runtimeThreads.get(id)) return;
    const partial = loaded?.hasOlder;
    const lines: string[] = [];
    for (const item of loaded?.items ?? []) {
      if (item.type === 'user_message' && item.text?.trim()) lines.push('## User', '', item.text.trim(), '');
      else if (item.type === 'assistant_message' && item.text?.trim()) lines.push('## Assistant', '', item.text.trim(), '');
    }
    if (!lines.length) {
      toasts.info('Nothing to copy yet', 'This thread has no messages yet.');
      return;
    }
    const scope = partial ? '> Excerpt from the loaded messages. Earlier turns omitted.\n\n' : '';
    await copyWithToast(`# ${r?.title ?? 'Thread'}\n\n${scope}${lines.join('\n').trim()}`, partial ? 'Copied loaded messages' : 'Copied transcript');
  } catch (e) {
    toastError('Couldn’t copy transcript', e);
  }
}

export function runtimeThreadMenu(id: string, { onselectmany }: { onselectmany?: () => void } = {}): MenuItem[] {
  const r = runtimeThreads.get(id);
  const cwd = (r?.cwd ?? '').trim().replace(/\/+$/, '');
  const status = r?.status ?? '';
  const openKids = openDescendants(Object.values(runtimeThreads.byId), id).filter((k) => k.status === 'working' || k.status === 'starting' || k.status === 'awaiting_permission' || (k.background_tasks?.length ?? 0) > 0);
  return [
    ...(onselectmany ? [{ label: 'Select', icon: 'square' as const, action: onselectmany }] : []),
    ...(openKids.length > 0
      ? [{
          label: `Stop thread and ${openKids.length} ${openKids.length === 1 ? 'subagent' : 'subagents'}…`,
          icon: 'stop' as const,
          danger: true,
          title: `Stops this thread and: ${openKids.map((k) => k.title).slice(0, 3).join(', ')}${openKids.length > 3 ? ` (+${openKids.length - 3} more)` : ''}`,
          action: () => void (async () => {
            const names = openKids.map((k) => k.title).slice(0, 4).join(', ');
            const ok = await confirmer.ask(
              `This stops the current thread and ${openKids.length} active ${openKids.length === 1 ? 'subagent' : 'subagents'}: ${names}${openKids.length > 4 ? ` (+${openKids.length - 4} more)` : ''}.`,
              { title: 'Stop thread and subagents?', confirmLabel: 'Stop all', danger: true },
            );
            if (ok) await stopFamily(id, true).catch((e) => toastError('Couldn’t stop thread and subagents', e));
          })(),
        }]
      : []),
    { label: threads.isPinned(id) ? 'Unpin thread' : 'Pin thread', icon: 'star', action: () => threads.togglePin(id) },
    { label: 'Open beside', icon: 'split', action: () => threads.openBeside(id) },
    ...(cwd && cwd !== '~'
      ? [
          { label: 'Start another in same folder', icon: 'plus' as const, action: () => threads.startNewThread({ workspaceId: r?.workspace_id ?? null, cwd }) },
          { label: 'Open in IDE', icon: 'ide' as const, action: () => void import('../ideProjects.svelte')
            .then(({ openProjectInIde }) => openProjectInIde(cwd, id))
            .catch((error) => toastError('Couldn’t open project in IDE', error)) },
        ]
      : []),
    { label: !runtimeViews.projections[id] ? 'Copy recent messages' : runtimeViews.projections[id].hasOlder ? 'Copy loaded messages' : 'Copy transcript',
      icon: 'copy', action: () => void copyRuntimeTranscript(id) },
    { label: 'Rename…', icon: 'edit', action: () => void renameThread(id) },
    {
      label: 'Terminal drawer',
      icon: 'terminal',
      checked: threads.isTerminalOpen(id),
      hint: '/terminal',
      title: 'A shell in this thread’s folder, under the conversation',
      action: () => threads.toggleTerminal(id),
    },
    ...uiControlItem(id),
    ...councilMenuItems(id),
    ...phoneHandoff.menuItem(`threads/${id}`, 'this thread'),
    { separator: true },
    ...(status !== 'closed'
      ? [{
          label: threads.isSettled(id) ? MOVE_TO_ACTIVE : MOVE_TO_HISTORY,
          icon: 'check',
          title: threads.isSettled(id) ? 'Show it with the active threads again' : 'Tidy it out of the active list; its agent keeps running',
          action: () => threads.toggleSettle(id),
        }] : []),
    ...(status === 'closed'
      ? [{ label: 'Reopen thread', icon: 'refresh', title: 'Bring it back from History; its agent resumes the conversation', action: () => void reopenThread(id) }]
      : status === 'dormant'
        ? [{ label: 'Revive thread', icon: 'refresh', title: 'Restart its stopped agent', action: () => void reopenThread(id) }]
        : []),
    ...(status !== 'closed'
      ? [{ label: 'Close thread…', icon: 'x', danger: true, hint: 'to History', title: 'Stop the agent; the thread moves to History, where you can reopen it', action: () => void closeThread(id) }] : []),
    { label: 'Delete thread…', icon: 'trash', danger: true, hint: 'for good', title: 'Permanently delete the thread and its transcript. Usage may keep the title and time.', action: () => void deleteThread(id) },
  ];
}

/** Revive a dormant thread or reopen a closed one (its agent resumes);
 *  `show` focuses it. */
export async function reopenThread(id: string, show = true): Promise<boolean> {
  const closed = runtimeThreads.get(id)?.status === 'closed';
  try {
    await runtimeThreads.reopen(id);
    if (show) threads.selectThread(id);
    return true;
  } catch (e) {
    toastError(closed ? 'Couldn’t reopen thread' : 'Couldn’t revive thread', e);
    return false;
  }
}

/** Delete a thread and its history — confirmed unless the person chose
 *  "Always delete" for closing tabs (`ui.closeTabPref`). */
export async function deleteThread(id: string): Promise<void> {
  const r = runtimeThreads.get(id);
  if (ui.closeTabPref !== 'delete') {
    const name = r?.title?.trim();
    const working = r?.status === 'working' || (r?.background_tasks?.length ?? 0) > 0;
    const ok = await confirmer.ask(
      `Delete ${name ? `“${name}”` : 'this thread'} and its transcript permanently? Usage may keep the title and time.${working ? ' Its agent is working right now and will stop.' : ''}`,
      { title: 'Delete thread', confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
  }
  // Read before the delete: once the row is gone Threads prunes the pane
  // itself, without moving the route off the deleted id.
  const shown = threads.paneIds.includes(id);
  try {
    await runtimeThreads.remove(id);
    if (shown) threads.closePane(id);
  } catch (e) {
    toastError('Couldn’t delete thread', e);
  }
}

/** "Allow UI control" (checked while on): lets the thread's agent open and
 *  drive Otto modules (a DB connection, k8s, a note…) in the side pane. Only
 *  the owner may turn it on; anyone who sees it on may turn it off. */
function uiControlItem(id: string): MenuItem[] {
  const r = runtimeThreads.get(id);
  if (!r) return [];
  const on = uiControl.granted(id);
  const canGrant = r.status !== 'closed' && !auth.isImpersonating && r.created_by === auth.me?.id;
  if (!canGrant && !on) return [];
  return [
    {
      label: 'Allow UI control',
      icon: 'cursor',
      checked: on,
      disabled: uiControl.busy[id] === true,
      title: on
        ? 'UI control is on — the agent can open and drive Otto beside this thread. Click to turn it off.'
        : 'Let the agent open and drive Otto (connections, queries, k8s, notes…) beside this thread, where you can see it',
      action: () => void uiControl.setGrant(id, !on),
    },
  ];
}

async function renameThread(id: string): Promise<void> {
  const title = await confirmer.promptText('Thread title', {
    title: 'Rename thread',
    confirmLabel: 'Rename',
    initial: runtimeThreads.get(id)?.title ?? '',
  });
  if (!title) return;
  try {
    await runtimeThreads.rename(id, title);
  } catch (e) {
    toastError('Couldn’t rename thread', e);
  }
}

async function closeThread(id: string): Promise<void> {
  const title = runtimeThreads.get(id)?.title ?? 'this thread';
  const kids = openDescendants(Object.values(runtimeThreads.byId), id);
  let ids = [id];
  if (kids.length > 0) {
    const d = closeWithChildrenDialog(title, kids.length);
    const { value } = await confirmer.choose(d.message, { title: d.title, options: d.options });
    if (!value) return;
    // Children first, so none of them reports back into a closing parent.
    if (value === 'all') ids = [...kids.map((k) => k.id).reverse(), id];
  } else {
    const ok = await confirmer.ask(`Stop the agent and close “${title}”? It moves to History, where you can reopen it.`, {
      title: 'Close thread?',
      confirmLabel: 'Close thread',
      danger: true,
    });
    if (!ok) return;
  }
  for (const t of ids) {
    try {
      await runtimeThreads.close(t);
      threads.closePane(t);
    } catch (e) {
      toastError('Couldn’t close thread', e);
      return;
    }
  }
}
