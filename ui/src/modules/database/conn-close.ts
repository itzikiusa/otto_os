import type { Id } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { parkedEditCount } from '../../lib/database/grid-tab-state';
import { database, isSavedQueryDirty } from '../../lib/stores/database.svelte';
import { buildCloseConnPrompt } from './conn-close-prompt';

let closeQueue: Promise<void> = Promise.resolve();

/** Close a database connection tab after confirming if any of its tabs
 *  (whether active or parked in a background snapshot) hold un-applied grid
 *  edits or unsaved changes to a linked saved query. */
export function closeDbWithGuard(id: Id): Promise<void> {
  const run = closeQueue.then(() => runCloseDbWithGuard(id), () => runCloseDbWithGuard(id));
  closeQueue = run.catch(() => {});
  return run;
}

async function runCloseDbWithGuard(id: Id): Promise<void> {
  if (!database.openConnIds.includes(id)) return;
  const isActive = database.selectedConnId === id;
  const tabs = isActive ? database.tabs : database.conn.snapshots.get(id)?.tabs ?? [];
  const savedById = isActive
    ? new Map(database.savedQueries.map((q) => [q.id, q.statement]))
    : new Map<string, string>();

  const infos = tabs.map((t) => ({
    name: t.name,
    edits: isActive && t === database.tab ? database.livePendingEdits : parkedEditCount(t.uid),
    dirtySaved: isActive && isSavedQueryDirty(t, savedById),
    running: t.running,
  }));

  const connName = database.connections.find((c) => c.id === id)?.name ?? 'this connection';
  const prompt = buildCloseConnPrompt(connName, infos);
  if (!prompt) {
    database.closeConnection(id);
    return;
  }

  const ok = await confirmer.ask(prompt.body, {
    title: prompt.title,
    confirmLabel: prompt.confirmLabel,
    cancelLabel: 'Keep editing',
    danger: true,
  });
  if (!database.openConnIds.includes(id)) return;
  if (!ok) {
    const firstDirtyIdx = infos.findIndex((x) => x.edits > 0 || x.dirtySaved);
    if (database.selectedConnId !== id) {
      await database.openConnection(id);
    }
    if (firstDirtyIdx >= 0 && database.selectedConnId === id && firstDirtyIdx < database.tabs.length) {
      database.switchTab(firstDirtyIdx);
    }
    return;
  }
  database.closeConnection(id);
}
