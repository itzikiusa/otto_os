// Zero-jank buffer management, tab heap eviction, debounced background LSP/gutter
// scheduling, and undoable agent edit helpers for `IdeStore`.

import { tick } from 'svelte'; import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { api, ApiError } from '../../../lib/api/client';
import {
  ideHistoryKey, readIdeUndoDraft, removeIdeUndoDraft,
  writeIdeUndoDraftImmediate,
} from '../../../lib/components/cm-ide-drafts';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { confirmer } from '../../../lib/confirm.svelte';
import { normalizeMacPrivatePath } from '../../../lib/fileUri';
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError'; import { markSaveFailed, markSaveSucceeded } from './ideSaveFailureNotice';
import { findContainingRoot, isPathExternal } from '../shell/ideProjectHelpers';
import {
  detectIdeLanguage, detectTextEol, diskEolsOf, ideBasename, ideTabLanguage, isReadOnlySdkOrCachePath,
  normalizeEditorLf, serializeTabDiskContent, sha256HexOfText,
  type IdeDiagnostic, type IdeEditorHandle, type IdeFileReadResp,
  type IdeGutterItem, type IdeOpenTab, type IdeProjectRoot, type IdeSymbolNode, type IdeTargetSpec,
} from './ideTypes';

/** A Makefile (makefilePath.ts): its symbols and ▶ targets are read from the buffer here,
 *  with no request. Inlined: the store's unit harness lists every import it allows. */
const MAKEFILE_PATH = /(?:^|\/)(?:gnu)?makefile(?:\.[\w.-]+)?$|\.(?:mk|make|mak)$/i;
/** Config files whose outline is read from the buffer too (configModel.ts), by name or by
 *  the language the tab was given (a sniffed "key = value" file). */
function configOutlineKind(path: string, language: string | undefined): 'properties' | 'yaml' | 'toml' | 'conf' | null {
  const base = path.slice(path.lastIndexOf('/') + 1).toLowerCase();
  if (base.endsWith('.properties')) return 'properties';
  if (/\.ya?ml$/.test(base) || base === 'yarn.lock' || language === 'yaml') return 'yaml';
  if (/\.toml$|^(?:cargo|poetry|uv|pdm)\.lock$|^pipfile$/.test(base) || language === 'toml') return 'toml';
  if (/\.(?:ini|cfg|cnf|conf|env)$|^\.(?:editorconfig|gitconfig|npmrc|env(?:\.[\w.-]+)?)$/.test(base) || language === 'conf' || language === 'ini') return 'conf';
  return null;
}

const BUFFER_SYNC_DEBOUNCE_MS = 250;
const AUTO_SAVE_IDLE_MS = 1000;
const DRAFT_PERSIST_IDLE_MS = 2000;
const BG_ANALYZE_DEBOUNCE_MS = 280;
const HISTORY_SNAPSHOT_IDLE_MS = 4000;
type StripTarget = { root: string; kind?: string; connection_id?: string | null };
const stripKey = (t: StripTarget) => 'otto.ide.openTabs.v1:' + (t.kind === 'ssh' ? JSON.stringify([t.connection_id, t.root]) : t.root);
interface PendingJob { timer: ReturnType<typeof setTimeout> | null; ctl: AbortController | null; seq: number; resolve: () => void }

let lruAccessClock = 0;

export function nextTabAccessStamp(): number {
  const now = Date.now();
  lruAccessClock = now > lruAccessClock ? now : lruAccessClock + 1;
  return lruAccessClock;
}

/** True while a restore reads a project's saved strip back (it also keeps the tree from
 *  auto-revealing the restored tab, and the stacked layout on the pane the person picked). */
export const ideTabRestore = { active: false };

/** Save a root's tab strip — the one rule for when it may be written: never while a restore is
 *  reading it back, and never empty unless the person closed every tab (a switch, reset or page
 *  leave before the restore ran would save the not-yet-restored strip over it). Past the cap it
 *  keeps only the tabs that must come back: pinned, active, split. */
export function saveWorkspaceOpenTabs(host: { target: StripTarget; tabs: readonly Pick<IdeOpenTab, 'path' | 'projectScoped' | 'pinned'>[]; activePath: string | null; splitPath: string | null; hasClosedAllTabs: boolean }): void {
  const { target: { root }, tabs, activePath, splitPath } = host;
  if (!root || ideTabRestore.active || (tabs.length === 0 && !host.hasClosedAllTabs) || typeof localStorage === 'undefined') return;
  const cap = Math.max(15, Math.min(40, readIdePreferences().maxOpenTabs || 20));
  const open = tabs.filter((t, i) => i < cap || t.pinned || t.path === activePath || t.path === splitPath);
  const where = (keep: (t: (typeof open)[number]) => unknown): string[] => open.flatMap((t) => (keep(t) ? [t.path] : []));
  try {
    localStorage.setItem(stripKey(host.target), JSON.stringify({ paths: where(() => true), activePath, splitPath, projectScoped: where((t) => t.projectScoped), pinned: where((t) => t.pinned) }));
  } catch { /* quota */ }
}

export function loadWorkspaceOpenTabs(root: string, target: StripTarget = { root }): { paths: string[]; activePath: string | null; splitPath: string | null; projectScoped: string[]; pinned: string[] } | null {
  if (!root) return null;
  try {
    if (typeof localStorage === 'undefined') return null;
    const raw = localStorage.getItem(stripKey(target));
    if (!raw) return null;
    const parsed = safeJsonParseObject<{ paths?: string[]; activePath?: string | null; splitPath?: string | null; projectScoped?: string[]; pinned?: string[] }>(raw, {});
    if (!Array.isArray(parsed.paths) || parsed.paths.length === 0) return null;
    return { paths: parsed.paths, activePath: parsed.activePath ?? null, splitPath: parsed.splitPath ?? null, projectScoped: Array.isArray(parsed.projectScoped) ? parsed.projectScoped : [], pinned: Array.isArray(parsed.pinned) ? parsed.pinned : [] };
  } catch {
    return null;
  }
}

type EvictionListener = (paths: ReadonlySet<string> | 'all') => void;
type FileSavedListener = (path: string, content: string) => void;

const evictionListeners = new Set<EvictionListener>();
const fileSavedListeners = new Set<FileSavedListener>();

/** Subscribe to tab/buffer evictions so `CodeEditor` can drop cached `EditorState`s immediately. */
export function subscribeIdeBufferEvictions(fn: EvictionListener): () => void {
  evictionListeners.add(fn);
  return () => evictionListeners.delete(fn);
}

