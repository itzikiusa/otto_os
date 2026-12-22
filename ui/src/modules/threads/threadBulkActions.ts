// Batch actions for the Threads sidebar's selection mode.

import { api } from '../../lib/api/client';
import type { RuntimeSession, Session } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { mapLimit } from '../../lib/poll';
import { router } from '../../lib/router.svelte';
import { toasts } from '../../lib/toast.svelte';
import { bulkFailureText, ws } from '../../lib/stores/workspace.svelte';
import { flowRunState } from './flows/flowRunState.svelte';
import { asThreadSession, isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { reviveLegacyThread } from './threadMenu';
import { isFlowRootSession, threadParentId } from './threadOrigins';
import { threads } from './threadsStore.svelte';
import { threadMeta } from './threadMeta.svelte';

function isThreadWorking(s: Session): boolean {
  if (s.archived) return false;
  if (isRuntimeThread(s)) {
    const r = runtimeThreads.get(s.id);
    if (!r) return s.status === 'working' || s.status === 'running';
    return r.status !== 'closed' &&
      (r.status === 'working' || r.status === 'starting' || r.status === 'awaiting_permission' || (r.background_tasks?.length ?? 0) > 0);
  }
  return ws.isAgentMidTurn(s.id);
}

/** Pin (or unpin if all are already pinned) a batch of threads. */
export async function bulkPinThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  const allPinned = selected.every((s) => threads.isPinned(s.id));
  const results = await Promise.all(selected.map(async (s) => {
    try {
      await threadMeta.save(s.id, { thread_pinned: allPinned ? null : true });
      return null;
    } catch (e) {
      return { title: s.title || s.id, cause: loadErrorText(e) };
    }
  }));
  const failures = results.filter((r) => r !== null);
  const done = selected.length - failures.length;
  if (done > 0) toasts.info(`${allPinned ? 'Unpinned' : 'Pinned'} ${plural(done, 'thread')}`);
  if (failures.length > 0) toasts.error(`Couldn’t ${allPinned ? 'unpin' : 'pin'} threads`, bulkFailureText(failures));
  return failures.length === 0;
}

/** Move a batch of live threads to History (agents keep running). */
export async function bulkHistoryThreads(selected: readonly Session[]): Promise<boolean> {
  const live = selected.filter((s) => !s.archived && !threads.isSettled(s.id));
  if (live.length === 0) return false;
  const moved = (await Promise.all(live.map((s) => threadMeta.write(s.id, { thread_history: true })))).filter(Boolean).length;
  if (moved > 0) toasts.info(`Moved ${plural(moved, 'thread')} to History`);
  return moved === live.length;
}

async function flowAgentsForDelete(selected: readonly Session[]): Promise<{ agents: Session[]; multipleRoots: boolean; incomplete: boolean }> {
  const roots = selected.filter((s) => isFlowRootSession(s) || flowRunState.forSession(s.id)?.rootSessionId === s.id);
  if (roots.length === 0) return { agents: [], multipleRoots: false, incomplete: false };
  const rootById = new Map(roots.map((s) => [s.id, s]));
  const runRoots = new Map(roots.flatMap((s) => {
    const run = s.meta?.run_id ?? flowRunState.forSession(s.id)?.runId;
    return typeof run === 'string' ? [[run, s] as const] : [];
  }));
  const workspaces = [...new Set(roots.map((s) => s.workspace_id))];
  // The sidebar's cross-workspace list is capped. Read the selected roots'
  // flow workers directly so older closed rows count even when they were never displayed.
  const fetched = await mapLimit(workspaces, 4, (id) =>
    api.get<RuntimeSession[]>(`/workspaces/${encodeURIComponent(id)}/runtime-sessions?source=thread_flow`).catch(() => null));
  const candidates = new Map<string, Session>();
  for (const s of [
    ...ws.sessions, ...ws.otherWsSessions, ...ws.archivedSessions,
    ...runtimeThreads.rows(), ...runtimeThreads.rows(true),
    ...fetched.flatMap((rows) => rows?.map(asThreadSession) ?? []),
  ]) candidates.set(s.id, s);
  const selectedIds = new Set(selected.map((s) => s.id));
  const agents = [...candidates.values()].filter((s) => {
    if (selectedIds.has(s.id) || s.meta?.source !== 'thread_flow' || s.meta.flow_root === true) return false;
    if (!isRuntimeThread(s) && !ws.canEditSession(s)) return false;
    const parent = threadParentId(s);
    const root = parent ? rootById.get(parent) : typeof s.meta.run_id === 'string' ? runRoots.get(s.meta.run_id) : undefined;
    return root?.workspace_id === s.workspace_id;
  });
  return { agents, multipleRoots: roots.length > 1, incomplete: fetched.some((rows) => rows === null) };
}

function deleteDetails(rows: readonly Session[]): string {
  const archived = rows.filter((s) => s.archived).length;
  const working = rows.filter(isThreadWorking).length;
  const counts = [archived ? `${archived} archived or closed` : '', working ? `${working} working` : ''].filter(Boolean);
  return counts.length > 0 ? ` (${counts.join(', ')})` : '';
}

