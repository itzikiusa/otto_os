// Unified outer workbench tab strip helpers (DB connections, Kafka clusters,
// SSH/custom terminals) shared by DatabasePage and ConnectionsPage. Pure
// ordering + batch-close logic, unit-tested in ui/unit/workbenchTabs.test.ts.

import type { Id } from '../api/types';
import type { MenuItem } from '../contextmenu.svelte';

export type WorkbenchTabKind = 'db' | 'kafka' | 'ssh';

export interface WorkbenchTabRef {
  kind: WorkbenchTabKind;
  id: Id;
}

/** Visible tab strip order: DB connections, then Kafka clusters, then SSH/custom terminals. */
export function orderedWorkbenchTabs(
  dbIds: readonly Id[],
  kafkaIds: readonly Id[],
  sshIds: readonly Id[],
): WorkbenchTabRef[] {
  return [
    ...dbIds.map((id): WorkbenchTabRef => ({ kind: 'db', id })),
    ...kafkaIds.map((id): WorkbenchTabRef => ({ kind: 'kafka', id })),
    ...sshIds.map((id): WorkbenchTabRef => ({ kind: 'ssh', id })),
  ];
}

export function sameWorkbenchTab(a: WorkbenchTabRef, b: WorkbenchTabRef): boolean {
  return a.kind === b.kind && a.id === b.id;
}

/** Which tabs a batch-close action targets relative to `target` in `all`. */
export function tabsToClose(
  all: readonly WorkbenchTabRef[],
  target: WorkbenchTabRef,
  mode: 'one' | 'others' | 'right' | 'all',
): WorkbenchTabRef[] {
  if (mode === 'all') return [...all];
  const idx = all.findIndex((t) => sameWorkbenchTab(t, target));
  if (idx < 0) return mode === 'one' ? [target] : [];
  if (mode === 'one') return [all[idx]];
  if (mode === 'others') return all.filter((_, i) => i !== idx);
  return all.slice(idx + 1);
}

export interface WorkbenchTabCloseHandlers {
  /** Currently selected DB connection id, if any — closed last among DB
   *  targets so closing multiple DB tabs never triggers a doomed intermediate
   *  neighbor open. */
  selectedDbId?: Id | null;
  closeDb: (id: Id) => void;
  closeKafka: (id: Id) => void;
  closeSsh: (id: Id) => Promise<void> | void;
}

/** Close a batch of workbench tabs across DB, Kafka and SSH cleanly. */
export async function closeWorkbenchTabs(
  targets: readonly WorkbenchTabRef[],
  handlers: WorkbenchTabCloseHandlers,
): Promise<void> {
  const dbNonSelected: Id[] = [];
  let closeSelectedDb = false;
  const kafkaIds: Id[] = [];
  const sshIds: Id[] = [];
  for (const t of targets) {
    if (t.kind === 'db') {
      if (handlers.selectedDbId && t.id === handlers.selectedDbId) closeSelectedDb = true;
      else dbNonSelected.push(t.id);
    } else if (t.kind === 'kafka') {
      kafkaIds.push(t.id);
    } else {
      sshIds.push(t.id);
    }
  }
  for (const id of dbNonSelected) handlers.closeDb(id);
  if (closeSelectedDb && handlers.selectedDbId) handlers.closeDb(handlers.selectedDbId);
  for (const id of kafkaIds) handlers.closeKafka(id);
  for (const id of sshIds) await handlers.closeSsh(id);
}

/** Unified Close / Close others / Close to the right / Close all items for a tab menu. */
export function workbenchTabCloseMenuItems(
  all: readonly WorkbenchTabRef[],
  target: WorkbenchTabRef,
  handlers: WorkbenchTabCloseHandlers,
  opts: { includeRight?: boolean } = {},
): MenuItem[] {
  const includeRight = opts.includeRight ?? true;
  const idx = all.findIndex((t) => sameWorkbenchTab(t, target));
  const hasOthers = all.length > 1;
  const hasRight = idx >= 0 && idx < all.length - 1;
  const run = (mode: 'one' | 'others' | 'right' | 'all') => () =>
    void closeWorkbenchTabs(tabsToClose(all, target, mode), handlers);
  return [
    { label: 'Close', icon: 'x', action: run('one') },
    { label: 'Close others', disabled: !hasOthers, action: run('others') },
    ...(includeRight ? [{ label: 'Close to the right', disabled: !hasRight, action: run('right') }] : []),
    { label: 'Close all', icon: 'x', action: run('all') },
  ];
}
