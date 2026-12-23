// Open pull-request tabs of the PR workspace, per repository.
//
// The Pull requests tab of a repo is a table of its pull requests; an opened
// one is a split view: the PR list on the start side, the open PRs as tabs on
// the other (T3-style). Which PRs are open, which one is in front, and whether
// it or the table is on screen (`shown`) outlives a reload and a repo-tab
// switch, so it lives here (persisted per repo) rather than in the component.
// A PR deep link (#/git/<repo>/pr/<n>) opens its PR here; GitPage then drops
// the route.
import { safeJsonParseObject } from '../../lib/safeJson';
import { prTabsAfterClose, prTabsAfterOpen, type PrTabs } from './prTabs';
import { bindPullRequestSelection } from '../../lib/prSelection';
import { api } from '../../lib/api/client';
import type { PrListResp } from '../../lib/api/types';
import { prListCache, prListKey } from './pr-cache';

const KEY = 'otto_pr_tabs_v1';
/** Tabs kept per repo; the oldest background tab is dropped past this. */
export const MAX_PR_TABS = 12;

/** The tabs, and whether the front one is on screen (else the table is).
 *  Tabs saved before the table existed have no `shown`: they open on it. */
export type PrTabsShown = PrTabs & { shown?: boolean };

function load(): Record<string, PrTabsShown> {
  try {
    const raw = safeJsonParseObject<Record<string, PrTabsShown>>(localStorage.getItem(KEY), {});
    const out: Record<string, PrTabsShown> = {};
    for (const [repo, t] of Object.entries(raw ?? {})) {
      if (!t || !Array.isArray(t.open)) continue;
      const open = t.open.filter((n) => Number.isInteger(n) && n > 0);
      out[repo] = { open, active: open.includes(t.active as number) ? t.active : (open[0] ?? null), shown: t.shown === true && open.length > 0 };
    }
    return out;
  } catch {
    return {};
  }
}

type TabEditor = { dirty: (n: number) => boolean; close: (n: number) => void };

class PrWorkspaceStore {
  // Keep keyboard closes and automatic eviction subject to the editor’s
  // draft protection. No editor is mounted while the page loads.
  #editors = new Map<string, TabEditor>();
  bindEditor(repoId: string, editor: TabEditor): () => void {
    this.#editors.set(repoId, editor);
    return () => {
      if (this.#editors.get(repoId) === editor) this.#editors.delete(repoId);
    };
  }

  requestClose(repoId: string, n: number): void {
    const editor = this.#editors.get(repoId);
    if (editor) editor.close(n);
    else this.close(repoId, n);
  }

  byRepo: Record<string, PrTabsShown> = $state(load());
  /** Open pull requests per repository, once the whole open list was read
   *  (PrList). Absent while unknown: the page's tab then shows no count. */
  openCount: Record<string, number> = $state.raw({});
  setOpenCount(repoId: string, n: number): void {
    if (this.openCount[repoId] !== n) this.openCount = { ...this.openCount, [repoId]: n };
  }

  #counted = new Set<string>();
  /** The count before the list was ever shown: one quiet read per repository,
   *  kept as the list's first answer. Too many for a page, or a forge that
   *  doesn't answer: no count, and the list itself says why. */
  async readOpenCount(repoId: string): Promise<void> {
    if (this.#counted.has(repoId)) return;
    this.#counted.add(repoId);
    const key = prListKey(repoId, 'open', 1);
    try {
      const hit = prListCache.get(key)?.value;
      const r = hit ?? (await api.bg.get<PrListResp>(`/repos/${repoId}/prs?state=open&page=1&per_page=50`));
      if (!hit) prListCache.set(key, r);
      if (!r.has_more && this.openCount[repoId] === undefined) this.setOpenCount(repoId, r.items.length);
    } catch {
      /* the list reports it when it is opened */
    }
  }

  /** A deep link asked for this PR: on a phone the workspace pushes it (once). */
  revealed = $state<string | null>(null);

  tabs(repoId: string): PrTabsShown {
    return this.byRepo[repoId] ?? { open: [], active: null };
  }

  /** The pull request on screen; null while the table is. */
  front(repoId: string): number | null {
    const t = this.tabs(repoId);
    return t.shown ? t.active : null;
  }

  /** Back to the table; the open tabs (and their drafts) stay. */
  showTable(repoId: string): void {
    if (this.tabs(repoId).shown) this.#set(repoId, this.tabs(repoId), false);
  }

  /** `shown` stays as it was unless given; without a front tab it is the table. */
  #set(repoId: string, t: PrTabs, shown = this.tabs(repoId).shown): void {
    this.byRepo = { ...this.byRepo, [repoId]: { open: t.open, active: t.active, shown: !!shown && t.active !== null } };
    try {
      localStorage.setItem(KEY, JSON.stringify(this.byRepo));
    } catch {
      /* blocked storage: tabs just don't persist */
    }
  }

  /** Open PR `n` (a background open keeps what is on screen: the current tab, or the table). */
  open(repoId: string, n: number, background = false): void {
    this.#set(repoId, prTabsAfterOpen(this.tabs(repoId), [n], background, MAX_PR_TABS, this.#editors.get(repoId)?.dirty), background ? undefined : true);
  }

  /** A deep link: open PR `n` and show it, not the list, on a phone. */
  reveal(repoId: string, n: number): void {
    this.open(repoId, n);
    this.revealed = repoId;
  }

  /** Open several at once; the first one comes to the front. */
  openMany(repoId: string, ns: number[]): void {
    if (ns.length === 0) return;
    this.#set(repoId, prTabsAfterOpen(this.tabs(repoId), ns, false, MAX_PR_TABS, this.#editors.get(repoId)?.dirty), true);
  }

  activate(repoId: string, n: number): void {
    const t = this.tabs(repoId);
    if (t.open.includes(n) && this.front(repoId) !== n) this.#set(repoId, { ...t, active: n }, true);
  }

  close(repoId: string, n: number): void {
    this.#set(repoId, prTabsAfterClose(this.tabs(repoId), n));
  }

  closeOthers(repoId: string, keep: number): void {
    this.#set(repoId, { open: [keep], active: keep });
  }

  closeAll(repoId: string): void {
    this.#set(repoId, { open: [], active: null });
  }
}

export const prWorkspace = new PrWorkspaceStore();
bindPullRequestSelection(repoId => prWorkspace.front(repoId));
