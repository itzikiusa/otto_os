// The Agents list's filter menu (Select is in it too), and what its button says about the order.
// Pure: AgentsInbox passes the current choice and what each item does.
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { OrderMode } from '../../lib/stores/sessionOrder';
import { SESSION_GROUPING_LABELS, type SessionGrouping } from './agentsInbox.ts';

export interface AgentsSort {
  /** `single` lists one workspace; the others belong to All workspaces. */
  grouping: SessionGrouping | 'single';
  mode: OrderMode;
  hideThreads: boolean;
}

export function sortLabel({ grouping, mode, hideThreads }: AgentsSort): string {
  const byTime = mode === 'recent' ? 'Recent activity' : 'Newest first';
  const order = grouping === 'single'
    ? mode === 'manual' ? 'Manual order' : mode === 'tokens' ? 'Sorted by tokens' : byTime
    : grouping === 'none' ? byTime : `Grouped by ${SESSION_GROUPING_LABELS[grouping].toLowerCase()}`;
  return (hideThreads ? 'threads hidden · ' : '') + order;
}

export function sortMenuItems(
  { grouping, mode, hideThreads, needsOnly, canUsage, selecting }: AgentsSort & {
    needsOnly: boolean;
    canUsage: boolean;
    /** Select mode is on; null while no listed session can be selected. */
    selecting: boolean | null;
  },
  act: {
    setMode: (mode: OrderMode) => void;
    reset: () => void;
    groupBy: (by: SessionGrouping) => void;
    needsOnly: (on: boolean) => void;
    hideThreads: (on: boolean) => void;
    select: (on: boolean) => void;
  },
): MenuItem[] {
  const sort = (to: OrderMode, label: string, title?: string): MenuItem => ({ label: `Sort: ${label}`, title, checked: mode === to, action: () => act.setMode(to) });
  const sorts = [
    sort('fixed', 'Newest first', 'Rows keep their place'),
    sort('recent', 'Recent activity', 'Rows move when an agent starts, stops or asks'),
  ];
  const order: MenuItem[] = grouping === 'single'
    ? [
        ...sorts,
        sort('manual', 'Manual order (drag rows)'),
        ...(canUsage ? [sort('tokens', 'Tokens (most first, 30 days)')] : []),
        { label: 'Reset to newest first', icon: 'refresh', disabled: mode === 'fixed', action: act.reset },
      ]
    : [
        ...(Object.keys(SESSION_GROUPING_LABELS) as SessionGrouping[]).map((by) => ({
          label: `Group by ${SESSION_GROUPING_LABELS[by]}`, checked: grouping === by, action: () => act.groupBy(by),
        })),
        ...(grouping === 'workspace' ? [] : [{ separator: true }, ...sorts]),
      ];
  return [
    { label: 'Only what needs you', checked: needsOnly, action: () => act.needsOnly(!needsOnly) },
    { label: 'Hide threads', checked: hideThreads, title: 'Show only terminal sessions in Agents', action: () => act.hideThreads(!hideThreads) },
    { separator: true },
    ...order,
    ...(selecting === null ? [] : [
      { separator: true },
      selecting
        ? { label: 'Done selecting', icon: 'check', action: () => act.select(false) }
        : { label: 'Select sessions', icon: 'square', title: 'Pick sessions to tile, archive or delete', action: () => act.select(true) },
    ]),
  ];
}
