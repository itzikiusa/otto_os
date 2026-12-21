// A file you are EDITING can change on disk (agents write files all day). The git refresh
// reloads clean tabs silently and skips dirty ones; this watcher covers the dirty case: it
// re-reads dirty tabs when a repo reports a change, when the window regains focus, and every
// few seconds while something is unsaved, and raises a notice the editor shows as a banner
// ("<path> changed on disk." Compare / Reload from disk / Keep mine). While a notice is up
// autosave waits; if the disk returns to what the buffer was based on, the notice goes away.

import { api } from '../../../lib/api/client';
import { pollWhileVisible } from '../../../lib/poll';
import { findContainingRoot } from '../shell/ideProjectHelpers';
import { detectTextEol, diskEolsOf, normalizeEditorLf, type IdeFileReadResp, type IdeFsEntry, type IdeFsTreeResp, type IdeOpenTab, type IdeProjectRoot } from './ideTypes';

export interface IdeDiskNotice { diskContent: string; diskSha: string; raw: string; baseContent?: string }

export type IdeDiskVerdict =
  | { kind: 'unchanged' } // disk is still what the buffer was based on
  | { kind: 'matches-buffer' } // someone wrote exactly the unsaved text
  | { kind: 'changed'; notice: IdeDiskNotice };

/** What a fresh disk read means for a dirty tab whose buffer is `buffer`. */
export function classifyDiskRead(tab: Pick<IdeOpenTab, 'sha256' | 'savedContent'>, buffer: string, fresh: Pick<IdeFileReadResp, 'sha256' | 'content'> & Partial<Pick<IdeFileReadResp, 'binary' | 'truncated' | 'read_only'>>): IdeDiskVerdict {
  // `I13`: Fast-path SHA equality BEFORE normalizing up-to-4 MiB line endings.
  if (tab.sha256 && fresh.sha256 && fresh.sha256 === tab.sha256) return { kind: 'unchanged' };
  const lf = normalizeEditorLf(fresh.content);
  const complete = !fresh.binary && !fresh.truncated && !fresh.read_only;
  if (complete && !tab.sha256 && lf === tab.savedContent) return { kind: 'unchanged' };
  if (complete && lf === buffer) return { kind: 'matches-buffer' };
  return { kind: 'changed', notice: { diskContent: lf, diskSha: fresh.sha256, raw: fresh.content, baseContent: tab.savedContent } };
}

export interface IdeDiskWatchHost {
  tabs: IdeOpenTab[];
  readonly target: { kind: string; root: string };
  readonly projectRoots: IdeProjectRoot[];
  readonly collabIsGuest: boolean;
  getBuffer(path?: string): string;
  targetQuery(extra?: Record<string, string | boolean | null | undefined>): string;
  reconcileDiskWriteProvenance?(path: string, diskContent: string, diskSha256: string, baseContent: string): void;
}

/** Autosave and the save-conflict path share this set with the buffer controller. */
export type ConflictSet = Pick<Set<string>, 'add' | 'delete' | 'has'>;

const POLL_MS = 5000;
const dirOf = (p: string): string => { const i = p.lastIndexOf('/'); return i > 0 ? p.slice(0, i) : '/'; };

export class IdeDiskChangeWatch {
  notices = $state<Record<string, IdeDiskNotice>>({});
  private checking = false;
  private metaByPath = new Map<string, { sha: string; size: number; mtime: string }>();

  has(path: string): boolean { return path in this.notices; }

  private set(path: string, notice: IdeDiskNotice | null, conflicts: ConflictSet | null): void {
    const had = path in this.notices;
    if (notice) {
      const cur = this.notices[path];
      if (!cur || cur.diskSha !== notice.diskSha) this.notices = { ...this.notices, [path]: notice };
      conflicts?.add(path);
    } else if (had) {
      const next = { ...this.notices }; delete next[path]; this.notices = next;
      conflicts?.delete(path);
    }
  }

  /** Dirty, editable, loaded tabs whose disk copy can change under them. */
  watched(host: IdeDiskWatchHost): IdeOpenTab[] {
    if (host.collabIsGuest) return [];
    return host.tabs.filter((t) => !t.loading && !t.error && !t.readOnly && !t.truncated && !t.path.startsWith('untitled:')
      && !/^(?:jdt|jar):/i.test(t.path) && host.getBuffer(t.path) !== t.savedContent);
  }

  private async probeMetaBatch(host: IdeDiskWatchHost, watched: IdeOpenTab[]): Promise<Map<string, IdeFsEntry>> {
    const entries = new Map<string, IdeFsEntry>();
    const dirsByRoot = new Map<string, Set<string>>();
    for (let i = 0; i < watched.length; i++) {
      const root = findContainingRoot(watched[i].path, host.projectRoots)?.path ?? host.target.root;
      let set = dirsByRoot.get(root);
      if (!set) { set = new Set(); dirsByRoot.set(root, set); }
      set.add(dirOf(watched[i].path));
    }
    await Promise.all([...dirsByRoot.entries()].map(async ([root, dirSet]) => {
      const dirs = [...dirSet];
      for (let i = 0; i < dirs.length; i += 200) {
        try {
          const resp = await api.bg.get<IdeFsTreeResp>(`/ide/fs/tree?${host.targetQuery({ root, paths: JSON.stringify(dirs.slice(i, i + 200)), show_hidden: true })}`);
          for (const e of resp.entries ?? []) entries.set(e.path, e);
          for (const l of resp.listings ?? []) for (const e of l.entries ?? []) entries.set(e.path, e);
        } catch { /* fallback to direct file check */ }
      }
    }));
    return entries;
  }

