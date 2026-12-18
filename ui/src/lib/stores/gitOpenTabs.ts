import { safeJsonParse } from '../safeJson.ts';

// The Git page's open repo tabs, persisted per device (moved out of git.svelte.ts).

export interface GitOpenTabsState { openRepoIds: string[]; activeRepoId: string | null; sub: Record<string, string>; }

const OPEN_TABS_KEY = 'otto_git_open_tabs';

export function writeOpenTabs(blob: GitOpenTabsState): void {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(OPEN_TABS_KEY, JSON.stringify(blob));
  } catch {
    /* storage full / unavailable — non-fatal */
  }
}

export function readOpenTabs(): GitOpenTabsState | null {
  if (typeof localStorage === 'undefined') return null;
  let raw: string | null;
  try { raw = localStorage.getItem(OPEN_TABS_KEY); } catch { return null; }
  if (!raw) return null;
  const p = safeJsonParse<Partial<GitOpenTabsState> | null>(raw, null);
  if (!p || typeof p !== 'object') return null;
  return {
    openRepoIds: Array.isArray(p.openRepoIds) ? p.openRepoIds : [],
    activeRepoId: typeof p.activeRepoId === 'string' ? p.activeRepoId : null,
    sub: p.sub && typeof p.sub === 'object' ? p.sub : {},
  };
}
