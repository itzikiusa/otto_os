// Reactive store for the Jenkins job tree, folder lazy loading, and >500-child
// continuation paging (items 7, 16, 17).
import { SvelteSet } from 'svelte/reactivity';
import { loadErrorText } from '../../../lib/loadError';
import { jenkinsExtApi } from './jenkinsExtApi';
import type { JenkinsJobPage } from '../../../lib/api/types';
import { findJob, isContainer, keepLoaded, type PagedJenkinsJob } from './jenkinsModel';

/** Deeper open folders one background refresh reads again, at most. */
const DEEP_REFRESH = 6;

export class JenkinsTreeStore {
  tree = $state.raw<PagedJenkinsJob[]>([]);
  loading = $state(true);
  error = $state('');
  rootNextOffset = $state<number | null>(null);
  rootLoadingMore = $state(false);
  rootMoreError = $state('');
  readonly open = new SvelteSet<string>();
  readonly folderLoading = new SvelteSet<string>();
  folderErrors = $state.raw<Record<string, string>>({});
  /** Reads (tree, job) answered from the daemon's saved copy whose Jenkins answer is on its way. */
  refreshing = $state(0);
  private seq = 0;
  /** Folders a background refresh is reading now, and the refreshes to sit out after failures. */
  private quietReads = new Set<string>();
  private refused = new Map<string, { failures: number; skip: number }>();
  /** The whole tree (4 levels) was read for the filter on this controller. */
  deep = false;

  reset(): void {
    this.seq++;
    this.deep = false;
    this.tree = [];
    this.loading = true;
    this.error = '';
    this.rootNextOffset = null;
    this.rootLoadingMore = false;
    this.rootMoreError = '';
    this.open.clear();
    this.folderLoading.clear();
    this.folderErrors = {};
    this.quietReads = new Set();
    this.refused.clear();
  }

  private clearFolderError(full: string): void {
    if (!this.folderErrors[full]) return;
    const next = { ...this.folderErrors };
    delete next[full];
    this.folderErrors = next;
  }