  async check(host: IdeDiskWatchHost, conflicts: ConflictSet | null, read?: (url: string) => Promise<IdeFileReadResp>, opts: { force?: boolean } = {}): Promise<void> {
    if (this.checking) return;
    this.checking = true;
    try {
      const watched = this.watched(host);
      const keep = new Set(watched.map((t) => t.path));
      for (const p of Object.keys(this.notices)) if (!keep.has(p)) this.set(p, null, conflicts);
      for (const p of [...this.metaByPath.keys()]) if (!keep.has(p)) this.metaByPath.delete(p);
      if (watched.length === 0) return;
      // Size + mtime may skip a re-read only locally: a Remote SSH listing's mtime is `ls`
      // minutes ("Jun 20 12:00"), so a same-size save within the minute would be missed.
      const metaEntries = !read && !opts.force && host.target.kind === 'local' ? await this.probeMetaBatch(host, watched) : null;
      const doRead = read ?? ((url: string) => api.bg.get<IdeFileReadResp>(url));
      // `I13`: Check dirty tabs in bounded concurrent waves instead of serially.
      const CONCURRENCY = 4;
      let cursor = 0;
      const worker = async (): Promise<void> => {
        while (cursor < watched.length) {
          const tab = watched[cursor++];
          const meta = metaEntries?.get(tab.path);
          const prevMeta = this.metaByPath.get(tab.path);
          if (meta && prevMeta && tab.sha256 && prevMeta.sha === tab.sha256 && meta.mtime && prevMeta.mtime === meta.mtime && prevMeta.size === (meta.size ?? 0) && !(tab.path in this.notices)) {
            continue;
          }
          const root = findContainingRoot(tab.path, host.projectRoots)?.path ?? host.target.root;
          const baseSha = tab.sha256;
          let fresh: IdeFileReadResp;
          try { fresh = await doRead(`/ide/fs/file?${host.targetQuery({ root, path: tab.path })}`); } catch { continue; }
          if (!host.tabs.includes(tab) || tab.sha256 !== baseSha || tab.loading || tab.error || host.getBuffer(tab.path) === tab.savedContent) continue;
          if (meta?.mtime) this.metaByPath.set(tab.path, { sha: fresh.sha256, size: meta.size ?? fresh.size ?? 0, mtime: meta.mtime });
          const v = classifyDiskRead(tab, host.getBuffer(tab.path), fresh);
          if (v.kind === 'changed') {
            host.reconcileDiskWriteProvenance?.(tab.path, fresh.content, fresh.sha256, tab.savedContent);
            this.set(tab.path, v.notice, conflicts);
          } else {
            if (v.kind === 'matches-buffer') tab.sha256 = fresh.sha256;
            this.set(tab.path, null, conflicts);
          }
        }
      };
      await Promise.all(Array.from({ length: Math.min(CONCURRENCY, watched.length) }, () => worker()));
    } finally { this.checking = false; }
  }

  /** "Keep mine": the disk copy becomes the base, so the next save overwrites it knowingly
   *  (its expected sha is the one on disk now) instead of failing as a conflict. */
  keepMine(tab: IdeOpenTab, conflicts: ConflictSet | null): void {
    const n = this.notices[tab.path];
    if (!n) return;
    tab.sha256 = n.diskSha; tab.savedContent = n.diskContent;
    tab.eol = detectTextEol(n.raw); tab.diskEols = diskEolsOf(n.raw);
    this.metaByPath.delete(tab.path);
    this.set(tab.path, null, conflicts);
  }

  /** After "Reload from disk" (the reload marks the tab clean) or a closed tab. */
  forget(path: string, conflicts: ConflictSet | null): void { this.metaByPath.delete(path); this.set(path, null, conflicts); }

  /** Starts the triggers; returns the stop function. `liveRev` is read reactively by the caller. */
  start(host: IdeDiskWatchHost, conflicts: () => ConflictSet | null): () => void {
    if (typeof window === 'undefined') return () => {};
    const run = (force = false): Promise<void> | void => { if (this.watched(host).length || Object.keys(this.notices).length) return this.check(host, conflicts(), undefined, { force }); };
    const poller = pollWhileVisible(() => run(false), { ms: POLL_MS, immediate: false });
    const onFocus = (): void => { void run(true); };
    window.addEventListener('focus', onFocus);
    return () => { poller.stop(); window.removeEventListener('focus', onFocus); };
  }
}

export const ideDiskChange = new IdeDiskChangeWatch();
