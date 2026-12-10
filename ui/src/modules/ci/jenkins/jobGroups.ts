// The jobs pane's groups above the tree (DESIGN §3): Waiting for input,
// Pinned, Recent, then All jobs. Pure: the pane's flat rows for the virtual
// list from what the console holds — no request, O(n) in the entries, so a
// keystroke in the filter stays well under a frame for a few hundred jobs.
import type { JenkinsBuildSummary } from '../../../lib/api/types';
import { jobLabel } from './jenkinsModel';
import type { JobGroup } from './jenkinsViewState';

/** One row of a group: a job, with the build it opens and shows. */
export interface GroupEntry {
  job: string;
  /** The build a click opens (Waiting: the paused one); absent = the newest. */
  number?: number | null;
  build?: JenkinsBuildSummary | null;
  /** Replaces the status word in the meta line ("Waiting for input"). */
  note?: string;
  /** Trailing time, epoch ms. */
  at?: number;
  /** Another connection's name: the entry lives there (a click switches). */
  where?: string;
  /** That connection's id. */
  controller?: string;
}

export type GroupRow =
  | { kind: 'group'; key: string; group: JobGroup; label: string; count: number | null; open: boolean; depth: 0 }
  | { kind: 'entry'; key: string; group: Exclude<JobGroup, 'all'>; entry: GroupEntry; depth: 0 };

export const GROUP_LABEL: Record<JobGroup, string> = {
  waiting: 'Waiting for input',
  pinned: 'Pinned',
  recent: 'Recent',
  all: 'All jobs',
};

/** The rows above the tree, and the All jobs header. A group with no entry
 *  (or none matching the filter) is left out; while a filter is typed every
 *  group shows its matches, collapsed or not. Recent leaves out pinned jobs
 *  (they are one group up). */
export function groupRows(
  groups: { waiting: readonly GroupEntry[]; pinned: readonly GroupEntry[]; recent: readonly GroupEntry[] },
  collapsed: ReadonlySet<JobGroup>,
  filter: string,
  allCount: number | null,
): { head: GroupRow[]; allOpen: boolean } {
  const q = filter.trim().toLowerCase();
  const match = (e: GroupEntry) => !q || jobLabel(e.job).toLowerCase().includes(q);
  const pinnedJobs = new Set(groups.pinned.map((e) => e.job));
  const head: GroupRow[] = [];
  const add = (group: Exclude<JobGroup, 'all'>, list: readonly GroupEntry[]) => {
    const hits = list.filter(match);
    if (!hits.length) return;
    const open = !!q || !collapsed.has(group);
    head.push({ kind: 'group', key: `g:${group}`, group, label: GROUP_LABEL[group], count: hits.length, open, depth: 0 });
    if (open) for (const entry of hits) head.push({ kind: 'entry', key: `${group}:${entry.controller ? `${entry.controller}|` : ''}${entry.job}#${entry.number ?? ''}`, group, entry, depth: 0 });
  };
  add('waiting', groups.waiting);
  add('pinned', groups.pinned);
  add('recent', groups.recent.filter((e) => !pinnedJobs.has(e.job)));
  const allOpen = !!q || !collapsed.has('all');
  // With nothing above it the All jobs header is noise: the tree is the pane.
  if (head.length) head.push({ kind: 'group', key: 'g:all', group: 'all', label: GROUP_LABEL.all, count: allCount, open: allOpen, depth: 0 });
  return { head, allOpen: allOpen || !head.length };
}
