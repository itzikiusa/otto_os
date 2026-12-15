// Per-repo snapshot of what the Git graph last loaded, so a remount (repo tab
// switch, sub-tab switch, leaving the conflict resolver) paints the previous
// graph IMMEDIATELY and then revalidates through the cheap `/refs` fingerprint
// (stale-while-revalidate) — instead of re-reading `log --all -n 10000`,
// stashes, worktrees and submodules from scratch every time.
//
// Plain module state, not runes: the graph copies a snapshot into its own
// `$state.raw` on mount and writes the latest values back as they change.
import type { CommitInfo, RefsResp, StashInfo, SubmoduleInfo, WorktreeInfo } from '../../lib/api/types';

export interface GraphSidebarState {
  localOpen: boolean;
  remoteOpen: boolean;
  tagsOpen: boolean;
  collapsedFolders: string[];
  filter: string;
}

export interface GraphUiState {
  scrollTop?: number;
  selectedSha?: string | null;
  wipSelected?: boolean;
  summaryOnly?: boolean;
  sidebarState?: GraphSidebarState;
}

export interface GraphSnapshot extends GraphUiState {
  refs: RefsResp;
  commits: CommitInfo[];
  stashes: StashInfo[];
  stashesKnown: boolean;
  worktrees: WorktreeInfo[];
  submodules: SubmoduleInfo[];
  hasMore: boolean;
  skipCursor: number;
}

/** Repos kept in LRU memory. */
const MAX_REPOS = 12;
/** Commits kept per active snapshot (~4 MB). */
export const MAX_COMMITS = 20_000;
/** Keep a small first page plus enough rows to restore a deep selection and
 * the visible window. At the graph's smallest pitch a desktop viewport and
 * overscan fit in 100 rows. The same 20k upper bound still applies. */
const BACKGROUND_PAGE = 500;
const snapshots = new Map<string, GraphSnapshot>();
let activeRepo: string | null = null;

function trimBackground(repoId: string): void {
  const s = snapshots.get(repoId);
  if (!s || s.commits.length <= BACKGROUND_PAGE) return;
  const visibleEnd = Math.ceil((s.scrollTop ?? 0) / 32) + 100;
  const selected = s.selectedSha ? s.commits.findIndex(c => c.sha === s.selectedSha) : -1;
  const keep = Math.max(BACKGROUND_PAGE, visibleEnd, selected + 1);
  if (keep >= s.commits.length) return;
  snapshots.set(repoId, {
    ...s, commits: s.commits.slice(0, keep), hasMore: true, skipCursor: Math.min(s.skipCursor, keep),
  });
}

export const graphCache = {
  /** Read without mutating LRU order (safe inside mount / UI restore). */
  peek(repoId: string): GraphSnapshot | undefined {
    return snapshots.get(repoId);
  },
  get(repoId: string): GraphSnapshot | undefined {
    const s = snapshots.get(repoId);
    if (s) {
      snapshots.delete(repoId);
      snapshots.set(repoId, s);
    }
    return s;
  },
  set(repoId: string, snap: GraphSnapshot): void {
    // Cap what a snapshot keeps: a user who paged a huge repo to 100k commits
    // must not pin ~20 MB per tab. A restored, truncated history just pages
    // back in from the cut (hasMore + skip cursor follow the cut).
    const prev = snapshots.get(repoId);
    if (snap.commits.length > MAX_COMMITS) {
      snap = { ...snap, commits: snap.commits.slice(0, MAX_COMMITS), hasMore: true, skipCursor: MAX_COMMITS };
    }
    const merged: GraphSnapshot = {
      scrollTop: prev?.scrollTop,
      selectedSha: prev?.selectedSha,
      wipSelected: prev?.wipSelected,
      summaryOnly: prev?.summaryOnly,
      sidebarState: prev?.sidebarState,
      ...snap,
    };
    snapshots.delete(repoId);
    snapshots.set(repoId, merged);
    // Only scan the outgoing history once, never on a routine status refresh.
    if (activeRepo && activeRepo !== repoId) trimBackground(activeRepo);
    activeRepo = repoId;
    while (snapshots.size > MAX_REPOS) {
      const oldest = snapshots.keys().next().value!;
      snapshots.delete(oldest);
    }
  },
  /** Update UI state fields (scrollTop, selection, sidebar folders/filter) on a cached snapshot. */
  patchUi(repoId: string, patch: GraphUiState): void {
    const cur = snapshots.get(repoId);
    if (!cur) return;
    Object.assign(cur, patch);
  },
  drop(repoId: string): void {
    snapshots.delete(repoId);
  },
};
