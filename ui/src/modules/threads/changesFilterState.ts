// Pure file-search filter & return-to-search state helpers for
// ThreadChangesTab.svelte (OT-03.30). When a turn opens a changed file that is
// currently hidden by the reviewer's search query, we reveal it without
// permanently wiping the previous query, selection, or scroll position.

export interface FilterRow {
  path: string;
}

export interface SuspendedFileFilter {
  /** Reviewer's previous search query before a turn opened a hidden file. */
  query: string;
  /** File selected while that search query was active (if any). */
  selectedPath: string | null;
  /** Scroll offset of the changed-files list before leaving the filtered view. */
  filesScrollTop: number;
  /** Scroll offset of the diff pane before leaving the filtered view. */
  diffScrollTop: number;
  /** Hidden file currently revealed outside the paused search. */
  revealedPath: string;
}

export interface FileFilterState {
  query: string;
  selectedPath: string | null;
  suspended: SuspendedFileFilter | null;
}

export interface PendingScrollRestore {
  filesScrollTop: number;
  /** Only restored when the previously selected file itself is restored. */
  diffScrollTop: number | null;
  targetPath: string | null;
}

const clampScroll = (n: number): number => (Number.isFinite(n) && n > 0 ? Math.round(n) : 0);

/** Filter rows by a case-insensitive path substring. */
export function filterChangeRows<R extends FilterRow>(rows: readonly R[], query: string): R[] {
  const q = query.trim().toLowerCase();
  return q ? rows.filter((r) => r.path.toLowerCase().includes(q)) : [...rows];
}

/** Capture the reviewer's current filtered position before an intermediate step
 *  such as ambiguous-path disambiguation clears `selectedPath`. */
export function captureFilterAnchor(
  state: FileFilterState,
  scroll: { filesScrollTop: number; diffScrollTop: number },
): SuspendedFileFilter | null {
  if (state.suspended) return state.suspended;
  if (!state.query.trim()) return null;
  return {
    query: state.query,
    selectedPath: state.selectedPath,
    filesScrollTop: clampScroll(scroll.filesScrollTop),
    diffScrollTop: clampScroll(scroll.diffScrollTop),
    revealedPath: '',
  };
}

/** Reveal and select a turn-focused file without permanently losing an active
 *  file search. If a search was already suspended, keep the original anchor
 *  (query, selected file, and scroll offsets) while updating `revealedPath`. */
export function openFocusedFile<R extends FilterRow>(
  state: FileFilterState,
  opts: {
    targetPath: string;
    rows: readonly R[];
    filesScrollTop: number;
    diffScrollTop: number;
    preCapturedAnchor?: SuspendedFileFilter | null;
  },
): FileFilterState {
  const visible = filterChangeRows(opts.rows, state.query);
  if (visible.some((r) => r.path === opts.targetPath)) {
    return {
      query: state.query,
      selectedPath: opts.targetPath,
      suspended: state.suspended ? { ...state.suspended, revealedPath: opts.targetPath } : null,
    };
  }

  // File is hidden by the active search filter: pause the search and remember
  // where the reviewer was so "Back" restores query, file, and scroll.
  if (state.query.trim()) {
    const anchor = state.suspended ?? opts.preCapturedAnchor ?? {
      query: state.query,
      selectedPath: state.selectedPath,
      filesScrollTop: clampScroll(opts.filesScrollTop),
      diffScrollTop: clampScroll(opts.diffScrollTop),
      revealedPath: opts.targetPath,
    };
    return {
      query: '',
      selectedPath: opts.targetPath,
      suspended: { ...anchor, revealedPath: opts.targetPath },
    };
  }

  return {
    query: state.query,
    selectedPath: opts.targetPath,
    suspended: state.suspended ? { ...state.suspended, revealedPath: opts.targetPath } : null,
  };
}

/** Restore a suspended search filter, selecting the original file (or the first
 *  remaining match if that file disappeared) and returning the scroll offsets
 *  to re-apply once rendered. */
export function restoreSuspendedFilter<R extends FilterRow>(
  state: FileFilterState,
  rows: readonly R[],
): { state: FileFilterState; scroll: PendingScrollRestore | null } {
  const saved = state.suspended;
  if (!saved) return { state, scroll: null };
  const matching = filterChangeRows(rows, saved.query);
  const keptOriginal = saved.selectedPath !== null && matching.some((r) => r.path === saved.selectedPath);
  const nextSelected = keptOriginal ? saved.selectedPath : (matching[0]?.path ?? null);
  return {
    state: {
      query: saved.query,
      selectedPath: nextSelected,
      suspended: null,
    },
    scroll: {
      filesScrollTop: clampScroll(saved.filesScrollTop),
      diffScrollTop: keptOriginal ? clampScroll(saved.diffScrollTop) : null,
      targetPath: nextSelected,
    },
  };
}

/** Forget the suspended search and keep the currently revealed file list. */
export function dismissSuspendedFilter(state: FileFilterState): FileFilterState {
  if (!state.suspended) return state;
  return { ...state, suspended: null };
}

/** Manual user edits to the search input supersede any paused search anchor. */
export function updateUserFilterQuery(state: FileFilterState, nextQuery: string): FileFilterState {
  return {
    ...state,
    query: nextQuery,
    suspended: null,
  };
}

/** Keep a valid selection as the visible list changes. */
export function reconcileSelection<R extends FilterRow>(
  filteredRows: readonly R[],
  selectedPath: string | null,
): string | null {
  if (filteredRows.length === 0) return null;
  if (selectedPath && filteredRows.some((r) => r.path === selectedPath)) return selectedPath;
  return filteredRows[0].path;
}