/** Subscribe to completed disk/collab saves so LSP `didSave` and post-save hooks fire reliably. */
export function subscribeIdeFileSaved(fn: FileSavedListener): () => void {
  fileSavedListeners.add(fn);
  return () => fileSavedListeners.delete(fn);
}

const diskConflictListeners = new Set<(path: string) => void>();
/** An autosave found the disk copy changed (409): the editor's "changed on disk" banner
 *  takes it from there (re-reads, offers Compare / Reload / Keep mine) instead of a toast. */
export function subscribeIdeDiskConflict(fn: (path: string) => void): () => void {
  diskConflictListeners.add(fn);
  return () => diskConflictListeners.delete(fn);
}

function notifyEvicted(paths: ReadonlySet<string> | 'all'): void {
  for (const fn of evictionListeners) fn(paths);
}

function notifySaved(path: string, content: string): void {
  for (const fn of fileSavedListeners) fn(path, content);
}

/** `defer`: add the tab without reading it (a restored strip); it is read when activated or
 *  opened again. `lane: 'bg'`: read on the background lane (prefetching hidden tabs). */
export type IdeOpenFileOpts = { line?: number; col?: number; preview?: boolean; inSplit?: boolean; reload?: boolean; background?: boolean; projectScoped?: boolean; defer?: boolean; lane?: 'bg'; prefetched?: IdeFileReadResp };

export interface IdeBufferHost {
  target: IdeTargetSpec; readonly targetPayload: IdeTargetSpec; readonly projectRoots?: IdeProjectRoot[];
  tabs: IdeOpenTab[]; hasClosedAllTabs: boolean;
  activePath: string | null; splitPath: string | null; readonly activeTab: IdeOpenTab | null;
  gutterByPath: Record<string, IdeGutterItem[]>; symbolsByPath: Record<string, IdeSymbolNode[]>;
  symbolsLoading: boolean; problems: IdeDiagnostic[]; collabIsGuest: boolean; readonly canEditCollab: boolean;
  cursorInfo: { line: number; col: number; cursors: number; selections: { anchor: number; head: number }[] };
  resolvePath(p: string): string; targetQuery(extra?: Record<string, string | boolean | null | undefined>): string;
  replaceBufferContent?(path: string, nextContent: string, range?: { from: number; to: number }): boolean;
  openFile(rawPath: string, opts?: IdeOpenFileOpts): Promise<void>;
  closeSplit(): void; saveFile(path?: string, forceOverwrite?: boolean, opts?: { silent?: boolean }): Promise<boolean>;
  updateBuffer(path: string, content: string): void; sendCollabEdit(path: string, content: string, save?: boolean): Promise<boolean>;
  loadGutter(path: string, content?: string, immediate?: boolean): Promise<void>; loadSymbols(path: string, content?: string, immediate?: boolean): Promise<void>;
}

/** Compact O(1)-memory content fingerprint so `lastSnapshotted` never retains full file strings. */
function contentFingerprint(text: string): string {
  const len = text.length;
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b1;
  // A single-character replacement can be anywhere, including in a long line.
  for (let i = 0; i < len; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193);
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b);
  }
  return `${len}:${h1 >>> 0}:${h2 >>> 0}`;
}

export class IdeBufferPerfController {
  readonly liveBuffers = new Map<string, string>();
  readonly conflictedPaths = new Set<string>();
  /** The save or buffer-format op in flight per path: a second save or format waits
   *  for it, so saves send the fresh sha256 and formatting never races autosave. */
  readonly savesInFlight = new Map<string, Promise<boolean>>(); readonly reads = new Map<string, Promise<void>>(); // tab reads in flight (a save waits)
  enqueuePathOp<T>(key: string, op: () => Promise<T>): Promise<T> {
    const prior = this.savesInFlight.get(key) ?? Promise.resolve(false);
    const run = prior.catch(() => false).then(() => op());
    const settled = run.then(() => true, () => false);
    this.savesInFlight.set(key, settled);
    const done = (): void => { if (this.savesInFlight.get(key) === settled) this.savesInFlight.delete(key); };
    settled.then(done, done);
    return run;
  }
  private syncTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private autoSaveTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private draftTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private historyTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private collabEditTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private lastSnapshotted = new Map<string, string>();
  private gutterJobs = new Map<string, PendingJob>();
  private symbolJobs = new Map<string, PendingJob>();
  private activeSymbolLoads = 0;

