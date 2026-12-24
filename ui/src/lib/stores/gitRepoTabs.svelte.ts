// The Git page's open repository tabs: which are open, the active one, each
// one's sub-tab, and the ones closed lately. `GitStore` (git.svelte.ts) extends
// this with the repos, their status and fetching.
import type { Repo } from '../api/types';
import { isBroadNonProjectRootClient } from '../fileUri';
import { wipEnded } from '../wipEnd';
import { readOpenTabs, writeOpenTabs } from './gitOpenTabs';

/** Sub-tab inside an open repo: Changes, History ('graph'), Pull requests, Review. */
export type GitSubTab = 'changes' | 'graph' | 'prs' | 'review';
export interface ClosedRepoTab { repoId: string; index: number; sub: string; }

function normSubTab(sub: string | null | undefined): string {
  return sub == null || sub === 'history' || sub === 'focus' ? DEFAULT_SUB : sub;
}

const DEFAULT_SUB: GitSubTab = 'graph';
export const isBroadRepo = (r: { path?: string | null }): boolean => Boolean(r.path) && isBroadNonProjectRootClient(r.path);

export abstract class GitRepoTabs {
  abstract allRepos: Repo[];
  abstract allReposLoaded: boolean;
  /** `repoId` became the active tab (already saved as such). */
  protected abstract arrived(repoId: string): void;

  // ── Git page top-level repo tabs (GitKraken-style, workspace-independent) ──
  // The set of repos the user has OPEN as tabs, the active one, and each repo's
  // last-used sub-tab. Persisted globally so it survives reloads/restarts.
  openRepoIds: string[] = $state.raw([]);
  /** Most-recently-closed repo tabs (for Reopen closed tab in tab menu & ⌘K). */
  closedRepoTabs: ClosedRepoTab[] = $state.raw([]);
  activeRepoId: string | null = $state(null);
  subTab: Record<string, string> = $state.raw({});
  /** Restore open tabs from localStorage, preserving any tabs opened in memory
   *  before bootstrap completed and dropping missing or broad non-project ids. */
  restoreOpenTabs(): void {
    const live = new Set(this.allRepos.filter((r) => !isBroadRepo(r)).map((r) => r.id));
    const persisted = readOpenTabs();
    const seen = new Set<string>();
    const ids = [...(persisted?.openRepoIds ?? []), ...this.openRepoIds].filter(
      (id) => live.has(id) && !seen.has(id) && (seen.add(id), true),
    );
    const sub: Record<string, string> = {};
    for (const id of ids) sub[id] = normSubTab(this.subTab[id] ?? persisted?.sub?.[id]);
    const memActive = this.activeRepoId;
    this.openRepoIds = ids;
    this.subTab = sub;
    const wanted = memActive && ids.includes(memActive) ? memActive : persisted?.activeRepoId;
    this.activeRepoId = wanted && ids.includes(wanted) ? wanted : (ids[0] ?? null);
    this.persistOpenTabs();
  }

  /** Open `repoId` as a tab (hydrating saved tabs first if bootstrap hasn't run). */
  openRepoTab(repoId: string, sub?: string, atIndex?: number): void {
    if (!this.allReposLoaded && this.openRepoIds.length === 0) {
      const persisted = readOpenTabs();
      if (persisted) {
        this.openRepoIds = persisted.openRepoIds;
        this.subTab = { ...persisted.sub };
      }
    }
    if (this.closedRepoTabs.some((x) => x.repoId === repoId)) {
      this.closedRepoTabs = this.closedRepoTabs.filter((x) => x.repoId !== repoId);
    }
    if (!this.openRepoIds.includes(repoId)) {
      if (atIndex != null) {
        const next = [...this.openRepoIds];
        next.splice(Math.max(0, Math.min(atIndex, next.length)), 0, repoId);
        this.openRepoIds = next;
      } else {
        this.openRepoIds = [...this.openRepoIds, repoId];
      }
    }
    if (this.subTab[repoId] == null || sub) this.subTab = { ...this.subTab, [repoId]: normSubTab(sub) };
    this.arrive(repoId);
  }

  private arrive(repoId: string): void {
    this.activeRepoId = repoId;
    this.persistOpenTabs();
    this.arrived(repoId);
  }

  /** Close a repo tab; record it for reopen and pick a sensible neighbour as the new active tab. */
  closeRepoTab(repoId: string): void {
    const idx = this.openRepoIds.indexOf(repoId);
    if (idx === -1) return;
    const prevSub = this.subTabFor(repoId);
    this.closedRepoTabs = [
      { repoId, index: idx, sub: prevSub },
      ...this.closedRepoTabs.filter((x) => x.repoId !== repoId),
    ].slice(0, 20);
    wipEnded(repoId);
    this.openRepoIds = this.openRepoIds.filter((id) => id !== repoId);
    const { [repoId]: _drop, ...rest } = this.subTab;
    this.subTab = rest;
    if (this.activeRepoId === repoId) {
      // Prefer the previous tab, else the next, else none.
      this.activeRepoId =
        this.openRepoIds[Math.min(idx, this.openRepoIds.length - 1)] ?? null;
    }
    this.persistOpenTabs();
  }

  /** Most-recently-closed repo tab that still exists and is not currently open. */
  get lastClosedRepoTab(): ClosedRepoTab | null {
    for (const entry of this.closedRepoTabs) {
      if (this.openRepoIds.includes(entry.repoId)) continue;
      if (this.allRepos.some((r) => r.id === entry.repoId)) return entry;
    }
    return null;
  }

  /** Reopen the most recently closed repo tab at its previous position and sub-tab. */
  reopenLastClosedRepoTab(): string | null {
    const entry = this.lastClosedRepoTab;
    if (!entry) return null;
    this.closedRepoTabs = this.closedRepoTabs.filter((x) => x.repoId !== entry.repoId);
    this.openRepoTab(entry.repoId, entry.sub, entry.index);
    return entry.repoId;
  }

  /** Activate an already-open repo tab. */
  activateRepoTab(repoId: string): void {
    if (!this.openRepoIds.includes(repoId)) return;
    this.arrive(repoId);
  }

  /** Move `repoId` to the position currently held by `targetIdx` (drag-reorder). */
  reorderRepoTab(repoId: string, targetIdx: number): void {
    const from = this.openRepoIds.indexOf(repoId);
    if (from === -1) return;
    const next = [...this.openRepoIds];
    next.splice(from, 1);
    const clamped = Math.max(0, Math.min(targetIdx, next.length));
    next.splice(clamped, 0, repoId);
    this.openRepoIds = next;
    this.persistOpenTabs();
  }

  /** Set the active sub-tab for a repo (changes/graph/prs/review). */
  setSubTab(repoId: string, sub: string): void {
    this.subTab = { ...this.subTab, [repoId]: normSubTab(sub) };
    this.persistOpenTabs();
  }

  /** The currently-active sub-tab for a repo (default 'graph'; a legacy
   *  'history' normalizes to 'graph'). */
  subTabFor(repoId: string): string {
    return normSubTab(this.subTab[repoId]);
  }

  private persistOpenTabs(): void {
    writeOpenTabs({ openRepoIds: this.openRepoIds, activeRepoId: this.activeRepoId, sub: this.subTab });
  }
}
