// Pure tab-close discard confirmation copy for QueryEditor: guards both
// un-applied result-grid edits and unsaved edits to linked saved queries.
import { plural } from '../../lib/plural.ts';
import { runningNote } from './conn-close-prompt.ts';
import type { QueryTab } from '../../lib/stores/database/model.ts';

/** A closed query tab, enough to reopen it (⇧⌥⌘W). */
export interface ClosedTabPayload {
  name: string;
  statement: string;
  vars: QueryTab['vars'];
  timeout_ms: number | null;
  mask: boolean;
  savedQueryId?: string;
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