  private clearSync(p: string): void { const t = this.syncTimers.get(p); if (t) { clearTimeout(t); this.syncTimers.delete(p); } }
  private clearAutoSaveTimer(p: string): void { const t = this.autoSaveTimers.get(p); if (t) { clearTimeout(t); this.autoSaveTimers.delete(p); } }
  private clearDraftTimer(p: string): void { const t = this.draftTimers.get(p); if (t) { clearTimeout(t); this.draftTimers.delete(p); } }
  private clearHistoryTimer(p: string): void { const t = this.historyTimers.get(p); if (t) { clearTimeout(t); this.historyTimers.delete(p); } }
  clearCollabEditTimer(p: string): void { const t = this.collabEditTimers.get(p); if (t) { clearTimeout(t); this.collabEditTimers.delete(p); } }
  clearAllCollabEditTimers(): void { for (const t of this.collabEditTimers.values()) clearTimeout(t); this.collabEditTimers.clear(); }
  scheduleCollabEdit(fullPath: string, send: () => void, delayMs = 120): void {
    this.clearCollabEditTimer(fullPath);
    this.collabEditTimers.set(fullPath, setTimeout(() => { this.collabEditTimers.delete(fullPath); send(); }, delayMs));
  }
  scheduleAutoSave(host: IdeBufferHost, fullPath: string): void {
    this.clearAutoSaveTimer(fullPath);
    if (!readIdePreferences().autoSave || this.conflictedPaths.has(fullPath) || !host.canEditCollab) return;
    const tab = host.tabs.find((t) => t.path === fullPath);
    if (!tab || tab.readOnly) return;
    this.autoSaveTimers.set(fullPath, setTimeout(() => {
      this.autoSaveTimers.delete(fullPath);
      const cur = host.tabs.find((t) => t.path === fullPath);
      if (!cur || cur.readOnly || !this.isTabDirty(cur) || !readIdePreferences().autoSave || this.conflictedPaths.has(fullPath)) return;
      void host.saveFile(fullPath, false, { silent: true });
    }, AUTO_SAVE_IDLE_MS));
  }
  async flushDirtyAutoSave(host: IdeBufferHost, filterPath?: string): Promise<void> {
    if (filterPath) {
      const target = host.resolvePath(filterPath);
      this.clearAutoSaveTimer(target);
      this.flush(host, target);
    } else {
      for (const t of this.autoSaveTimers.values()) clearTimeout(t);
      this.autoSaveTimers.clear();
      this.flushAll(host);
    }
    if (!readIdePreferences().autoSave || !host.canEditCollab) return;
    const targetFilter = filterPath ? host.resolvePath(filterPath) : null;
    const dirtyTabs = host.tabs.filter(
      (t) => (!targetFilter || t.path === targetFilter) && !t.readOnly && this.isTabDirty(t) && !this.conflictedPaths.has(t.path),
    );
    for (const tab of dirtyTabs) if (host.tabs.includes(tab) && this.isTabDirty(tab)) await host.saveFile(tab.path, false, { silent: true });
  }
  private scheduleDraftPersist({ path: fullPath, historyKey = fullPath }: IdeOpenTab, savedContent: string, draftContent: string): void {
    this.clearDraftTimer(fullPath);
    if (savedContent === draftContent) {
      removeIdeUndoDraft(historyKey);
      return;
    }
    this.draftTimers.set(fullPath, setTimeout(() => {
      this.draftTimers.delete(fullPath);
      writeIdeUndoDraftImmediate(historyKey, savedContent, draftContent);
    }, DRAFT_PERSIST_IDLE_MS));
  }
  pushHistorySnapshot(host: IdeBufferHost, fullPath: string, content: string, label = 'Change'): void {
    // Local History is a local-disk store: the daemon refuses SSH targets.
    if (host.collabIsGuest || host.target.kind !== 'local' || !host.target.root || !fullPath || fullPath.includes('://')) return;
    if (label === 'Change') {
      if (!readIdePreferences().localHistoryEnabled) return;
      if (this.lastSnapshotted.get(fullPath) === contentFingerprint(content)) return;
    }
    this.lastSnapshotted.set(fullPath, contentFingerprint(content));
    const folders = host.targetPayload.project_folders ?? [];
    const root = folders.find((f) => fullPath === f || fullPath.startsWith(`${f}/`)) ?? host.target.root;
    void api.bg
      .post('/ide/history/snapshot', {
        target: { ...host.targetPayload, root, additional_roots: folders.filter((f) => f !== root) },
        path: fullPath,
        content,
        label,
      })
      .catch(() => {});
  }
  flushHistorySnapshot(host: IdeBufferHost, path?: string): void {
    const keys = path ? [host.resolvePath(path)] : [...this.historyTimers.keys()];
    for (const p of keys) {
      const hadTimer = this.historyTimers.has(p);
      this.clearHistoryTimer(p);
      if (hadTimer) {
        const tab = host.tabs.find((t) => t.path === p);
        if (tab) this.pushHistorySnapshot(host, p, this.getBuffer(host, p), 'Change');
      }
    }
  }
  private syncTab(tab: IdeOpenTab, text: string, immediateDraft = false): void {
    if (tab.content !== text) tab.content = text;
    const d = text !== tab.savedContent;
    if (tab.dirty !== d) tab.dirty = d;
    if (immediateDraft) {
      this.clearDraftTimer(tab.path);
      writeIdeUndoDraftImmediate(tab.historyKey ?? tab.path, tab.savedContent, text);
    } else {
      this.scheduleDraftPersist(tab, tab.savedContent, text);
    }
  }
  // A placeholder, failed read, read-only preview or unresolved comparison can still own a draft.
  isTabDirty(tab: IdeOpenTab): boolean {
    return (this.liveBuffers.get(tab.path) ?? tab.content) !== tab.savedContent || !!tab.crashRecovery
      || (!!(tab.loading || tab.error || tab.readOnly) && readIdeUndoDraft(tab.historyKey ?? tab.path) !== null);
  }
  getBuffer(host: IdeBufferHost, fullPath: string): string {
    return this.liveBuffers.get(fullPath) ?? host.tabs.find((t) => t.path === fullPath)?.content ?? '';
  }
  recordEdit(host: IdeBufferHost, fullPath: string, content: string): boolean {
    const tab = host.tabs.find((t) => t.path === fullPath);
    if (!tab || (this.liveBuffers.get(fullPath) ?? tab.content) === content) return false;
    tab.lastAccessedAt = nextTabAccessStamp();
    this.liveBuffers.set(fullPath, content);
    const isDirty = content !== tab.savedContent;
    if ((tab.dirty ?? (tab.content !== tab.savedContent)) !== isDirty) tab.dirty = isDirty;
    if (tab.preview) tab.preview = false;
    if (isDirty) this.scheduleAutoSave(host, fullPath);
    else this.clearAutoSaveTimer(fullPath);
    this.clearSync(fullPath);
    this.syncTimers.set(fullPath, setTimeout(() => {
      this.syncTimers.delete(fullPath);
      const latest = this.liveBuffers.get(fullPath);
      if (latest === undefined) return;
      this.liveBuffers.delete(fullPath);
      const cur = host.tabs.find((t) => t.path === fullPath);
      if (cur) this.syncTab(cur, latest, false);
    }, BUFFER_SYNC_DEBOUNCE_MS));
    this.clearHistoryTimer(fullPath);
    if (readIdePreferences().localHistoryEnabled) {
      this.historyTimers.set(fullPath, setTimeout(() => {
        this.historyTimers.delete(fullPath);
        this.pushHistorySnapshot(host, fullPath, this.getBuffer(host, fullPath), 'Change');
      }, HISTORY_SNAPSHOT_IDLE_MS));
    }
    return true;
  }
  flush(host: IdeBufferHost, path?: string | null): string {
    const target = path ? host.resolvePath(path) : host.activePath;
    if (!target) return '';
    this.clearSync(target);
    const tab = host.tabs.find((t) => t.path === target);
    const live = this.liveBuffers.get(target);
    if (live !== undefined) { this.liveBuffers.delete(target); if (tab) this.syncTab(tab, live, true); return live; }
    if (!tab) return '';
    if (!tab.loading && !tab.error && !tab.readOnly && !tab.crashRecovery) this.syncTab(tab, tab.content, true);
    return tab.content;
  }
  flushAll(host: IdeBufferHost): void {
    const pending = new Set<string>([...this.liveBuffers.keys(), ...this.draftTimers.keys()]);
    for (const p of pending) this.flush(host, p);
  }
  flushAndSnapshotAll(host: IdeBufferHost): void {
    this.flushAll(host);
    this.flushHistorySnapshot(host);
    for (let i = 0; i < host.tabs.length; i++) {
      const t = host.tabs[i];
      // Neither a placeholder nor the disk side of an unresolved comparison is the person's draft.
      if (!t.loading && !t.error && !t.readOnly && !t.crashRecovery) writeIdeUndoDraftImmediate(t.historyKey ?? t.path, t.savedContent, t.content);
    }
    saveWorkspaceOpenTabs(host);
  }
  private discardAllDrafts(host: IdeBufferHost): void {
    this.flushHistorySnapshot(host);
    for (const t of this.draftTimers.values()) clearTimeout(t);
    this.draftTimers.clear();
    for (let i = 0; i < host.tabs.length; i++) removeIdeUndoDraft(host.tabs[i].historyKey ?? host.tabs[i].path);
    saveWorkspaceOpenTabs(host);
  }
  markClean(tab: IdeOpenTab, content: string, sha256?: string, preserveDraft = false): void {
    this.clearSync(tab.path); this.clearAutoSaveTimer(tab.path); this.clearDraftTimer(tab.path);
    this.liveBuffers.delete(tab.path); this.conflictedPaths.delete(tab.path);
    tab.content = content; tab.savedContent = content; tab.dirty = false; tab.crashRecovery = null;
    this.lastSnapshotted.set(tab.path, contentFingerprint(content));
    if (!preserveDraft) removeIdeUndoDraft(tab.historyKey ?? tab.path);
    if (sha256 !== undefined) tab.sha256 = sha256;
  }
  private cancelJob(map: Map<string, PendingJob>, path: string): number {
    const prev = map.get(path);
    if (!prev) return 0;
    if (prev.timer) clearTimeout(prev.timer);
    prev.ctl?.abort(); prev.resolve(); map.delete(path);
    return prev.seq;
  }
  cancelHiddenLoads(host: IdeBufferHost): void {
    const openTabPaths = new Set(host.tabs.map((t) => t.path));
    for (const map of [this.gutterJobs, this.symbolJobs]) for (const p of [...map.keys()]) {
      if (p !== host.activePath && p !== host.splitPath && openTabPaths.has(p)) this.cancelJob(map, p);
    }
  }
  evictPaths(host: IdeBufferHost, paths: Iterable<string>, clearProblems = true): void {
    const closed = new Set<string>(paths);
    if (closed.size === 0) return;
    for (const p of closed) {
      this.clearSync(p); this.clearAutoSaveTimer(p); this.clearDraftTimer(p); this.clearHistoryTimer(p); this.clearCollabEditTimer(p);
      this.liveBuffers.delete(p); this.lastSnapshotted.delete(p); this.conflictedPaths.delete(p);
      this.cancelJob(this.gutterJobs, p); this.cancelJob(this.symbolJobs, p);
      if (clearProblems) removeIdeUndoDraft(host.target.kind === 'ssh' ? ideHistoryKey(p, host.target.connection_id) : p);
    }
    if (Object.keys(host.gutterByPath).some((k) => closed.has(k))) host.gutterByPath = Object.fromEntries(Object.entries(host.gutterByPath).filter(([k]) => !closed.has(k)));
    if (Object.keys(host.symbolsByPath).some((k) => closed.has(k))) host.symbolsByPath = Object.fromEntries(Object.entries(host.symbolsByPath).filter(([k]) => !closed.has(k)));
    if (clearProblems && host.problems.some((d) => closed.has(d.path))) host.problems = host.problems.filter((d) => !closed.has(d.path));
    notifyEvicted(closed);
  }
  /** Drop every buffer (a target switch). `discardDirty`: the person chose "Discard & switch"
   *  (or storage was cleared), so unsaved edits are NOT written back as drafts that the next
   *  open would resurrect (and autosave would then write). Local History still gets its
   *  snapshot, which is how a discard stays recoverable. */
  resetAll(host: IdeBufferHost, opts: { discardDirty?: boolean } = {}): void {
    if (opts.discardDirty) this.discardAllDrafts(host);
    else this.flushAndSnapshotAll(host);
    for (const t of this.syncTimers.values()) clearTimeout(t);
    for (const t of this.autoSaveTimers.values()) clearTimeout(t);
    for (const t of this.draftTimers.values()) clearTimeout(t);
    for (const t of this.historyTimers.values()) clearTimeout(t);
    this.syncTimers.clear(); this.autoSaveTimers.clear(); this.draftTimers.clear(); this.historyTimers.clear(); this.clearAllCollabEditTimers();
    this.liveBuffers.clear(); this.lastSnapshotted.clear(); this.conflictedPaths.clear();
    for (const p of [...this.gutterJobs.keys()]) this.cancelJob(this.gutterJobs, p);
    for (const p of [...this.symbolJobs.keys()]) this.cancelJob(this.symbolJobs, p);
    this.activeSymbolLoads = 0; host.symbolsLoading = false;
    notifyEvicted('all');
  }
  private runDebouncedJob<T>(
    host: IdeBufferHost, map: Map<string, PendingJob>, path: string,
    trackSymbols: boolean, exec: (sig: AbortSignal) => Promise<T>, apply: (res: T) => void,
    delayMs = BG_ANALYZE_DEBOUNCE_MS,
  ): Promise<void> {
    if (!host.target.root || host.collabIsGuest) return Promise.resolve();
    const seq = this.cancelJob(map, path) + 1;
    return new Promise<void>((resolve) => {
      const job: PendingJob = { timer: null, ctl: null, seq, resolve };
      const run = async (): Promise<void> => {
        job.timer = null;
        if (map.get(path)?.seq !== seq || !host.target.root || host.collabIsGuest) { resolve(); return; }
        const ctl = (job.ctl = new AbortController());
        if (trackSymbols) { this.activeSymbolLoads += 1; host.symbolsLoading = true; }
        try {
          const res = await exec(ctl.signal);
          if (!ctl.signal.aborted && map.get(path)?.seq === seq && (host.tabs.length === 0 || host.tabs.some((t) => t.path === path))) apply(res);
        } catch { /* aborted or non-fatal */ } finally {
          if (trackSymbols) { this.activeSymbolLoads = Math.max(0, this.activeSymbolLoads - 1); host.symbolsLoading = this.activeSymbolLoads > 0; }
          if (map.get(path)?.seq === seq) map.delete(path);
          resolve();
        }
      };
      map.set(path, job);
      if (delayMs <= 0) void run(); else job.timer = setTimeout(() => void run(), delayMs);
    });
  }
  private canOmitCleanLocalContent(host: IdeBufferHost, path: string, content?: string): boolean {
    if (host.target.kind !== 'local' || !path || path.startsWith('untitled:') || /^(?:jdt|jar):/i.test(path)) return false;
    const tab = host.tabs.find((t) => t.path === path);
    if (!tab || tab.truncated || tab.dirty || this.isTabDirty(tab)) return false;
    return (content === undefined || content === tab.savedContent) && (!host.projectRoots || !isPathExternal(path, host.projectRoots));
  }
  scheduleGutter(host: IdeBufferHost, path: string, content?: string, immediate = false): Promise<void> {
    return this.runDebouncedJob(host, this.gutterJobs, path, false,
      (sig) => MAKEFILE_PATH.test(path)
        ? import('../../../lib/components/makefileModel').then((m) => ({ items: m.makefileRunItems(content ?? this.getBuffer(host, path), path) }))
        : api.bg.post<{ items: IdeGutterItem[] }>('/ide/gutter', this.canOmitCleanLocalContent(host, path, content) ? { target: host.targetPayload, path } : { target: host.targetPayload, path, content: content ?? this.getBuffer(host, path) }, sig),
      (resp) => { host.gutterByPath = { ...host.gutterByPath, [path]: resp.items ?? [] }; },
      immediate ? 0 : BG_ANALYZE_DEBOUNCE_MS);
  }
  scheduleSymbols(host: IdeBufferHost, path: string, content?: string, immediate = false): Promise<void> {
    return this.runDebouncedJob(host, this.symbolJobs, path, true,
      (sig): Promise<{ symbols: IdeSymbolNode[]; problems?: IdeDiagnostic[] }> => {
        const text = content ?? this.getBuffer(host, path), cfg = configOutlineKind(path, host.tabs.find((t) => t.path === path)?.language);
        if (cfg) return import('../../../lib/components/configModel').then(async (m) => ({ symbols: m.configSymbols(cfg, text), problems: cfg === 'yaml' ? await m.yamlProblems(path, text) : undefined }));
        if (MAKEFILE_PATH.test(path)) return import('../../../lib/components/makefileModel').then((m) => ({ symbols: m.makefileSymbols(text) }));
        return api.bg.post<{ symbols: IdeSymbolNode[] }>('/ide/lsp/symbols', this.canOmitCleanLocalContent(host, path, content) ? { target: host.targetPayload, path } : { target: host.targetPayload, path, content: text }, sig);
      },
      (resp) => {
        host.symbolsByPath = { ...host.symbolsByPath, [path]: resp.symbols ?? [] };
        if (resp.problems) host.problems = [...host.problems.filter((d) => !(d.path === path && d.source === 'yaml')), ...resp.problems];
      },
      immediate ? 0 : BG_ANALYZE_DEBOUNCE_MS);
  }
}

