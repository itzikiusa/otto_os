// Pure helpers for IDE tab cycling, drag-to-reorder, Close-to-the-right, and
// split-pane jump routing. Kept rune-free so `node --test` tests them directly.

export type IdeEditorPane = 'primary' | 'split';

/** Cycle to the next (`+1`) or previous (`-1`) open tab, wrapping around. */
export function cycleTabPath(
  tabs: readonly { path: string }[],
  activePath: string | null,
  delta: 1 | -1,
): string | null {
  if (tabs.length === 0) return null;
  if (tabs.length === 1) return tabs[0].path;
  const idx = activePath ? tabs.findIndex((t) => t.path === activePath) : -1;
  if (idx < 0) return tabs[0].path;
  return tabs[(idx + delta + tabs.length) % tabs.length].path;
}

/** Return a new tab list with `fromPath` moved to `toPath`'s slot (no-op if invalid). */
export function reorderTabs<T extends { path: string }>(
  tabs: readonly T[],
  fromPath: string,
  toPath: string,
): T[] {
  if (!fromPath || !toPath || fromPath === toPath) return [...tabs];
  const fromIdx = tabs.findIndex((t) => t.path === fromPath);
  const toIdx = tabs.findIndex((t) => t.path === toPath);
  if (fromIdx < 0 || toIdx < 0) return [...tabs];
  const next = [...tabs];
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

/** Partition tabs for "Close to the right" of `anchorPath`: preserves tabs at or
 *  left of `anchorPath`, plus any pinned or dirty tabs to its right. */
export function closeRightTabPartition<T extends { path: string; pinned?: boolean }>(
  tabs: readonly T[],
  anchorPath: string,
  isDirty: (t: T) => boolean,
): { kept: T[]; closing: string[] } {
  const anchorIdx = tabs.findIndex((t) => t.path === anchorPath);
  if (anchorIdx < 0 || anchorIdx === tabs.length - 1) {
    return { kept: [...tabs], closing: [] };
  }
  const kept: T[] = [];
  const closing: string[] = [];
  tabs.forEach((t, i) => {
    if (i <= anchorIdx || t.pinned || isDirty(t)) kept.push(t);
    else closing.push(t.path);
  });
  return { kept, closing };
}

/** Decide whether `pane` should consume `jumpRequest`. When the same file is open
 *  in both primary and split panes, only the focused pane jumps; otherwise whichever
 *  pane shows `jump.path` consumes it. */
export function resolvePaneJump(
  jump: { path: string; line: number; col: number; seq: number } | null,
  panePath: string,
  otherPanePath: string | null,
  pane: IdeEditorPane,
  focusedPane: IdeEditorPane,
): { line: number; column: number; seq: number } | null {
  if (!jump || jump.path !== panePath) return null;
  if (otherPanePath === panePath && focusedPane !== pane) return null;
  return { line: jump.line, column: jump.col, seq: jump.seq };
}