  /** `quiet`: a background re-read — no loading or "refreshing…" mark, and
   *  Jenkins' own answer (never the saved copy), so a failure shows as one. */
  async load(ctrlId: string, isCurrent: () => boolean, depth?: number, quiet = false): Promise<PagedJenkinsJob[] | null> {
    const my = ++this.seq;
    if (!quiet) this.loading = this.tree.length === 0;
    const current = () => my === this.seq && isCurrent();
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, {
        depth: depth || undefined,
        onFresh: quiet ? undefined : (fresh) => this.follow(fresh, (p) => current() && this.applyRoot(p, ctrlId, isCurrent)),
      });
      if (!current()) return null;
      return this.applyRoot(page, ctrlId, isCurrent, quiet);
    } catch (e) {
      if (current()) this.error = loadErrorText(e);
      return null;
    } finally {
      if (current()) this.loading = false;
    }
  }

  /** The saved copy's Jenkins answer, once it lands (a swap in place: open
   *  folders, selection and scroll stay); `refreshing` meanwhile. */
  follow<T>(fresh: Promise<T>, apply: (v: T) => void): void {
    this.refreshing++;
    fresh.then(apply, () => {}).finally(() => this.refreshing--);
  }

  /** The console's background re-read: the tree and what the root read does
   *  not reach (it stops two levels down) — open deeper folders and `selected`'s.
   *  False when the tree could not be read; a folder that fails slows only itself. */
  async refresh(ctrlId: string, isCurrent: () => boolean, selected: string | null): Promise<boolean> {
    if (this.loading || this.rootLoadingMore || this.folderLoading.size) return true;
    if (!(await this.load(ctrlId, isCurrent, undefined, true))) return !isCurrent() || !this.error;
    const deep = new Set([...this.open].filter((f) => f.split('/').length >= 2));
    const up = selected?.split('/').slice(0, -1).join('/') ?? '';
    if (up.includes('/')) deep.add(up);
    for (const full of [...deep].sort((a, b) => a.length - b.length).slice(0, DEEP_REFRESH)) {
      const node = isCurrent() ? findJob(this.tree, full) : null;
      if (node?.children) await this.loadFolder(ctrlId, node, isCurrent, true);
    }
    return true;
  }

  private applyRoot(page: JenkinsJobPage, ctrlId: string, isCurrent: () => boolean, quiet = false): PagedJenkinsJob[] {
    const merged = keepLoaded(page.jobs, this.tree);
    if (page.has_more && this.tree.length > merged.length) {
      const seen = new Set(merged.map((j) => j.full_name));
      for (const old of this.tree) {
        if (!seen.has(old.full_name)) {
          merged.push(old);
          seen.add(old.full_name);
        }
      }
      // Keep the old cursor; an exhausted one (null) is revived at the loaded
      // count so jobs added since stay reachable via "Load more" (deduped).
      this.rootNextOffset ??= merged.length;
    } else {
      this.rootNextOffset = page.has_more ? (page.next_offset ?? merged.length) : null;
    }
    this.tree = merged;
    this.error = '';
    this.loadOpen(ctrlId, isCurrent, quiet);
    return merged;
  }

  async loadMoreRoot(ctrlId: string, isCurrent: () => boolean): Promise<void> {
    if (this.rootLoadingMore || this.rootNextOffset === null) return;
    const offset = this.rootNextOffset;
    this.rootLoadingMore = true;
    this.rootMoreError = '';
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, { offset });
      if (!isCurrent()) return;
      const seen = new Set(this.tree.map((j) => j.full_name));
      this.tree = [...this.tree, ...page.jobs.filter((j) => !seen.has(j.full_name))];
      this.rootNextOffset = page.has_more ? (page.next_offset ?? offset + page.jobs.length) : null;
    } catch (e) {
      if (isCurrent()) this.rootMoreError = loadErrorText(e);
    } finally {
      if (isCurrent()) this.rootLoadingMore = false;
    }
  }

  async loadFolder(ctrlId: string, node: PagedJenkinsJob, isCurrent: () => boolean, quiet = false): Promise<void> {
    if (this.folderLoading.has(node.full_name)) return;
    const quietReads = this.quietReads; // another controller's reads get their own set
    if (quiet) {
      const wait = this.refused.get(node.full_name);
      if (quietReads.has(node.full_name) || (wait && wait.skip-- > 0)) return;
      quietReads.add(node.full_name);
    } else {
      this.folderLoading.add(node.full_name);
      this.clearFolderError(node.full_name);
    }
    const apply = (page: JenkinsJobPage): void => {
      // A tree read meanwhile replaced the row objects: fill the one on screen.
      const j = findJob(this.tree, node.full_name) ?? node;
      const prev = j.children ?? [];
      const merged = keepLoaded(page.jobs, prev);
      j.children_has_more = page.has_more;
      if (page.has_more && prev.length > merged.length) {
        // Rows "Load more" brought stay, with its cursor (as at the root).
        const seen = new Set(merged.map((c) => c.full_name));
        merged.push(...prev.filter((c) => !seen.has(c.full_name)));
        j.children_next_offset ??= merged.length;
      } else {
        j.children_next_offset = page.has_more ? (page.next_offset ?? page.jobs.length) : undefined;
      }
      j.children = merged;
      this.tree = [...this.tree];
      this.clearFolderError(node.full_name);
      this.refused.delete(node.full_name);
      this.loadOpen(ctrlId, isCurrent, quiet, true);
    };
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, {
        folder: node.full_name,
        depth: 2,
        onFresh: quiet ? undefined : (fresh) => this.follow(fresh, (p) => isCurrent() && apply(p)),
      });
      if (!isCurrent()) return;
      apply(page);
    } catch (e) {
      if (isCurrent() && quiet) {
        const failures = (this.refused.get(node.full_name)?.failures ?? 0) + 1;
        this.refused.set(node.full_name, { failures, skip: Math.min(2 ** failures, 8) - 1 });
      }
      // In the background an error already shown stays as it is.
      if (isCurrent() && (!quiet || (!node.children && !this.folderErrors[node.full_name]))) {
        this.folderErrors = { ...this.folderErrors, [node.full_name]: loadErrorText(e) };
      }
    } finally {
      if (quiet) quietReads.delete(node.full_name);
      else if (isCurrent()) this.folderLoading.delete(node.full_name);
    }
  }

  /** Folders kept open (a reload, a restart) whose children the tree read did
   *  not bring: read them, so an open folder never shows empty. After another
   *  folder's background read, one that failed waits for the next tree read. */
  private loadOpen(ctrlId: string, isCurrent: () => boolean, quiet = false, nested = false): void {
    for (const full of this.open) {
      if (quiet && nested && this.folderErrors[full]) continue;
      const j = findJob(this.tree, full);
      if (j && isContainer(j) && !j.children) void this.loadFolder(ctrlId, j, isCurrent, quiet);
    }
  }

  async loadMoreFolder(ctrlId: string, j: PagedJenkinsJob, isCurrent: () => boolean): Promise<void> {
    if (this.folderLoading.has(j.full_name) || j.children_next_offset === undefined) return;
    const offset = j.children_next_offset;
    this.folderLoading.add(j.full_name);
    this.clearFolderError(j.full_name);
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, { folder: j.full_name, depth: 2, offset });
      if (!isCurrent()) return;
      const existing = j.children ?? [];
      const seen = new Set(existing.map((c) => c.full_name));
      j.children = [...existing, ...page.jobs.filter((c) => !seen.has(c.full_name))];
      j.children_has_more = page.has_more;
      j.children_next_offset = page.has_more ? (page.next_offset ?? offset + page.jobs.length) : undefined;
      this.tree = [...this.tree];
    } catch (e) {
      if (isCurrent()) {
        this.folderErrors = { ...this.folderErrors, [j.full_name]: loadErrorText(e) };
      }
    } finally {
      if (isCurrent()) this.folderLoading.delete(j.full_name);
    }
  }

  /** After a reload the kept open folders are open but not read: read them,
   *  parents first (a deeper one appears once its parent is read). */
  async reopen(ctrlId: string, isCurrent: () => boolean): Promise<void> {
    for (const f of [...this.open].sort((a, b) => a.length - b.length)) {
      const node = findJob(this.tree, f);
      if (!isCurrent()) return;
      if (node && isContainer(node) && !node.children) await this.loadFolder(ctrlId, node, isCurrent);
    }
  }

  async expand(ctrlId: string, j: PagedJenkinsJob, isCurrent: () => boolean): Promise<void> {
    if (this.open.has(j.full_name)) {
      this.open.delete(j.full_name);
      return;
    }
    this.open.add(j.full_name);
    if (j.children) return;
    await this.loadFolder(ctrlId, j, isCurrent);
  }

  async loadAncestors(ctrlId: string, full: string, isCurrent: () => boolean): Promise<void> {
    const parts = full.split('/');
    for (let i = 1; i < parts.length; i++) {
      if (!isCurrent()) return;
      const node = findJob(this.tree, parts.slice(0, i).join('/'));
      if (!node || node.children) continue;
      // The saved copy at once, Jenkins' answer swapped in (`loadFolder`).
      await this.loadFolder(ctrlId, node, isCurrent);
      if (!node.children) return;
    }
  }
}
