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

/** Repos kept in LRU memory (background repos trimmed to BACKGROUND_MAX_COMMITS). */
const MAX_REPOS = 2;
/** Commits kept per active snapshot (~4 MB). */
export const MAX_COMMITS = 20_000;
/** Commits kept for inactive/background repo snapshots (pages back in on focus). */
const BACKGROUND_MAX_COMMITS = 500;
const snapshots = new Map<string, GraphSnapshot>();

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
      sidebarState: prev?.sidebarState,
      ...snap,
    };
    snapshots.delete(repoId);
    snapshots.set(repoId, merged);
    // Trim background repo snapshots to BACKGROUND_MAX_COMMITS so switching tabs
    // doesn't pin 20k-commit arrays for repos off-screen.
    for (const [id, s] of snapshots) {
      if (id !== repoId && s.commits.length > BACKGROUND_MAX_COMMITS) {
        snapshots.set(id, {
          ...s,
          commits: s.commits.slice(0, BACKGROUND_MAX_COMMITS),
          hasMore: true,
          skipCursor: Math.min(s.skipCursor, BACKGROUND_MAX_COMMITS),
        });
      }
    }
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