export async function enforceTabCap(
  host: Pick<IdeBufferHost, 'tabs' | 'activePath' | 'splitPath' | 'canEditCollab' | 'saveFile'>,
  perf: Pick<IdeBufferPerfController, 'isTabDirty' | 'evictPaths' | 'conflictedPaths'>,
  maxTabs = readIdePreferences().maxOpenTabs,
  protectedPaths: Iterable<string> = [],
): Promise<string[]> {
  const cap = Math.max(15, Math.min(40, Math.floor(maxTabs || 20)));
  if (host.tabs.length <= cap) return [];
  const keep = new Set<string>(protectedPaths);
  if (host.activePath) keep.add(host.activePath);
  if (host.splitPath) keep.add(host.splitPath);
  const autoSave = readIdePreferences().autoSave;
  const evicted: string[] = [];

  while (host.tabs.length > cap) {
    const candidates = host.tabs
      .filter((t) => !t.pinned && !t.crashRecovery && t.path !== host.activePath && t.path !== host.splitPath && !keep.has(t.path) && (autoSave || !perf.isTabDirty(t)))
      .sort((a, b) => (a.lastAccessedAt ?? 0) - (b.lastAccessedAt ?? 0));
    const victim = candidates[0];
    if (!victim) break;
    if (perf.isTabDirty(victim)) {
      if (!autoSave || victim.readOnly || !host.canEditCollab || perf.conflictedPaths.has(victim.path)) {
        keep.add(victim.path);
        continue;
      }
      const saved = await host.saveFile(victim.path, false, { silent: true });
      if (!host.tabs.includes(victim) || host.tabs.length <= cap) break;
      if (!saved || victim.pinned || victim.path === host.activePath || victim.path === host.splitPath || perf.isTabDirty(victim)) {
        keep.add(victim.path);
        continue;
      }
    }
    host.tabs = host.tabs.filter((t) => t.path !== victim.path);
    evicted.push(victim.path);
    perf.evictPaths(host as IdeBufferHost, [victim.path], true);
  }
  return evicted;
}

