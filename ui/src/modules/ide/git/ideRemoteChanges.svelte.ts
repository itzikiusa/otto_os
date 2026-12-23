// The changed files of a Remote SSH project, in the shape the project tree uses for local
// repositories. Nothing watches a remote disk, so they are read again when the window comes
// back, after a save, and once a minute while the tree is on screen.

import { api } from '../../../lib/api/client';
import type { IdeGitChangesResp } from '../../../lib/api/types/ide-git';
import { syncPollerWithPageActive, type PageActiveGetter } from '../../../lib/pageActive.svelte';
import { pollWhileVisible } from '../../../lib/poll';
import { ide } from '../ideStore.svelte';
import { onIdeTargetReset } from '../store/ideStateSlices.svelte';
import type { TreeChangeRepo } from './ideTreeChangeMarks';

const REFRESH_MS = 60_000;
/** Focus and saves read again at most this often. */
const GAP_MS = 5_000;

class IdeRemoteChanges {
  /** One entry per folder read, keyed by it. */
  byDir: Readonly<Record<string, TreeChangeRepo>> = $state.raw({});
  private none = new Set<string>();
  private gen = 0;
  private readAt = 0;
  private flight: Promise<void> | null = null;

  constructor() {
    onIdeTargetReset(() => {
      this.gen++;
      this.byDir = {};
      this.none.clear();
      this.flight = null;
    });
  }

  state(dir: string): 'checked' | 'none' | 'unknown' {
    return this.byDir[dir] ? 'checked' : this.none.has(dir) ? 'none' : 'unknown';
  }

  async read(dir: string): Promise<'checked' | 'none'> {
    const gen = this.gen;
    const resp = await api.bg.get<IdeGitChangesResp>(`/ide/fs/git-changes?${ide.targetQuery({ path: dir })}`);
    if (gen !== this.gen) return 'none';
    if (!resp.in_repo) {
      this.none.add(dir);
      return 'none';
    }
    const root = (resp.repo_root || dir).replace(/\/+$/, '') || '/';
    this.byDir = { ...this.byDir, [dir]: {
      id: `remote:${dir}`, path: root, aliases: [dir], changes: resp.changes, truncated: resp.truncated,
    } };
    return 'checked';
  }

  /** Keep the answers fresh while the tree shows a remote project. Returns the way to stop. */
  watch(isActive: PageActiveGetter): () => void {
    const poll = pollWhileVisible(() => this.refresh(), { ms: REFRESH_MS, immediate: false, lane: 'bg' });
    const offActive = syncPollerWithPageActive(poll, isActive);
    const back = (): void => { if (isActive()) void this.refresh(); };
    window.addEventListener('focus', back);
    // A save gives its tab a new hash.
    const offSaves = $effect.root(() => {
      let first = true;
      $effect(() => {
        void ide.tabs.map((t) => t.sha256 ?? '').join();
        if (!first) back();
        first = false;
      });
    });
    return () => { poll.stop(); offActive(); offSaves(); window.removeEventListener('focus', back); };
  }

  /** Read every known repository again, one at a time. A failed read keeps what it had. */
  refresh(force = false): Promise<void> {
    if (this.flight) return this.flight;
    if (!force && Date.now() - this.readAt < GAP_MS) return Promise.resolve();
    const gen = this.gen;
    const run = (async () => {
      for (const dir of Object.keys(this.byDir)) {
        if (gen !== this.gen) return;
        await this.read(dir).catch(() => {});
      }
      this.readAt = Date.now();
    })().finally(() => { if (this.flight === run) this.flight = null; });
    return (this.flight = run);
  }
}

export const ideRemoteChanges = new IdeRemoteChanges();