/** Reopen archived sessions without switching the current conversation. */
export async function bulkReopenThreads(selected: readonly Session[]): Promise<boolean> {
  const archived = selected.filter((s) => s.archived);
  if (archived.length === 0) return false;
  const results = await mapLimit(archived, 4, async (s) => {
    if (!isRuntimeThread(s)) return { ok: await reviveLegacyThread(s, false), error: null };
    try {
      await runtimeThreads.reopen(s.id);
      threads.unsettle(s.id);
      return { ok: true, error: null };
    } catch (e) {
      return { ok: false, error: { title: s.title || s.id, cause: loadErrorText(e) } };
    }
  });
  const reopened = results.filter((r) => r.ok).length;
  const errors = results.flatMap((r) => r.error ? [r.error] : []);
  if (reopened > 0) toasts.info(`Reopened ${plural(reopened, 'thread')}`);
  if (errors.length > 0) toasts.error('Couldn’t reopen threads', bulkFailureText(errors));
  return reopened === archived.length;
}

/** Permanently delete a batch of threads after one confirmation. */
export async function bulkDeleteThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  const { agents, multipleRoots, incomplete } = await flowAgentsForDelete(selected);
  const count = plural(selected.length, 'thread');
  const title = `Delete ${count}?`;
  const transcript = selected.length === 1 ? 'its transcript' : 'their transcripts';
  const message = `Delete ${count}${deleteDetails(selected)} and ${transcript}? This cannot be undone.` +
    (selected.some(isThreadWorking) || agents.some(isThreadWorking) ? ' Deleting a working thread stops its agent.' : '') +
    (incomplete ? ' Some flow agents couldn’t be listed.' : '');
  if (agents.length > 0) {
    const { value, remember } = await confirmer.choose(message, {
      title,
      options: [{ label: 'Delete', value: 'delete', kind: 'danger' }],
      checkboxLabel: `Also delete ${multipleRoots ? 'their' : 'its'} ${plural(agents.length, 'flow agent')}`,
    });
    if (value !== 'delete') return false;
    if (remember) selected = [...selected, ...agents];
  } else if (!await confirmer.ask(message, { title, confirmLabel: 'Delete', danger: true })) {
    return false;
  }
  const results = await mapLimit(selected, 4, async (s) => {
    try {
      if (isRuntimeThread(s)) await runtimeThreads.remove(s.id);
      else await ws.killSession(s.id);
    } catch (e) {
      return { title: s.title || s.id, cause: loadErrorText(e) };
    }
    // A pending History write may still have an optimistic overlay after the
    // row disappears. Drop it before unsettle so deletion never PATCHes it.
    delete threadMeta.overlay[s.id];
    threads.unsettle(s.id);
    if (s.id in threads.foldedFamilies) {
      delete threads.foldedFamilies[s.id];
      threads.save();
    }
    // Session events can prune the pane while the DELETE is still in flight.
    if (threads.paneIds.includes(s.id) || (router.module === 'threads' && router.parts[1] === s.id)) threads.closePane(s.id);
    return null;
  });
  const failures = results.filter((r) => r !== null);
  const deleted = selected.length - failures.length;
  if (deleted > 0) toasts.info(`Deleted ${plural(deleted, 'thread')}`);
  if (failures.length > 0) toasts.error('Couldn’t delete threads', bulkFailureText(failures));
  return failures.length === 0;
}

/** Close/archive a batch of live threads with one confirmation when any is working. */
export async function bulkArchiveOrCloseThreads(selected: readonly Session[]): Promise<boolean> {
  selected = selected.filter((s) => !s.archived);
  if (selected.length === 0) return false;
  const working = selected.filter(isThreadWorking).length;
  if (working > 0) {
    const ok = await confirmer.ask(
      `${plural(working, 'thread')} ${working === 1 ? 'is' : 'are'} working right now and will stop mid-turn. Archive/close ${plural(selected.length, 'thread')}?`,
      { title: `Archive ${plural(selected.length, 'thread')}?`, confirmLabel: 'Archive', danger: true },
    );
    if (!ok) return false;
  }
  const rt = selected.filter(isRuntimeThread);
  const legacy = selected.filter((s) => !isRuntimeThread(s));
  const failures: { title: string; cause: string }[] = [];
  const paneIdSet = new Set(threads.paneIds);
  for (const s of rt) {
    try {
      await runtimeThreads.close(s.id);
      if (paneIdSet.has(s.id)) threads.closePane(s.id);
    } catch (e) {
      failures.push({ title: s.title || s.id, cause: loadErrorText(e) });
    }
  }
  const closedRt = rt.length - failures.length;
  if (closedRt > 0) toasts.info(`${plural(closedRt, 'thread')} closed`);
  if (failures.length > 0) toasts.error('Couldn’t close threads', bulkFailureText(failures));
  if (legacy.length > 0) {
    await ws.archiveSessions(legacy.map((s) => s.id));
    for (const s of legacy) {
      if (paneIdSet.has(s.id)) threads.closePane(s.id);
    }
  }
  return true;
}
