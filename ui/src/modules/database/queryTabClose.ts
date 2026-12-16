// Pure tab-strip helpers for QueryEditor: the tab-close discard confirmation
// copy (un-applied grid edits, unsaved saved queries), the reopen stack, and
// moving a tab.
import { plural } from '../../lib/plural.ts';
import { runningNote } from '../../lib/database/conn-close-prompt.ts';
import type { QueryTab } from '../../lib/stores/database/model.ts';

/** A closed query tab, enough to reopen it (⇧⌥⌘W). */
export interface ClosedTabPayload {
  name: string;
  statement: string;
  vars: QueryTab['vars'];
  timeout_ms: number | null;
  mask: boolean;
  savedQueryId?: string;
  savedBase?: string;
  mode?: QueryTab['mode'];
  builder?: QueryTab['builder'];
  continue_on_error?: boolean;
  viewMode: QueryTab['viewMode'];
  agent: QueryTab['agent'];
  uid: string;
}

/** Reopen stacks by connection id. Module scope on purpose: the query editor
 *  is unmounted by the Structure / Builder / Diagram views, and one editor
 *  serves every connection — a tab closed on dev must never reopen on prod. */
const closedTabStacks = new Map<string, ClosedTabPayload[]>();
const MAX_CLOSED = 10;

/** Push closed tabs onto `connId`'s reopen stack (the oldest fall out past 10). */
export function pushClosedTabs(connId: string, tabs: readonly ClosedTabPayload[]): void {
  if (tabs.length) closedTabStacks.set(connId, [...(closedTabStacks.get(connId) ?? []), ...tabs].slice(-MAX_CLOSED));
}

/** Take the most recently closed tab of `connId`, or null. */
export function popClosedTab(connId: string): ClosedTabPayload | null {
  const stack = closedTabStacks.get(connId) ?? [];
  closedTabStacks.set(connId, stack.slice(0, -1));
  return stack[stack.length - 1] ?? null;
}

export const closedTabCount = (connId: string): number => closedTabStacks.get(connId)?.length ?? 0;

export interface DiscardPrompt {
  title: string;
  body: string;
  confirmLabel?: string;
}

/** {@link discardPrompt}, also asking when `running` closing tabs still run a query. */
export function discardConfirmPrompt(unappliedEdits: number, dirtySavedNames: readonly string[], running = 0): DiscardPrompt | null {
  const base = discardPrompt(unappliedEdits, dirtySavedNames);
  if (!running) return base;
  if (base) return { ...base, body: `${base.body} ${runningNote(running)}` };
  return { title: running === 1 ? 'Stop the running query?' : `Stop ${running} running queries?`, body: runningNote(running), confirmLabel: 'Close & stop' };
}

/** Build the confirmation dialog copy when closing query tabs would discard
 *  un-applied grid edits or unsaved edits to linked saved queries, or null
 *  when nothing would be lost. */
function discardPrompt(
  unappliedEdits: number,
  dirtySavedNames: readonly string[],
): DiscardPrompt | null {
  const dirty = dirtySavedNames.length;
  if (unappliedEdits === 0 && dirty === 0) return null;
  if (unappliedEdits > 0 && dirty === 0) {
    return {
      title: `Discard ${plural(unappliedEdits, 'change')}?`,
      body: `${plural(unappliedEdits, 'un-applied change')} in the results ${unappliedEdits === 1 ? 'is' : 'are'} not saved to the database and will be lost.`,
    };
  }
  if (unappliedEdits === 0 && dirty === 1) {
    const name = dirtySavedNames[0] || 'Saved query';
    return {
      title: `Discard edits to “${name}”?`,
      body: `Changes to the saved query “${name}” haven’t been saved and will be lost.`,
    };
  }
  if (unappliedEdits === 0) {
    const label = plural(dirty, 'saved query', 'saved queries');
    return {
      title: `Discard edits to ${label}?`,
      body: `Changes to ${label} haven’t been saved and will be lost.`,
    };
  }
  const savedPart =
    dirty === 1
      ? `unsaved edits to “${dirtySavedNames[0] || 'Saved query'}”`
      : `unsaved edits to ${plural(dirty, 'saved query', 'saved queries')}`;
  return {
    title: 'Discard unsaved changes?',
    body: `${plural(unappliedEdits, 'un-applied change')} in the results and ${savedPart} will be lost.`,
  };
}

/** Move query tab `from` to index `to` (drag or the tab menu, C-146); pinned
 *  tabs stay in front and the active tab stays active. Persists via switchTab. */
export function moveTab(db: { tabs: QueryTab[]; activeTab: number; switchTab(i: number): void }, from: number, to: number): void {
  const t = db.tabs[from];
  const active = db.tabs[db.activeTab];
  if (!t || from === to || to < 0 || to >= db.tabs.length) return;
  const next = db.tabs.filter((x) => x !== t);
  next.splice(to, 0, t);
  db.tabs = [...next.filter((x) => x.pinned), ...next.filter((x) => !x.pinned)];
  db.activeTab = Math.max(0, db.tabs.indexOf(active));
  db.switchTab(db.activeTab);
}

const TAB_DRAG = 'application/x-otto-db-tab';
/** Drag-and-drop handlers for query tab `i` (spread onto the tab element). */
export function tabDrag(i: number, move: (from: number, to: number) => void) {
  return {
    ondragstart: (e: DragEvent) => e.dataTransfer?.setData(TAB_DRAG, String(i)),
    ondragover: (e: DragEvent) => { if (e.dataTransfer?.types.includes(TAB_DRAG)) e.preventDefault(); },
    ondrop: (e: DragEvent) => {
      const from = e.dataTransfer?.getData(TAB_DRAG);
      if (!from) return;
      e.preventDefault();
      move(Number(from), i);
    },
  };
}