export async function performCloseTab(host: IdeBufferHost, perf: IdeBufferPerfController, path: string): Promise<boolean> {
  perf.flush(host, path);
  const tab = host.tabs.find((t) => t.path === path); if (!tab) return false;
  if (perf.isTabDirty(tab)) {
    const prefs = readIdePreferences();
    if (prefs.autoSave && !tab.readOnly && host.canEditCollab && !perf.conflictedPaths.has(path)) { await host.saveFile(path, false, { silent: true }); perf.flush(host, path); }
    const afterAuto = host.tabs.find((t) => t.path === path);
    if (afterAuto !== tab) return false;
    if (perf.isTabDirty(afterAuto)) {
      const res = await confirmer.choose(`“${afterAuto.name}” has unsaved changes.`, { title: 'Unsaved changes', options: [{ label: 'Save', value: 'save', kind: 'primary' }, { label: 'Discard changes', value: 'discard', kind: 'danger' }] });
      if (!res.value || !host.tabs.includes(tab)) return false;
      if (res.value === 'save') {
        const saved = await host.saveFile(path); perf.flush(host, path);
        const latest = host.tabs.find((t) => t.path === path);
        if (!saved || latest !== tab || perf.isTabDirty(latest)) return false; // `#45`: keep tab open if newer keystrokes arrived during save
      }
    }
  }
  const idx = host.tabs.findIndex((t) => t.path === path);
  host.tabs = host.tabs.filter((t) => t.path !== path);
  perf.evictPaths(host, [path], true);
  if (host.tabs.length === 0) host.hasClosedAllTabs = true;
  if (host.activePath === path) host.activePath = host.tabs[Math.min(idx, host.tabs.length - 1)]?.path ?? null;
  if (host.splitPath === path) host.closeSplit();
  return true;
}

