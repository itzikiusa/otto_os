import { setContext, tick } from 'svelte';
import type { Session } from '../../lib/api/types';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { toastError } from '../../lib/toastError';
import { ListSelection } from '../../lib/listSelection.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { asThreadSession, isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { threads } from './threadsStore.svelte';
import { markThreadControl } from './threadControlTestId';
import { focusAppContent } from '../../lib/announce.svelte';

export const THREAD_SELECTION = Symbol('thread selection');
export const canSelectThread = (s: Session): boolean => isRuntimeThread(s) || ws.canEditSession(s);

export function setupThreadSelection(pool: () => ReadonlyMap<string, Session>) {
  const sel = new ListSelection();
  let rendered = $state.raw<string[]>([]);
  let busy = $state(false);
  const lookup = (id: string): Session | undefined => {
    const runtime = runtimeThreads.get(id);
    return runtime ? asThreadSession(runtime) : pool().get(id);
  };
  const order = $derived(rendered.filter((id) => {
    const row = lookup(id);
    return row && canSelectThread(row);
  }));
  const rows = $derived([...sel.ids].flatMap((id) => {
    const row = lookup(id);
    return row && canSelectThread(row) ? [row] : [];
  }));
  const all = () => sel.all(order);
  function stop(): void {
    const pane = document.activeElement?.closest('.side-pane-head.selecting')?.closest('[data-testid="threads-sidebar"]');
    sel.stop();
    if (pane) void tick().then(() => {
      const target = pane.querySelector<HTMLElement>('[data-testid="threads-select-toggle"]') ?? pane.querySelector<HTMLElement>('[data-testid="threads-project-filter"]');
      if (target) target.focus();
      else if (pane.isConnected) pane.querySelector<HTMLInputElement>('[data-testid="threads-search"]')?.focus();
      else void focusAppContent();
    });
  }

  function startFromMenu(): void {
    sel.start();
    void tick().then(() => document.querySelector<HTMLInputElement>('[data-testid="threads-select-tools"] input[type="checkbox"]')?.focus());
  }

  function click(e: MouseEvent, s: Session): boolean {
    if (!sel.active && !(e.shiftKey && canSelectThread(s))) return false;
    if (!busy && canSelectThread(s)) {
      if (!sel.active) {
        const focused = threads.focusedSessionId;
        sel.start(focused && order.includes(focused) ? focused : undefined);
      }
      sel.click(e, s.id, order);
    }
    return true;
  }

  function onKey(e: KeyboardEvent): void {
    if (!sel.active || e.defaultPrevented || ctxMenu.open || document.querySelector('[aria-modal="true"]')) return;
    if (!(e.target instanceof HTMLElement) || !e.target.closest('[data-testid="threads-sidebar"]')) return;
    if (e.target.closest('textarea, input:not([type="checkbox"]), [contenteditable="true"]')) return;
    // InboxRow is a button, so Space uses its normal click path.
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'a') {
      e.preventDefault();
      if (!busy) all();
    }
  }

  type BulkAction = keyof typeof import('./threadBulkActions');
  async function run(action: BulkAction): Promise<void> {
    if (busy || rows.length === 0) return;
    const selected = rows;
    busy = true;
    try {
      if (await (await import('./threadBulkActions'))[action](selected)) stop();
    } catch (e) {
      toastError('Couldn’t update selected threads', e);
    } finally {
      busy = false;
    }
  }

  function menu(): MenuItem[] {
    const live = rows.some((s) => !s.archived);
    const unsettled = rows.some((s) => !s.archived && !threads.isSettled(s.id));
    if (live) {
      // SelectionBar opens the shared menu synchronously after calling menu().
      void tick().then(() => {
        const archive = [...document.querySelectorAll<HTMLElement>('.ctx-menu .ctx-label')].find((el) => el.textContent === 'Archive / Close');
        const control = archive?.closest<HTMLElement>('button');
        if (control) control.dataset.testid = 'threads-archive-selected';
      });
    }
    return [
      { label: rows.every((s) => threads.isPinned(s.id)) ? 'Unpin' : 'Pin', icon: 'star', action: () => void run('bulkPinThreads') },
      ...(unsettled ? [{ label: 'Move to History', icon: 'archive', action: () => void run('bulkHistoryThreads') }] : []),
      ...(live ? [{ label: 'Archive / Close', icon: 'x', action: () => void run('bulkArchiveOrCloseThreads') }] : []),
      ...(rows.some((s) => s.archived) ? [{ label: 'Reopen', icon: 'refresh', action: () => void run('bulkReopenThreads') }] : []),
    ];
  }

  const selection = {
    sel, click, onKey, menu, run, all, stop, startFromMenu,
    get busy() { return busy; },
    get count() { return rows.length; },
    get visibleCount() { return order.length; },
    // The bar compares total to count. Include retained hidden selections on
    // both sides so they cannot make a partial visible selection look complete.
    get total() {
      const orderSet = new Set(order);
      return order.length + rows.filter((s) => !orderSet.has(s.id)).length;
    },
    checked: (s: Session) => sel.active && canSelectThread(s) ? sel.has(s.id) : undefined,
    setOrder: (ids: string[]) => { rendered = ids; },
  };
  return setContext(THREAD_SELECTION, selection);
}

export type ThreadSelection = ReturnType<typeof setupThreadSelection>;

export function markSelectionDone(node: HTMLElement): void {
  markThreadControl(node, '[aria-keyshortcuts="Escape"]', 'threads-select-done');
}
