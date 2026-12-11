// Reactive store for the Jenkins job tree, folder lazy loading, and >500-child
// continuation paging (items 7, 16, 17).
import { SvelteSet } from 'svelte/reactivity';
import { loadErrorText } from '../../../lib/loadError';
import { jenkinsExtApi } from './jenkinsExtApi';
import type { JenkinsJobPage } from '../../../lib/api/types';
import { findJob, isContainer, keepLoaded, type PagedJenkinsJob } from './jenkinsModel';

export class JenkinsTreeStore {
  tree = $state<PagedJenkinsJob[]>([]);
  loading = $state(true);
  error = $state('');
  rootNextOffset = $state<number | null>(null);
  rootLoadingMore = $state(false);
  rootMoreError = $state('');
  readonly open = new SvelteSet<string>();
  readonly folderLoading = new SvelteSet<string>();
  folderErrors = $state<Record<string, string>>({});
  /** Reads (tree, job) answered from the daemon's saved copy whose Jenkins answer is on its way. */
  refreshing = $state(0);
  private seq = 0;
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
  }

  private clearFolderError(full: string): void {
    if (!this.folderErrors[full]) return;
    const next = { ...this.folderErrors };
    delete next[full];
    this.folderErrors = next;
  }

  async load(ctrlId: string, isCurrent: () => boolean, depth?: number): Promise<PagedJenkinsJob[] | null> {
    const my = ++this.seq;
    this.loading = this.tree.length === 0;
    const current = () => my === this.seq && isCurrent();
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, {
        depth: depth || undefined,
        onFresh: (fresh) => this.follow(fresh, (p) => current() && this.applyRoot(p, ctrlId, isCurrent)),
      });
      if (!current()) return null;
      return this.applyRoot(page, ctrlId, isCurrent);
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

  private applyRoot(page: JenkinsJobPage, ctrlId: string, isCurrent: () => boolean): PagedJenkinsJob[] {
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
    this.loadOpen(ctrlId, isCurrent);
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

  async loadFolder(ctrlId: string, j: PagedJenkinsJob, isCurrent: () => boolean): Promise<void> {
    if (this.folderLoading.has(j.full_name)) return;
    this.folderLoading.add(j.full_name);
    this.clearFolderError(j.full_name);
    const apply = (page: JenkinsJobPage): void => {
      j.children = keepLoaded(page.jobs, j.children ?? []);
      j.children_has_more = page.has_more;
      j.children_next_offset = page.has_more ? (page.next_offset ?? page.jobs.length) : undefined;
      this.tree = [...this.tree];
      this.loadOpen(ctrlId, isCurrent);
    };
    try {
      const page = await jenkinsExtApi.jobsPage(ctrlId, {
        folder: j.full_name,
        depth: 2,
        onFresh: (fresh) => this.follow(fresh, (p) => isCurrent() && apply(p)),
      });
      if (!isCurrent()) return;
      apply(page);
    } catch (e) {
      if (isCurrent()) {
        this.folderErrors = { ...this.folderErrors, [j.full_name]: loadErrorText(e) };
      }
    } finally {
      this.folderLoading.delete(j.full_name);
    }
  }

  /** Folders kept open (a reload, a restart) whose children the tree read did
   *  not bring: read them, so an open folder never shows empty. */
  private loadOpen(ctrlId: string, isCurrent: () => boolean): void {
    for (const full of this.open) {
      const j = findJob(this.tree, full);
      if (j && isContainer(j) && !j.children) void this.loadFolder(ctrlId, j, isCurrent);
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
      this.folderLoading.delete(j.full_name);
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
      try {
        const page = await jenkinsExtApi.jobsPage(ctrlId, { folder: node.full_name, depth: 2 });
        if (!isCurrent()) return;
        node.children = page.jobs;
        node.children_has_more = page.has_more;
        node.children_next_offset = page.has_more ? (page.next_offset ?? page.jobs.length) : undefined;
        this.tree = [...this.tree];
      } catch {
        return;
      }
    }
  }
}