const tabReads = new WeakMap<IdeOpenTab, symbol>();
const latestOpen = new WeakMap<IdeBufferHost, symbol>();
export async function performOpenFile(
  host: IdeBufferHost & {
    readonly projectRoots: IdeProjectRoot[];
    recentPaths: string[];
    splitDirection: 'right' | 'down' | null;
    sharedBuffers: Record<string, { content: string; version: number }>;
    openInSplit(path: string, dir: 'right' | 'down'): void;
    jumpTo(path: string, line: number, col?: number): void;
    pushNavLocation(path: string, line: number, col?: number): void;
  },
  perf: IdeBufferPerfController,
  isNavigatingHistory: boolean,
  rawPath: string,
  opts: IdeOpenFileOpts = {},
): Promise<void> {
  const fullPath = host.resolvePath(rawPath);
  const request = Symbol();
  if (!opts.background) latestOpen.set(host, request);
  if (!opts.background && !isNavigatingHistory && host.activePath) host.pushNavLocation(host.activePath, host.cursorInfo.line, host.cursorInfo.col);
  host.recentPaths = [fullPath, ...host.recentPaths.filter((p) => p !== fullPath)].slice(0, 20);
  const isGuest = host.collabIsGuest;
  const external = isPathExternal(fullPath, host.projectRoots);
  const existing = host.tabs.find((t) => t.path === fullPath);
  const projectScoped = external && Boolean(existing?.projectScoped || (opts.projectScoped && !existing?.dirty));
  const sdkReadOnly = projectScoped || isReadOnlySdkOrCachePath(fullPath);
  const parentDir = fullPath.lastIndexOf('/') > 0 ? fullPath.slice(0, fullPath.lastIndexOf('/')) : host.target.root;
  const containingRoot = host.target.kind === 'local' ? findContainingRoot(fullPath, host.projectRoots) : null;
  const wantWarmLsp = opts.lane !== 'bg' && !opts.background;
  const readFileUrl = () => {
    // Warm the LSP without waiting for gutter or symbols on the critical file read.
    const include = wantWarmLsp ? 'warm_lsp' : undefined;
    if (external && !sdkReadOnly && host.target.kind === 'local' && fullPath.startsWith('/')) {
      const q = new URLSearchParams({ kind: 'local', root: parentDir, path: fullPath }); if (include) q.set('include', include);
      return `/ide/fs/file?${q.toString()}`;
    }
    if (containingRoot && !containingRoot.isPrimary && host.target.kind === 'local') return `/ide/fs/file?${host.targetQuery({ root: containingRoot.path, path: fullPath, include })}`;
    return `/ide/fs/file?${host.targetQuery({ path: fullPath, include })}`;
  };
  let tab: IdeOpenTab;
  const readTab = (): Promise<void> => {
    const p = read().finally(() => { if (perf.reads.get(fullPath) === p) perf.reads.delete(fullPath); });
    perf.reads.set(fullPath, p);
    return p;
  };
  // Reads belong to the original tab. A newer reload on it also supersedes this one.
  const read = async (): Promise<void> => {
    const ticket = Symbol();
    tabReads.set(tab, ticket);
    const current = () => host.tabs.includes(tab) && tabReads.get(tab) === ticket;
    try {
      const res = opts.prefetched?.path === fullPath ? opts.prefetched : await (opts.lane === 'bg' ? api.bg : api).get<IdeFileReadResp>(readFileUrl());
      const eol = detectTextEol(res.content); const normContent = normalizeEditorLf(res.content);
      const isReadOnly = Boolean(res.read_only) || Boolean(res.truncated) || sdkReadOnly;
      if (!current()) return;
      tab.eol = eol; tab.diskEols = diskEolsOf(res.content);
      const persisted = !opts.reload ? readIdeUndoDraft(tab.historyKey ?? fullPath) : null;
      const persistedSaved = persisted && typeof persisted.savedContent === 'string' ? normalizeEditorLf(persisted.savedContent) : null;
      const persistedDraft = persisted && typeof persisted.draftContent === 'string' ? normalizeEditorLf(persisted.draftContent) : null;
      if (persistedSaved !== null && persistedDraft !== null && persistedSaved === normContent && persistedDraft !== normContent && !isReadOnly) {
        tab.savedContent = normContent; tab.content = persistedDraft; tab.dirty = true; tab.sha256 = res.sha256; tab.crashRecovery = null;
      } else if (persistedSaved !== null && persistedDraft !== null && persistedSaved !== normContent && persistedDraft !== normContent && !isReadOnly) {
        perf.markClean(tab, normContent, res.sha256, true);
        tab.crashRecovery = { draftContent: persistedDraft, savedContent: persistedSaved, diskContent: normContent, diskSha: res.sha256 };
      } else perf.markClean(tab, normContent, res.sha256, isReadOnly && !!persisted);
      tab.language = ideTabLanguage(res.language, fullPath, normContent); tab.truncated = Boolean(res.truncated);
      tab.binary = Boolean(res.binary); tab.readOnly = isReadOnly; tab.loading = false;
      saveWorkspaceOpenTabs(host);
      if (host.activePath === fullPath || host.splitPath === fullPath) {
        const isMake = MAKEFILE_PATH.test(fullPath), cfgKind = configOutlineKind(fullPath, tab.language);
        const effectiveContent = tab.content, useBundled = !tab.dirty;
        if (useBundled && Array.isArray(res.gutter) && (!isMake || res.gutter.length > 0)) host.gutterByPath = { ...host.gutterByPath, [fullPath]: res.gutter };
        else void host.loadGutter(fullPath, effectiveContent, true);
        if (useBundled && Array.isArray(res.symbols) && ((!isMake && !cfgKind) || res.symbols.length > 0)) host.symbolsByPath = { ...host.symbolsByPath, [fullPath]: res.symbols };
        else void host.loadSymbols(fullPath, effectiveContent, true);
      }
    } catch (e) {
      if (current()) { tab.loading = false; tab.error = loadErrorText(e); }
    }
  };
  if (existing) {
    tab = existing;
    // Clear deferred before activation to avoid starting two reads.
    const unread = Boolean(existing.deferred);
    existing.deferred = false;
    if (projectScoped) {
      existing.projectScoped = true;
      existing.readOnly = true;
    }
    existing.preview = false;
    existing.lastAccessedAt = nextTabAccessStamp();
    if (opts.inSplit && host.activePath && host.tabs.some((t) => t.path === host.activePath)) host.openInSplit(fullPath, host.splitDirection ?? 'right'); else if (!opts.background) host.activePath = fullPath;
    if (opts.background && existing.loading && !unread && !opts.reload) return perf.reads.get(fullPath);
    if ((existing.error || opts.reload || unread) && !isGuest) {
      existing.error = null; existing.loading = true;
      await readTab();
    }
    if (!host.tabs.includes(tab) || latestOpen.get(host) !== request) return;
    if (opts.line) host.jumpTo(fullPath, opts.line, opts.col ?? 1);
    if (!isNavigatingHistory) host.pushNavLocation(fullPath, opts.line ?? 1, opts.col ?? 1);
    return;
  }
  const rawShared = host.sharedBuffers[fullPath]?.content ?? '';
  const sharedEol = detectTextEol(rawShared);
  const buf = normalizeEditorLf(rawShared);
  const historyKey = host.target.kind === 'ssh' ? ideHistoryKey(fullPath, host.target.connection_id) : undefined;
  const placeholder: IdeOpenTab = {
    path: fullPath, historyKey, name: ideBasename(fullPath), content: buf, savedContent: buf, dirty: Boolean(opts.defer && readIdeUndoDraft(historyKey ?? fullPath)), eol: sharedEol, sha256: '',
    language: detectIdeLanguage(fullPath), readOnly: sdkReadOnly, truncated: false, loading: !isGuest, error: null,
    preview: false, pinned: false, external, projectScoped, lastAccessedAt: nextTabAccessStamp(),
    ...(opts.defer && !isGuest ? { deferred: true } : {}),
  };
  host.tabs = [...host.tabs, placeholder];
  tab = host.tabs[host.tabs.length - 1]; // use the reactive tab, not its unwrapped initializer
  if (opts.inSplit && host.activePath && host.tabs.some((t) => t.path === host.activePath)) host.openInSplit(fullPath, host.splitDirection ?? 'right'); else if (!opts.background) host.activePath = fullPath;
  // A restored strip was capped when saved; a cap lowered since applies on the next open.
  if (!opts.defer) await enforceTabCap(host, perf, readIdePreferences().maxOpenTabs, [fullPath]);
  if (latestOpen.get(host) === request && host.tabs.includes(tab) && !isNavigatingHistory) host.pushNavLocation(fullPath, opts.line ?? 1, opts.col ?? 1);
  if (opts.defer || !host.tabs.includes(tab)) return;
  if (!isGuest) await readTab();
  if (latestOpen.get(host) === request && opts.line && host.tabs.includes(tab)) host.jumpTo(fullPath, opts.line, opts.col ?? 1);
}

export function performSaveFile(
  host: IdeBufferHost,
  perf: IdeBufferPerfController,
  path?: string,
  forceOverwrite = false,
  opts: { silent?: boolean } = {},
): Promise<boolean> {
  const key = (path ? host.resolvePath(path) : host.activePath) ?? '';
  const tab = host.tabs.find((t) => t.path === key);
  return tab ? perf.enqueuePathOp(key, () => saveFileNow(host, perf, tab, forceOverwrite, opts)) : Promise.resolve(false);
}

async function saveFileNow(
  host: IdeBufferHost,
  perf: IdeBufferPerfController,
  tab: IdeOpenTab,
  forceOverwrite: boolean,
  opts: { silent?: boolean },
): Promise<boolean> {
  const targetPath = tab.path;
  if (!host.tabs.includes(tab)) return false;
  if (tab.deferred) await host.openFile(targetPath, { background: true });
  await perf.reads.get(targetPath);
  if (!host.tabs.includes(tab) || tab.loading || tab.error) return false;
  if (tab.crashRecovery && perf.getBuffer(host, targetPath) === tab.savedContent) return false;
  const rawFlushed = perf.flush(host, targetPath);
  const contentToSave = normalizeEditorLf(rawFlushed);
  if (tab.readOnly || tab.truncated || !host.canEditCollab) return false;
  if (host.collabIsGuest) {
    const ok = await host.sendCollabEdit(targetPath, contentToSave, true);
    if (!ok || !host.tabs.includes(tab)) return false;
    tab.savedContent = contentToSave; tab.dirty = perf.getBuffer(host, targetPath) !== contentToSave;
    perf.conflictedPaths.delete(targetPath);
    if (tab.dirty) { perf.flush(host, targetPath); perf.scheduleAutoSave(host, targetPath); }
    else removeIdeUndoDraft(tab.historyKey ?? targetPath);
    notifySaved(targetPath, contentToSave); markSaveSucceeded(tab, targetPath);
    if (!opts.silent) toasts.success('Saved to shared session', tab.name);
    return true;
  }
  try {
    const prefs = readIdePreferences();
    const folders = host.targetPayload.project_folders ?? [];
    const inProject = folders.some((r) => targetPath === r || targetPath.startsWith(`${r}/`));
    const parentDir = targetPath.lastIndexOf('/') > 0 ? targetPath.slice(0, targetPath.lastIndexOf('/')) : host.target.root;
    const saveTarget = !inProject && host.target.kind === 'local'
      ? { ...host.targetPayload, additional_roots: [...(host.targetPayload.additional_roots ?? []), parentDir] }
      : host.targetPayload;
    const diskContent = serializeTabDiskContent(tab, contentToSave);
    const expected_sha256 = forceOverwrite ? undefined : await expectedDiskSha(tab);
    if (!host.tabs.includes(tab)) return false;
    const resp = await api.put<{ path: string; size: number; sha256: string }>('/ide/fs/file', {
      target: saveTarget, path: targetPath, content: diskContent, expected_sha256,
      local_history_enabled: prefs.localHistoryEnabled,
      local_history_retention_days: prefs.localHistoryRetentionDays,
    });
    if (!host.tabs.includes(tab)) return false;
    tab.savedContent = contentToSave; tab.sha256 = resp.sha256; tab.diskEols = diskEolsOf(diskContent);
    perf.conflictedPaths.delete(targetPath);
    const latest = perf.getBuffer(host, targetPath);
    tab.dirty = latest !== tab.savedContent;
    // Undo to the previous disk version during a save cancelled its draft and autosave.
    // Rebase any remaining edit on the text that actually reached the disk.
    if (tab.dirty) { perf.flush(host, targetPath); perf.scheduleAutoSave(host, targetPath); }
    else removeIdeUndoDraft(tab.historyKey ?? targetPath);
    notifySaved(targetPath, contentToSave); markSaveSucceeded(tab, targetPath);
    void host.loadGutter(targetPath, latest); void host.loadSymbols(targetPath, latest);
    return true;
  } catch (e) {
    if (!host.tabs.includes(tab)) return false;
    if (e instanceof ApiError && e.status === 409) {
      perf.conflictedPaths.add(targetPath);
      if (opts.silent) {
        if (diskConflictListeners.size) for (const fn of diskConflictListeners) fn(targetPath);
        else toasts.error(`Conflict on disk for ${tab.name}`, 'Save manually to overwrite or reload from disk.');
        return false;
      }
      let conflictMsg = `“${tab.name}” changed on disk since you opened it.`;
      while (true) {
        const choice = await confirmer.choose(conflictMsg, {
          title: 'File conflict on disk',
          options: [
            { label: 'Compare with disk', value: 'compare', kind: 'normal' },
            { label: 'Reload from disk', value: 'reload', kind: 'normal' },
            { label: 'Overwrite disk', value: 'overwrite', kind: 'danger' },
          ],
        });
        if (!host.tabs.includes(tab)) return false;
        if (choice.value === 'overwrite') return saveFileNow(host, perf, tab, true, {});
        if (choice.value === 'reload') { await host.openFile(targetPath, { reload: true }); return false; }
        if (choice.value === 'compare' && typeof window !== 'undefined') {
          try {
            const disk = await api.get<IdeFileReadResp>(`/ide/fs/file?${host.targetQuery({ path: targetPath })}`);
            window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: { mode: 'clipboard', path: targetPath, clipboardText: normalizeEditorLf(disk.content), leftLabel: 'On disk' } }));
            return false;
          } catch (compareErr) { conflictMsg = `Couldn’t read “${tab.name}” (${loadErrorText(compareErr)}). Retry Compare, Reload, or Overwrite.`; continue; }
        }
        return false;
      }
    }
    if (opts.silent) markSaveFailed(tab, targetPath, e, () => void host.saveFile(targetPath, false, {})); else { tab.saveError = loadErrorText(e); toastError(`Couldn’t save ${tab.name}`, e); }
    return false;
  }
}

/** The precondition for overwriting an existing file: the sha the tab was read with, or
 *  (a tab whose sha a collab save cleared) the hash of what the tab believes is on disk.
 *  Without one the daemon writes unconditionally, so this only gives up where WebCrypto
 *  is missing. */
export async function expectedDiskSha(tab: IdeOpenTab): Promise<string | undefined> {
  if (tab.sha256) return tab.sha256;
  return sha256HexOfText(serializeTabDiskContent(tab, tab.savedContent));
}

/** Re-read `paths` from disk after a workspace operation (Replace in Path, Rename) wrote
 *  them. A tab that still holds unsaved edits (its save failed or is in conflict) keeps
 *  them: it is not marked clean, its stale sha makes the next save ask, and its path is
 *  returned so the caller can say so. */
export async function reloadTabsFromDisk(host: IdeBufferHost, perf: IdeBufferPerfController, paths: Set<string>): Promise<string[]> {
  const kept: string[] = [];
  const normalized = new Set<string>();
  for (const p of paths) {
    normalized.add(p);
    normalized.add(normalizeMacPrivatePath(p));
    const resolved = host.resolvePath(p);
    normalized.add(resolved);
    normalized.add(normalizeMacPrivatePath(resolved));
  }
  // A tab not read yet reads the new disk copy when it is opened.
  const matching = host.tabs.filter(
    (tab) => !tab.deferred && (normalized.has(tab.path) || normalized.has(normalizeMacPrivatePath(tab.path))),
  );
  await Promise.allSettled(
    matching.map(async (tab) => {
      perf.flush(host, tab.path);
      if (tab.crashRecovery || perf.isTabDirty(tab)) { kept.push(tab.path); return; }
      const before = perf.getBuffer(host, tab.path), baseSha = tab.sha256;
      const containing = host.target.kind === 'local' && host.projectRoots
        ? findContainingRoot(tab.path, host.projectRoots)
        : null;
      const query = containing && !containing.isPrimary && host.target.kind === 'local'
        ? host.targetQuery({ root: containing.path, path: tab.path })
        : host.targetQuery({ path: tab.path });
      let fresh: IdeFileReadResp;
      try { fresh = await api.get<IdeFileReadResp>(`/ide/fs/file?${query}`); }
      catch (error) { if (host.tabs.includes(tab)) toastError(`Couldn’t reload ${tab.name}`, error); return; }
      if (!host.tabs.includes(tab) || tab.sha256 !== baseSha || tab.loading || tab.crashRecovery) return;
      // Typed into while the read was in flight: those keystrokes win over the disk copy.
      if (perf.getBuffer(host, tab.path) !== before) { kept.push(tab.path); return; }
      const eol = detectTextEol(fresh.content);
      const normContent = normalizeEditorLf(fresh.content);
      tab.eol = eol; tab.diskEols = diskEolsOf(fresh.content);
      tab.truncated = Boolean(fresh.truncated); tab.binary = Boolean(fresh.binary);
      tab.readOnly = Boolean(fresh.read_only) || Boolean(fresh.truncated) || Boolean(tab.external && tab.projectScoped) || isReadOnlySdkOrCachePath(tab.path);
      tab.error = null;
      host.replaceBufferContent?.(tab.path, normContent);
      perf.markClean(tab, normContent, fresh.sha256);
      notifySaved(tab.path, normContent);
      if (tab.path === host.activePath || tab.path === host.splitPath) {
        void host.loadGutter(tab.path, normContent);
        void host.loadSymbols(tab.path, normContent);
      }
    }),
  );
  return kept;
}

export async function performAgentEdit(
  host: IdeBufferHost, perf: IdeBufferPerfController, handleForPath: (resolvedPath: string) => IdeEditorHandle | null,
  rawPath: string, nextContent: string, range?: { from: number; to: number },
): Promise<boolean> {
  const fullPath = host.resolvePath(rawPath);
  const existing = host.tabs.find((t) => t.path === fullPath);
  const before = existing && !existing.loading && !existing.error ? perf.getBuffer(host, fullPath) : undefined;
  const wasMounted = (host.activePath === fullPath || host.splitPath === fullPath) && before !== undefined;
  const opening = host.splitPath !== fullPath || existing?.deferred ? host.openFile(fullPath, { preview: false, background: host.splitPath === fullPath }) : null;
  const tab = existing ?? host.tabs.find((t) => t.path === fullPath);
  await opening;
  if (tab?.loading) await perf.reads.get(fullPath);
  if (!wasMounted) await tick();
  if (!tab || !host.tabs.includes(tab) || tab.loading || tab.error || tab.crashRecovery || tab.binary || tab.readOnly || tab.truncated || !host.canEditCollab) return false;
  if (before !== undefined && perf.getBuffer(host, fullPath) !== before) return false;
  if (handleForPath(fullPath)?.applyAgentEdit?.(nextContent, range)) { perf.flush(host, fullPath); return true; }
  const cur = perf.getBuffer(host, fullPath);
  const from = range ? Math.max(0, Math.min(cur.length, range.from)) : 0;
  const to = range ? Math.max(from, Math.min(cur.length, range.to)) : cur.length;
  host.updateBuffer(fullPath, range ? `${cur.slice(0, from)}${nextContent}${cur.slice(to)}` : nextContent);
  perf.flush(host, fullPath);
  return true;
}
