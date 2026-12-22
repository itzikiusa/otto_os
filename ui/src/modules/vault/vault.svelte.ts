import { safeJsonParseArray, safeJsonParseObject } from '../../lib/safeJson';
import { vaultConflictKind } from './vaultConflict';
import { passages } from './passages.svelte';
import {
  collapseAllNodes,
  findTreeNode,
  patchTreeNode,
  refreshVisibleTree, type RefreshNode,
  revealTreeNodes,
} from './treeRefresh';
import { appendBacklinks, toBacklinkPage } from './backlinkPaging';
import {
  ancestorFoldersOf, buildDirAgentPrefill, buildGroupAgentPrefill, buildReviewFixBundlePrefill,
  buildReviewFixNotePrompt, clearPropertyDraft, closeOtherVaultTabs, closeRightVaultTabs,
  hasDirtyPropertyDraft, jumpNavStack, linkSignature, mergeTreeLevel, parseVaultViewMode,
  pruneNavStack, pushNavHistory, quoteSearchPathToken, recordRecentPath, remapVaultRename, sameVaultStatus,
  stepNavBack, stepNavForward, type VaultNoteViewMode,
} from './vaultNavigation';
export { linkSignature, vaultConflictKind };
// Vault module store — the docs home. One class instance holds the vault
// list + selection, the lazy file tree, the open note (edit/split/read), panels,
// and status polling (only while the page is visible).

import {
  assetPath, createVault, createVaultFolder, deleteVault, deleteVaultNote, listDocsRuns,
  listVaults, okfIndexes, okfValidate, patchVault, renameVaultPath, rescanVault,
  vaultBacklinks, vaultDir, vaultNote, vaultSearch, vaultStatus, vaultSwitcher, vaultTags, writeVaultNote,
} from '../../lib/api/vault';
import { ApiError } from '../../lib/api/client';
import { dropFileUpdate, readVaultFile, showFileRead, takeFileRead, type VaultFileRead } from './vaultFileRead';
import type {
  OkfReport, Vault, VaultBacklink, VaultDirEntry, VaultDocsRun, VaultNote,
  VaultSearchHit, VaultStatus, VaultSwitchHit, VaultTagCount,
} from '../../lib/api/types';
import { ws } from '../../lib/stores/workspace.svelte';
import { toasts } from '../../lib/toast.svelte';
import { loadErrorText } from '../../lib/loadError';
import { confirmer } from '../../lib/confirm.svelte';
import { lsGet, lsSet } from '../../lib/storage';
import { pollWhileVisible, type Poller } from '../../lib/poll';

export type { VaultNoteViewMode };

export type LeftMode = 'files' | 'search' | 'tags';
export type CenterMode = 'note' | 'graph' | 'empty' | 'docs-agents' | 'file' | 'trash' | 'history';

/** One open page in the vault center pane (persisted per vault). */
export interface VaultTab {
  kind: 'note' | 'file';
  path: string;
}

/** Text files bigger than this lose the rich views (pretty JSON, OpenAPI,
 * syntax highlight) and render in the virtualized plain-text viewer instead. */
export const RICH_TEXT_MAX = 2_000_000;
const SEARCH_PAGE_SIZE = 50;

/** A row of the flattened, lazily-loaded file tree. */
export type TreeNode = RefreshNode<VaultDirEntry>;

const LAST_VAULT_KEY = 'otto_vault_last';
const VIEW_MODE_KEY = 'otto_vault_view';
const TABS_KEY = 'otto_vault_tabs';
const RECENTS_KEY = 'otto_vault_recents';

class VaultStore {
  vaults = $state.raw<Vault[]>([]);
  current = $state.raw<Vault | null>(null);
  status = $state.raw<VaultStatus | null>(null);
  loading = $state(false);
  /** Why listing the vaults failed — the page shows it inline with Retry
   *  (a failed list must never look like "no vaults yet"). */
  loadError = $state<string | null>(null);

  leftMode = $state<LeftMode>('files');
  centerMode = $state<CenterMode>('empty');
  graphLocal = $state(false);
  historyPath = $state('');
  historySince = $state('');

  // File tree (roots of the current vault) — $state.raw avoids deep-proxying 10k+ nodes (IU-2).
  roots = $state.raw<TreeNode[]>([]);
  treeLoading = $state(false);
  treeError = $state('');

  // Open note.
  note = $state.raw<VaultNote | null>(null);
  notePath = $state<string | null>(null);
  noteOpenError = $state<{ path: string; message: string; opts: { edit?: boolean; newTab?: boolean; reveal?: boolean } } | null>(null);
  editing = $state(false);
  viewMode = $state<VaultNoteViewMode>('read');
  lastEditMode: 'edit' | 'split' = 'edit';
  /** Monotonic counter bumped only on explicit user open intents (note/file/view
   *  open), NOT on autosave or background status refreshes — drives phone ListDetail. */
  openIntentSeq = $state(0);
  backStack = $state.raw<string[]>([]);
  forwardStack = $state.raw<string[]>([]);
  recentPaths = $state.raw<string[]>([]);
  pendingMatch = $state<{ path: string; text: string; seq: number } | null>(null);
  revealRequest = $state<{ path: string; seq: number } | null>(null);
  listRevealSeq = $state(0);
  headingScrollRequest = $state<{ text: string; occ?: number; line?: number; seq: number } | null>(null);
  detailSectionRequest = $state<{ section: string; seq: number } | null>(null);
  activeHeadingId = $state('');
  searchFocusSeq = $state(0);
  private matchSeq = 0;
  private revealSeq = 0;
  private headingSeq = 0;
  private detailSecSeq = 0;
  private searchAbort: AbortController | null = null;
  get canGoBack(): boolean { return this.backStack.length > 0; }
  get canGoForward(): boolean { return this.forwardStack.length > 0; }
  draft = $state('');
  dirty = $state(false);
  saving = $state(false);
  /** Non-conflict failure from the latest save attempt — shown inline with Retry. */
  saveError = $state<string | null>(null);
  /** Epoch-ms of the latest completed save (drives brief "Saved" feedback). */
  lastSavedAt = $state(0);
  /** 409 conflict from autosave — the banner offers Reload / Overwrite. */
  conflict = $state(false);
  /** The loaded pages of backlinks; `backlinksTotal` counts every one. */
  backlinks = $state.raw<VaultBacklink[]>([]);
  backlinksTotal = $state(0);
  backlinksLoading = $state(false);
  backlinksError = $state('');
  private backlinksGeneration = 0;
  loadingMoreBacklinks = $state(false);

  // Open tabs — multiple notes/files at once, persisted per vault (survives
  // module switches AND app restarts; restored in select()).
  tabs = $state<VaultTab[]>([]);
  activeTab = $state(-1);

  // Non-markdown file viewer (centerMode 'file').
  filePath = $state<string | null>(null);
  fileText = $state<string | null>(null);
  fileBlobUrl = $state<string | null>(null);
  fileSize = $state(0);
  fileLoading = $state(false);
  fileError = $state('');
  fileUpdate = $state.raw<VaultFileRead | null>(null); // a newer HTML page or PDF: shown when the reader asks

  // Search / tags panels.
  searchQuery = $state('');
  searchHits = $state.raw<VaultSearchHit[]>([]);
  searchHasMore = $state(false);
  searching = $state(false);
  /** Why the last search failed (inline in the panel with Retry, not a toast). */
  searchError = $state<string | null>(null);
  /** The query the current `searchHits` answer — lets the panel tell "no
   *  results" apart from "typed but not run yet" (search runs on Enter). */
  searchedQuery = $state('');
  tags = $state.raw<VaultTagCount[]>([]);
  tagsLoading = $state(false);
  tagsError = $state('');
  lookupGeneration = $state(0);
  private tagsSequence = 0;

  // Quick switcher.
  switcherOpen = $state(false);

  // Docs agents — the SELECTED run (live or history). The view owns the 1.5s
  // poll timer; the run lives here so switching to a note or the graph and
  // back doesn't lose it. `docsRuns` is the server-persisted list (docs +
  // refine, newest-first) — the durable source the view refetches on mount,
  // which is what makes runs survive tab switches AND app restarts.
  docsRun = $state.raw<VaultDocsRun | null>(null);
  docsRuns = $state.raw<VaultDocsRun[]>([]);
  /** Target-folder prefill for the docs-agent form ("Docs agent here"). */
  docsAgentsDir = $state('');
  /** One-shot prompt/skills prefill for the docs-agent form ("Review + fix
   *  docs" on a folder, "Send to agent to fix" on a findings run). The view
   *  consumes it on open. */
  docsAgentsPrefill = $state<{
    prompt: string;
    skills: string[];
    autorun?: boolean;
    /** Writer rows to run with (group bar's provider/model picker); the form's
     *  defaults apply when absent. */
    agents?: { provider: string; model?: string }[];
  } | null>(null);
  /** One-shot "Review + fix" request for a note: NoteView auto-opens the
   *  refine drawer and the drawer auto-sends this prompt for the given path. */
  pendingRefine = $state<{ path: string; prompt: string } | null>(null);

  private activeDocsRunsSrc: VaultDocsRun[] | null = null;
  private activeDocsRunsCache: VaultDocsRun[] = [];
  /** Runs still moving — drives the topbar "agents running" chip (memoized per docsRuns ref). */
  get activeDocsRuns(): VaultDocsRun[] {
    const runs = this.docsRuns;
    if (runs !== this.activeDocsRunsSrc) {
      this.activeDocsRunsSrc = runs;
      this.activeDocsRunsCache = runs.filter((r) => r.state === 'running' || r.state === 'summarizing' || r.state === 'reviewing' || r.state === 'revising');
    }
    return this.activeDocsRunsCache;
  }

  /** Provider label for a `_drafts/docs-run-<run8>/agent-<n>` folder row —
   *  the tree shows WHICH agent wrote each drafts folder. */
  draftAgentLabel(path: string): string | null {
    const m = /^_drafts\/docs-run-([A-Za-z0-9]+)\/agent-(\d+)$/.exec(path);
    if (!m) return null;
    const run = this.docsRuns.find((r) => r.id.startsWith(m[1]));
    const a = run?.agents[Number(m[2]) - 1];
    if (!a) return null;
    return a.model ? `${a.provider} · ${a.model}` : a.provider;
  }

  /** Refresh the persisted runs list (newest-first; live runs overlaid). */
  async refreshDocsRuns(): Promise<void> {
    if (!this.current) return;
    const vaultId = this.current.id;
    const wasActive = new Set(this.activeDocsRuns.map((r) => r.id));
    try {
      const runs = await listDocsRuns(this.wsId, vaultId);
      // Async guard: drop the result if the vault changed under us.
      if (this.current?.id !== vaultId) return;
      // Polled every 5 s: compare lightweight run signatures instead of full JSON.stringify.
      const sig = runs
        .map((r) => `${r.id}\0${r.state}\0${r.finished_at ?? r.started_at}\0${r.written.length}\0${r.error ?? ''}\0${r.review?.state ?? ''}\0${r.review?.current_iteration ?? 0}\0${r.agents.length}`)
        .join('\n');
      if (sig !== this.docsRunsSig) {
        this.docsRunsSig = sig;
        this.docsRuns = runs;
      }
      // A run just finished (possibly launched outside this UI, e.g. over
      // MCP) — its drafts were consolidated/trashed, so refresh the tree.
      const finished = runs.some(
        (r) => wasActive.has(r.id) && r.state !== 'running' && r.state !== 'summarizing',
      );
      if (finished) {
        void this.refreshTree();
        void this.refreshStatus();
      }
    } catch {
      /* transient — the view's poll retries */
    }
  }

  // OKF.
  okfReport = $state.raw<OkfReport | null>(null);
  okfBusy = $state(false);

  private fileLoadSeq = 0;
  fileEtag: string | null = null; private fileSeen: string | null = null; // the bytes shown; the index generation they were read at
  private noteLoadSeq = 0;
  private openingPath = '';
  get noteNavigationVersion(): number { return this.noteLoadSeq; }
  private searchSeq = 0;
  private savePromise: Promise<boolean> | null = null;

  private poller: Poller | null = null;
  private docsRunsSig = '';
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  /** Bumped by every successful own save — a status poll that raced one
   *  leaves the cascade to the save's own (targeted) refresh. */
  private saveEpoch = 0;
  /** Debounced localStorage draft (see `persistDraft`). */
  private draftPending: { key: string; content: string; hash: string | undefined; dirty: boolean } | null = null;
  private draftTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly onPageHide = (): void => this.flushDraft();
  /** Consecutive "vault busy" save failures — drives the retry backoff. */
  private busyRetries = 0;

  get wsId(): string {
    return ws.current?.id ?? '';
  }

  // -- lifecycle -------------------------------------------------------------

  private listSeq = 0;
  private lastLoadedAt = 0;
  private lastLoadedWs = '';

  async load(force = false): Promise<void> {
    if (!this.wsId) return;
    if (!force && this.lastLoadedWs === this.wsId && this.vaults.length > 0 && this.current && this.roots.length > 0 && Date.now() - this.lastLoadedAt < 30_000) return;
    const wsId = this.wsId, seq = ++this.listSeq;
    const current = () => this.wsId === wsId && this.listSeq === seq;
    this.loading = true;
    try {
      const vaults = await listVaults(wsId);
      if (!current()) return;
      this.vaults = vaults;
      this.loadError = null; this.lastLoadedAt = Date.now(); this.lastLoadedWs = this.wsId;
      const lastId = Number(lsGet(LAST_VAULT_KEY) ?? lsGet(`${LAST_VAULT_KEY}:${this.wsId}`) ?? 0);
      const pick = this.vaults.find((v) => v.id === lastId) ?? this.vaults[0] ?? null;
      await this.select(pick?.id ?? null);
    } catch (e) { if (current()) this.loadError = msg(e); }
    finally { if (this.listSeq === seq) this.loading = false; }
  }

  async select(id: number | null): Promise<void> {
    const v = this.vaults.find((x) => x.id === id) ?? null;
    // Returning to the same vault refreshes its data without losing the view.
    if (v && this.current?.id === v.id && this.roots.length > 0) {
      this.current = v;
      void this.refreshStatus();
      void this.refreshDocsRuns();
      return;
    }
    const wsId = this.wsId, seq = this.listSeq;
    if (!(await this.canLeaveNote()) || this.wsId !== wsId || this.listSeq !== seq) return;
    this.noteLoadSeq += 1;
    this.noteOpenError = null;
    this.current = v;
    this.lookupGeneration++; this.tagsSequence++; this.tags = []; this.tagsError = ''; this.tagsLoading = false;
    this.status = null; this.dirty = false; this.conflict = false; this.saveError = null; this.lastSavedAt = 0;
    this.activeHeadingId = ''; this.note = null; this.notePath = null;
    this.backlinks = []; this.backlinksTotal = 0; this.backlinksGeneration++;
    this.backlinksLoading = false; this.backlinksError = ''; this.loadingMoreBacklinks = false;
    this.searchSeq++; this.setSearchResults('', []); this.searching = false; this.searchError = null;
    this.okfReport = null; this.okfBusy = false; this.treeEpoch++; this.roots = []; this.treeLoading = false; this.treeError = '';
    this.docsRun = null; this.docsRuns = []; this.docsRunsSig = ''; this.docsAgentsDir = '';
    this.tabs = []; this.activeTab = -1; this.backStack = []; this.forwardStack = [];
    passages.reset();
    this.pendingMatch = null; this.recentPaths = []; this.clearFileView(); this.centerMode = 'empty';
    if (!v) return;
    lsSet(LAST_VAULT_KEY, String(v.id));
    this.viewMode = parseVaultViewMode(lsGet(`${VIEW_MODE_KEY}:${v.id}`));
    this.editing = this.viewMode !== 'read';
    const savedRecents = safeJsonParseArray<unknown>(lsGet(`${RECENTS_KEY}:${v.id}`), []);
    this.recentPaths = savedRecents.filter((x): x is string => typeof x === 'string');
    void this.refreshStatus();
    void this.refreshDocsRuns();
    void this.loadTags();
    await Promise.all([this.loadRoot(), this.restoreView()]);
  }

  startPolling(): void {
    this.stopPolling();
    // A settle-then-schedule chain (lib/poll): never two status requests in
    // flight, paused while the window is hidden.
    this.poller = pollWhileVisible(async () => {
      if (!this.current) return;
      // One request a tick when idle: the runs list (the topbar chip that says
      // agents are writing here) is re-read only while a run is active or the
      // index moved, which is what an agent writing into the vault does.
      const before = this.status;
      await this.refreshStatus();
      void this.refreshOpenFile();
      if (this.activeDocsRuns.length || this.status !== before) await this.refreshDocsRuns();
    }, { ms: 5000, immediate: false });
    if (typeof window !== 'undefined') window.addEventListener('pagehide', this.onPageHide);
  }

  stopPolling(): void {
    this.poller?.stop();
    this.poller = null;
    if (typeof window !== 'undefined') window.removeEventListener('pagehide', this.onPageHide);
    this.flushDraft();
  }

  /**
   * Poll the index status and react to what changed. Assigns `status` ONLY
   * when a field differs — the graph and typeahead key off it, and a fresh
   * but equal object every 5 s used to refetch + re-lay-out the whole graph.
   *
   * `own` = the refresh that follows OUR save: saving note X cannot change
   * X's backlinks, and the PUT already returned X's meta, so the cascade is
   * limited to what the save could have changed (tree titles/counts, tags).
   */
  async refreshStatus(own?: { titleChanged: boolean; tagsChanged: boolean }): Promise<void> {
    if (!this.current) return;
    const id = this.current.id, epoch = this.saveEpoch;
    try {
      const prev = this.status;
      const next = await vaultStatus(this.wsId, id);
      if (this.current?.id !== id) return;
      // A save landed while this poll was in flight: its own refresh handles it.
      if (!own && (this.saving || epoch !== this.saveEpoch)) return;
      if (!sameVaultStatus(prev, next)) this.status = next;
      if (!prev) return;
      // Completed timestamps cover content-only edits and scans too fast to
      // observe the intermediate scanning state.
      const countsChanged = prev.notes !== next.notes || prev.attachments !== next.attachments;
      const graphKnown = prev.graph_generation != null && next.graph_generation != null;
      const graphChanged = graphKnown ? prev.graph_generation !== next.graph_generation : true;
      const changed = (next.generation != null ? prev.generation !== next.generation : prev.last_scan_at !== next.last_scan_at) ||
          (prev.scan_state === 'scanning' && next.scan_state === 'idle') || countsChanged;
      if (!changed) return;
      if (own) {
        if (countsChanged || own.titleChanged) void this.refreshTree();
        if (own.tagsChanged || prev.tags !== next.tags) void this.loadTags();
        if (this.leftMode === 'search' && this.searchQuery) void this.runSearch();
        return;
      }
      void this.refreshTree(); // a rename/move keeps the counts; only expanded levels re-list
      if (prev.tags !== next.tags || (graphChanged && (this.leftMode === 'tags' || this.tags.length > 0))) void this.loadTags();
      await this.refreshOpenNote();
      if (this.notePath && (graphChanged || prev.links !== next.links)) void this.reloadBacklinks();
      if (this.leftMode === 'search' && this.searchQuery) void this.runSearch();
    } catch { /* transient — next poll retries */ }
  }

  /** Never advance a dirty buffer's base hash to an external version. */
  async refreshOpenNote(): Promise<void> {
    if (!this.current || !this.notePath || this.saving) return;
    const id = this.current.id, path = this.notePath, epoch = this.saveEpoch;
    let n: VaultNote;
    try { n = await vaultNote(this.wsId, id, path); } catch { return; }
    // A save that started (or finished) during this GET makes the response
    // older than our own write: adopting it reverted the editor and raised a
    // false conflict on the next keystroke (S18-20).
    if (this.current?.id !== id || this.notePath !== path || this.saving || epoch !== this.saveEpoch) return;
    if (this.dirty) {
      if (n.meta.hash !== this.note?.meta.hash) this.conflict = true;
    } else {
      this.note = n;
      this.draft = n.raw;
      this.conflict = false;
    }
  }

  /** A mutation may finish after the user has left and revisited this vault. */
  private selectionOwner(): () => boolean {
    const id = this.current?.id, workspace = this.wsId, generation = this.lookupGeneration;
    return () => this.current?.id === id && this.wsId === workspace && this.lookupGeneration === generation;
  }

  // -- vault management --------------------------------------------------------

  async create(name: string, rootPath: string | undefined, okf: boolean): Promise<void> {
    const v = await createVault(this.wsId, { name, root_path: rootPath, okf });
    this.vaults = [...this.vaults, v];
    await this.select(v.id);
    toasts.success(`Vault "${v.name}" registered`);
  }

  async unregister(id: number): Promise<void> {
    if (this.current?.id === id && !(await this.canLeaveNote())) return;
    const name = this.vaults.find((v) => v.id === id)?.name ?? 'the vault';
    try {
      await deleteVault(this.wsId, id);
    } catch (e) {
      toasts.error(`Couldn’t unregister “${name}”`, msg(e));
      return;
    }
    this.vaults = this.vaults.filter((v) => v.id !== id);
    this.listSeq++; this.loading = false;
    if (this.current?.id === id) await this.select(this.vaults[0]?.id ?? null);
    toasts.success(`Unregistered “${name}”`, 'Its files are untouched. Add the folder again (Add vault…) to bring it back.');
  }

  async toggleOkf(): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner();
    const on = !this.current.okf;
    try {
      const v = await patchVault(this.wsId, this.current.id, { okf: on });
      this.vaults = this.vaults.map((x) => (x.id === v.id ? v : x));
      if (current()) this.current = v;
    } catch (e) {
      toasts.error(on ? 'Couldn’t turn OKF mode on' : 'Couldn’t turn OKF mode off', msg(e));
    }
  }

  /** Router leave-guard (VaultPage): land a pending autosave before the page
   *  goes away, so a failed save still toasts while the user can act on it.
   *  Never blocks and never asks — the draft is also kept on this Mac and
   *  restored on return, and a disk conflict is resolved from its banner. */
  async flushBeforeLeave(): Promise<boolean> {
    if ((this.dirty || this.saving) && !this.conflict) await this.saveNow().catch(() => false);
    return true;
  }

  async rescan(): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner();
    try {
      const status = await rescanVault(this.wsId, this.current.id);
      if (!current()) return;
      this.status = status;
      await this.refreshTree();
      toasts.success('Vault rescanned');
    } catch (e) {
      toasts.error('Couldn’t rescan the vault', msg(e));
    }
  }

  // -- file tree ----------------------------------------------------------------

  async loadRoot(): Promise<void> {
    if (!this.current) return;
    const id = this.current.id, wsId = this.wsId, sequence = ++this.treeRefreshSequence;
    const current = () => this.current?.id === id && this.wsId === wsId && sequence === this.treeRefreshSequence;
    this.treeLoading = true;
    this.treeError = '';
    try {
      const listing = await vaultDir(wsId, id, '');
      if (!current()) return;
      this.treeEpoch++;
      this.roots = mergeTreeLevel(this.roots, listing.entries, 0);
    } catch (e) {
      if (current()) this.treeError = msg(e);
    } finally {
      if (current()) this.treeLoading = false;
    }
  }

  private directoryLoads = new Map<string, object>();
  private treeEpoch = 0;

  async toggleDir(node: TreeNode): Promise<void> {
    this.invalidateTreeRefresh();
    const path = node.entry.path;
    const live = findTreeNode(this.roots, path) ?? node;
    const owner = {};
    this.directoryLoads.set(path, owner);
    const nextOpen = !live.open;
    if (nextOpen && !live.loaded && this.current) {
      const id = this.current.id, wsId = this.wsId, epoch = this.treeEpoch;
      const current = () => this.current?.id === id && this.wsId === wsId && this.treeEpoch === epoch
        && this.directoryLoads.get(path) === owner;
      this.roots = patchTreeNode(this.roots, path, { open: true, loading: true });
      try {
        const children = await refreshVisibleTree(live.children,
          async p => (await vaultDir(wsId, id, p)).entries, current,
          path, live.depth + 1);
        if (current()) {
          this.roots = patchTreeNode(this.roots, path, { children, loaded: true, loading: false });
        }
      } catch (e) {
        if (current()) {
          this.roots = patchTreeNode(this.roots, path, { open: false, loading: false });
          toasts.error(`Couldn’t open “${live.entry.name}”`, msg(e));
        }
      } finally {
        if (this.directoryLoads.get(path) === owner && this.treeEpoch === epoch) {
          const cur = findTreeNode(this.roots, path);
          if (cur?.loading) this.roots = patchTreeNode(this.roots, path, { loading: false });
        }
      }
      return;
    }
    this.roots = patchTreeNode(this.roots, path, { open: nextOpen, loading: false });
  }

  collapseAll(): void {
    this.invalidateTreeRefresh();
    this.treeEpoch++;
    this.roots = collapseAllNodes(this.roots);
  }

  async expandAll(): Promise<void> {
    if (!this.current) return;
    const dirs = this.roots.filter((n) => n.entry.kind === 'dir');
    await Promise.all(dirs.map((d) => (d.open ? Promise.resolve() : this.toggleDir(d))));
  }

  /** Depth-first flatten of the open tree for the virtualized list. */
  flatTree(): TreeNode[] {
    const out: TreeNode[] = [];
    const visit = (nodes: TreeNode[]) => {
      for (const n of nodes) {
        out.push(n);
        if (n.entry.kind === 'dir' && n.open && n.loaded) visit(n.children);
      }
    };
    visit(this.roots);
    return out;
  }

  private invalidateTreeRefresh(): void {
    ++this.treeRefreshSequence;
    if (this.treeRefreshing) this.treeRefreshPending = true;
  }

  private treeRefreshing = false;
  private treeRefreshPending = false;
  private treeRefreshSequence = 0;

  /** Coalesce invalidations, keeping one follow-up if a generation arrives
   * while requests are running. Collapsed branches reload when opened. */
  async refreshTree(): Promise<void> {
    if (!this.current) return;
    this.treeRefreshPending = true;
    if (this.treeRefreshing) return;
    this.treeRefreshing = true;
    try {
      while (this.treeRefreshPending && this.current) {
        this.treeRefreshPending = false;
        await this.refreshTreeInner();
      }
    } finally {
      this.treeRefreshing = false;
    }
  }

  private async refreshTreeInner(): Promise<void> {
    if (!this.current) return;
    const id = this.current.id, wsId = this.wsId, sequence = ++this.treeRefreshSequence;
    const current = () => this.current?.id === id && this.wsId === wsId && sequence === this.treeRefreshSequence;
    const roots = await refreshVisibleTree(this.roots,
      async path => (await vaultDir(wsId, id, path)).entries, current);
    if (current()) {
      this.treeEpoch++;
      this.roots = roots;
    }
  }

  async revealInTree(path: string): Promise<void> {
    if (!this.current || !path) return;
    this.leftMode = 'files';
    this.listRevealSeq += 1;
    const id = this.current.id, wsId = this.wsId, dirs = ancestorFoldersOf(path);
    let walk = this.roots, firstMissing = dirs.length;
    for (let i = 0; i < dirs.length; i++) {
      const node = walk.find((n) => n.entry.kind === 'dir' && n.entry.path === dirs[i]);
      if (!node || !node.loaded) { firstMissing = i; break; }
      walk = node.children;
    }
    const fetched = new Map<string, VaultDirEntry[]>();
    if (firstMissing < dirs.length) {
      const toFetch = dirs.slice(firstMissing);
      const listings = await Promise.all(toFetch.map((d) => vaultDir(wsId, id, d).then((res) => res.entries).catch(() => null)));
      if (this.current?.id !== id) return;
      for (let i = 0; i < toFetch.length; i++) if (listings[i]) fetched.set(toFetch[i], listings[i]!);
    }
    this.roots = revealTreeNodes(this.roots, dirs, fetched);
    this.revealRequest = { path, seq: ++this.revealSeq };
  }

  async open(path: string, opts: { edit?: boolean; newTab?: boolean; matchText?: string; fromHistory?: boolean; reveal?: boolean } = {}): Promise<void> {
    await this.openChecked(path, opts);
  }

  private async openChecked(path: string, opts: { edit?: boolean; newTab?: boolean; matchText?: string; fromHistory?: boolean; reveal?: boolean } = {}): Promise<boolean> {
    if (!this.current) return false;
    const prevPath = this.notePath;
    if (!(await this.openNoteInPlace(path, opts))) return false;
    if (!opts.fromHistory && prevPath && prevPath !== path) {
      const nav = pushNavHistory(this.backStack, prevPath, path);
      this.backStack = nav.backStack; this.forwardStack = nav.forwardStack;
      passages.keep(this.backStack);
    }
    this.recentPaths = recordRecentPath(this.recentPaths, path);
    lsSet(`${RECENTS_KEY}:${this.current.id}`, JSON.stringify(this.recentPaths));
    if (opts.matchText?.trim()) this.pendingMatch = { path, text: opts.matchText.trim(), seq: ++this.matchSeq };
    this.claimTab({ kind: 'note', path }, opts.newTab);
    passages.open(path, opts.fromHistory);
    this.persistView();
    return true;
  }

  private async commitHistoryOpen(target: string, nextBack: string[], nextFwd: string[]): Promise<void> {
    const prevBack = this.backStack, prevFwd = this.forwardStack;
    if (await this.openChecked(target, { fromHistory: true }) && this.backStack === prevBack && this.forwardStack === prevFwd) {
      this.backStack = nextBack; this.forwardStack = nextFwd;
    }
  }
  async navigateBack(): Promise<void> {
    const s = stepNavBack(this.backStack, this.forwardStack, this.notePath);
    if (s) await this.commitHistoryOpen(s.target, s.backStack, s.forwardStack);
  }
  async navigateForward(): Promise<void> {
    const s = stepNavForward(this.backStack, this.forwardStack, this.notePath);
    if (s) await this.commitHistoryOpen(s.target, s.backStack, s.forwardStack);
  }
  async navigateBackTo(index: number): Promise<void> {
    const s = jumpNavStack(this.backStack, this.forwardStack, this.notePath, index);
    if (s) await this.commitHistoryOpen(s.target, s.sourceStack, s.otherStack);
  }
  async navigateForwardTo(index: number): Promise<void> {
    const s = jumpNavStack(this.forwardStack, this.backStack, this.notePath, index);
    if (s) await this.commitHistoryOpen(s.target, s.otherStack, s.sourceStack);
  }

  scrollToHeading(text: string, occ = 0, line?: number): void { this.headingScrollRequest = { text, occ, line, seq: ++this.headingSeq }; }
  openDetailSection(section: string): void { this.detailSectionRequest = { section, seq: ++this.detailSecSeq }; }

  /** Open / Rename / Trash / tab switches all pass through here. A refusal
   *  says why (S18-21) — a silent no-op read as a dead click. */
  private async canLeaveNote(): Promise<boolean> {
    if (this.conflict && this.dirty) {
      this.warnLeaveBlocked();
      return false;
    }
    if (this.dirty || this.saving) {
      const ok = await this.saveNow();
      // A generic failure already toasted inside saveNow; name the cases
      // that otherwise return quietly.
      if (!ok && this.conflict) this.warnLeaveBlocked();
      else if (!ok && this.holdAutosave) {
        toasts.warn(`Answer the pending “Save?” for ${this.noteLabel()} first`, 'Otto’s edit is waiting for your OK.');
      }
      if (!ok) return false;
    }
    if (this.current && this.notePath && hasDirtyPropertyDraft(this.current.id, this.notePath)) {
      const owner = this.selectionOwner(), path = this.notePath;
      const discard = await confirmer.ask(
        `You have unapplied property edits on ${this.noteLabel()}. Discard them and leave?`,
        { title: 'Unapplied property edits', confirmLabel: 'Discard edits', danger: true },
      );
      if (!discard || !owner() || this.notePath !== path) return false;
      clearPropertyDraft(this.current.id, this.notePath);
    }
    return true;
  }

  private noteLabel(): string {
    return this.notePath?.split('/').pop() || 'this note';
  }

  private warnLeaveBlocked(): void {
    toasts.warn(
      `Resolve the conflict on ${this.noteLabel()} first`,
      'The banner above the note lets you keep your version or load the one on disk.',
    );
  }

  /** Commit navigation only after a successful save and read. */
  private async openNoteInPlace(path: string, opts: { edit?: boolean; newTab?: boolean; reveal?: boolean } = {}): Promise<boolean> {
    if (!this.current) return false;
    const id = this.current.id, wsId = this.wsId, seq = ++this.noteLoadSeq;
    const current = () => this.current?.id === id && this.wsId === wsId && this.noteLoadSeq === seq;
    this.noteOpenError = null; this.openingPath = path;
    if (!(await this.canLeaveNote()) || !current()) return false;
    const epochBeforeRead = this.saveEpoch;
    const prevOpenPath = this.notePath;
    try {
      let n = await vaultNote(wsId, id, path);
      if (!current()) return false;
      // The existing editor remains usable during the read. Save any edits
      // typed meanwhile before replacing it, and recheck navigation ownership.
      if (!(await this.canLeaveNote()) || !current()) return false;
      if (path === prevOpenPath && this.saveEpoch !== epochBeforeRead && this.note) n = this.note;
      if (this.notePath !== path) {
        this.backlinksGeneration++;
        this.backlinks = []; this.backlinksTotal = 0;
        this.backlinksError = '';
        this.backlinksLoading = false;
        this.loadingMoreBacklinks = false;
      }
      if (this.filePath !== null || this.fileBlobUrl !== null || this.fileText !== null) {
        this.clearFileView();
      }
      this.note = n;
      this.notePath = path;
      this.draft = n.raw;
      this.dirty = false;
      this.conflict = false;
      this.saveError = null;
      this.activeHeadingId = '';
      try {
        this.flushDraft(); // a debounced draft of this note must be on disk first
        const saved = safeJsonParseObject<{ content?: unknown; hash?: unknown }>(lsGet(this.draftKey(id, path)), {});
        if (saved && typeof saved.content === 'string' && saved.content !== n.raw) {
          this.draft = saved.content;
          this.dirty = true;
          this.conflict = saved.hash !== n.meta.hash;
        }
      } catch { /* invalid recovery entry does not prevent reading */ }
      this.centerMode = 'note';
      if (opts.reveal !== false) this.openIntentSeq += 1;
      if (opts.edit !== undefined) this.setView(opts.edit);
      if (this.dirty) this.setView(true);
      void this.reloadBacklinks();
      return true;
    } catch (e) {
      if (current()) this.noteOpenError = { path, message: msg(e), opts };
      return false;
    }
  }

  private draftKey(id: number, path: string): string {
    return `otto_vault_draft:${id}:${path}`;
  }

  /** Capture by reference while typing. Flush on pause, save, switch or pagehide. */
  private persistDraft(debounce = false): void {
    if (!this.current || !this.notePath) return;
    // An agent's staged, UNCONFIRMED text is never a recovery draft: after a
    // reload it came back as the user's own dirty edit and autosaved on the
    // next keystroke (S18-22). The staging requires a clean buffer, so there
    // is no user draft to lose here.
    if (this.holdAutosave) return;
    const key = this.draftKey(this.current.id, this.notePath);
    if (this.draftPending && this.draftPending.key !== key) this.flushDraft();
    this.draftPending = { key, content: this.draft, hash: this.note?.meta.hash, dirty: this.dirty };
    if (this.draftTimer) clearTimeout(this.draftTimer);
    this.draftTimer = null;
    if (debounce) this.draftTimer = setTimeout(() => this.flushDraft(), 400);
    else this.flushDraft();
  }

  private flushDraft(): void {
    if (this.draftTimer) clearTimeout(this.draftTimer);
    this.draftTimer = null;
    const p = this.draftPending;
    this.draftPending = null;
    if (!p) return;
    try {
      lsSet(p.key, p.dirty ? JSON.stringify({content: p.content, hash: p.hash}) : 'null');
    } catch { /* storage quota must never interrupt editing or the save timer */ }
  }

  // -- tabs (persisted view) -----------------------------------------------------

  /** Activate an existing tab for `t`, replace the active tab, or push a new
   *  one. `newTab` forces a fresh tab (⌘/middle-click). */
  private claimTab(t: VaultTab, newTab = false): void {
    const existing = this.tabs.findIndex((x) => x.kind === t.kind && x.path === t.path);
    if (existing >= 0) { this.activeTab = existing; return; }
    const tabs = [...this.tabs];
    this.activeTab = newTab || this.activeTab < 0 ? tabs.length : this.activeTab;
    tabs[this.activeTab] = t;
    this.tabs = tabs;
  }

  async activateTab(i: number): Promise<void> {
    const t = this.tabs[i];
    if (!t) return;
    if (t.kind === 'file') return this.openFile(t.path);
    if (!(await this.openNoteInPlace(t.path))) return;
    this.activeTab = this.tabs.indexOf(t);
    this.persistView();
  }

  // Read the replacement before removing the current tab. A failed read,
  // cancelled save or newer navigation leaves the editor and tab strip together.
  private async keepTabs(tabs: VaultTab[], active: number): Promise<void> {
    if (!tabs.length) return this.closeAllTabs();
    const previous = this.tabs, target = tabs[active];
    if (target && target !== previous[this.activeTab]) {
      await this.activateTab(previous.indexOf(target));
      if (this.tabs !== previous || this.tabs[this.activeTab] !== target) return;
    }
    if (previous.some(t => t.path === this.openingPath && !tabs.includes(t))) ++this.noteLoadSeq;
    this.tabs = tabs; this.activeTab = active;
    this.persistView();
  }

  async closeTab(i: number): Promise<void> {
    if (!this.tabs[i]) return;
    const tabs = this.tabs.filter((_, x) => x !== i);
    const active = i === this.activeTab ? Math.min(i, tabs.length - 1) : tabs.indexOf(this.tabs[this.activeTab]);
    await this.keepTabs(tabs, active);
  }
  async closeOtherTabs(i: number): Promise<void> {
    if (!this.tabs[i]) return;
    const next = closeOtherVaultTabs(this.tabs, i);
    await this.keepTabs(next.tabs, next.activeTab);
  }
  async closeTabsToRight(i: number): Promise<void> {
    const next = closeRightVaultTabs(this.tabs, i, this.activeTab);
    if (next.tabs.length !== this.tabs.length) await this.keepTabs(next.tabs, next.activeTab);
  }
  async closeAllTabs(): Promise<void> {
    if (this.tabs.length === 0 || !(await this.canLeaveNote())) return;
    this.tabs = []; this.activeTab = -1; ++this.noteLoadSeq;
    this.noteOpenError = null; this.note = null; this.notePath = null; this.clearFileView();
    if (this.centerMode === 'note' || this.centerMode === 'file') this.centerMode = 'empty';
    this.persistView();
  }

  private viewKey(): string {
    return `${TABS_KEY}:${this.current?.id ?? 0}`;
  }

  /** Persist tabs + active tab + center mode — the "come back to my page"
   *  contract, including across full app restarts. */
  persistView(): void {
    if (!this.current) return;
    lsSet(
      this.viewKey(),
      JSON.stringify({ tabs: this.tabs, active: this.activeTab, mode: this.centerMode, graphLocal: this.graphLocal, historyPath: this.historyPath, historySince: this.historySince }),
    );
  }

  private async restoreView(): Promise<void> {
    if (!this.current) return;
    const saved = safeJsonParseObject<{ tabs?: unknown; active?: unknown; mode?: unknown; graphLocal?: unknown; historyPath?: unknown; historySince?: unknown }>(lsGet(this.viewKey()), {});
    const tabs = (Array.isArray(saved.tabs) ? saved.tabs : []).filter((t): t is VaultTab =>
      !!t && typeof t === 'object' && ((t as VaultTab).kind === 'note' || (t as VaultTab).kind === 'file') && typeof (t as VaultTab).path === 'string');
    this.tabs = tabs;
    const active = typeof saved.active === 'number' ? saved.active : tabs.length - 1;
    this.activeTab = Math.min(Math.max(active, -1), tabs.length - 1);
    this.graphLocal = saved.graphLocal === true;
    this.historyPath = typeof saved.historyPath === 'string' ? saved.historyPath : '';
    this.historySince = typeof saved.historySince === 'string' ? saved.historySince : '';
    if (saved.mode === 'graph') { if (this.graphLocal && this.activeTab >= 0) await this.activateTab(this.activeTab); this.centerMode = 'graph'; }
    else if (saved.mode === 'trash' || saved.mode === 'history') this.centerMode = saved.mode;
    else if (saved.mode === 'docs-agents') this.centerMode = 'docs-agents';
    else if (this.activeTab >= 0) await this.activateTab(this.activeTab);
  }

  // -- non-markdown file viewer ---------------------------------------------------

  async openFile(path: string, opts: { newTab?: boolean } = {}): Promise<void> {
    if (!this.current) return;
    const seq = ++this.noteLoadSeq;
    this.openingPath = path;
    if (!(await this.canLeaveNote()) || seq !== this.noteLoadSeq) return;
    this.noteOpenError = null;
    this.claimTab({ kind: 'file', path }, opts.newTab);
    this.openIntentSeq += 1;
    const loading = this.loadFile(path);
    this.persistView();
    await loading;
  }

  private clearFileView(): void {
    if (this.fileBlobUrl) URL.revokeObjectURL(this.fileBlobUrl);
    dropFileUpdate(this);
    this.filePath = null; this.fileText = null; this.fileBlobUrl = null;
    this.fileSize = 0; this.fileError = ''; this.fileLoading = false; this.fileEtag = this.fileSeen = null;
  }

  private async loadFile(path: string): Promise<void> {
    if (!this.current) return;
    const vaultId = this.current.id, seq = ++this.fileLoadSeq;
    const current = () => this.fileLoadSeq === seq && this.current?.id === vaultId && this.filePath === path;
    this.clearFileView();
    this.filePath = path; this.fileLoading = true; this.centerMode = 'file';
    try { await this.readFile(path, vaultId, current); }
    catch (e) { if (current()) this.fileError = msg(e); }
    finally { if (current()) this.fileLoading = false; }
  }

  /** Read the open file; what is shown is replaced once it is whole (a framed one: `fileUpdate`). */
  private async readFile(path: string, vaultId: number, current: () => boolean): Promise<void> {
    const seen = this.status?.generation ?? null;
    const read = await readVaultFile(assetPath(this.wsId, vaultId, path), path, this.fileUpdate?.etag ?? this.fileEtag, current);
    if (read) this.fileSeen = seen;
    if (read && read !== 'same') takeFileRead(this, path, read);
  }
  showFileUpdate(): void { if (this.fileUpdate) showFileRead(this, this.fileUpdate); }

  /** The index moved (any file) since the open file was read: read it again behind what is shown; a failed read keeps it and is tried again. */
  async refreshOpenFile(): Promise<void> {
    const path = this.filePath, vaultId = this.current?.id, now = this.status?.generation;
    if (!path || vaultId == null || this.centerMode !== 'file' || this.fileLoading || !now || now === this.fileSeen) return;
    const seq = ++this.fileLoadSeq;
    await this.readFile(path, vaultId, () => this.fileLoadSeq === seq && this.current?.id === vaultId && this.filePath === path)
      .catch((e) => { if (e instanceof ApiError && e.status === 404) this.fileSeen = now; }); // deleted: ask again after the next change
  }

  async reloadBacklinks(): Promise<void> {
    if (!this.current || !this.notePath) return;
    // Late replies must not show note A's backlinks under note B (or vault B).
    const id = this.current.id, path = this.notePath, wsId = this.wsId;
    const generation = ++this.backlinksGeneration;
    const current = () => this.current?.id === id && this.notePath === path && this.wsId === wsId && generation === this.backlinksGeneration;
    this.loadingMoreBacklinks = false;
    this.backlinksLoading = true;
    this.backlinksError = '';
    try {
      const page = toBacklinkPage(await vaultBacklinks(wsId, id, path), 0);
      if (current()) [this.backlinks, this.backlinksTotal] = [page.backlinks, page.total];
    } catch (e) {
      if (current()) this.backlinksError = msg(e);
    } finally {
      if (current()) this.backlinksLoading = false;
    }
  }

  /** The panel's "Show more": the next page after the rows already shown. */
  async loadMoreBacklinks(): Promise<boolean> {
    if (!this.current || !this.notePath || this.loadingMoreBacklinks) return false;
    const id = this.current.id, path = this.notePath, generation = this.backlinksGeneration;
    const current = () => this.current?.id === id && this.notePath === path && generation === this.backlinksGeneration;
    this.loadingMoreBacklinks = true;
    try {
      const page = toBacklinkPage(await vaultBacklinks(this.wsId, id, path, this.backlinks.length), this.backlinks.length);
      if (!current()) return false;
      this.backlinks = appendBacklinks(this.backlinks, page.backlinks);
      this.backlinksTotal = page.total;
      return true;
    } catch (e) {
      if (current()) toasts.error('Couldn’t load more backlinks', loadErrorText(e));
      return false;
    } finally {
      if (current()) this.loadingMoreBacklinks = false;
    }
  }

  setViewMode(mode: VaultNoteViewMode): void {
    this.viewMode = mode;
    if (mode === 'edit' || mode === 'split') this.lastEditMode = mode;
    this.editing = mode !== 'read';
    if (this.current) lsSet(`${VIEW_MODE_KEY}:${this.current.id}`, mode);
  }

  setView(edit: boolean): void {
    this.setViewMode(edit ? (this.viewMode === 'read' ? this.lastEditMode : this.viewMode) : 'read');
  }

  /** An agent's proposed text is staged in the editor awaiting the user's
   *  confirm (lib/uiCommands/vault.ts): no autosave until they decide. */
  holdAutosave = $state(false);

  onDraftChange(content: string): void {
    this.draft = content;
    this.dirty = content !== (this.note?.raw ?? '');
    this.saveError = null;
    this.persistDraft(true);
    if (this.saveTimer) clearTimeout(this.saveTimer);
    if (this.dirty && !this.conflict && !this.holdAutosave) {
      this.saveTimer = setTimeout(() => void this.saveNow(), 800);
    }
  }

  async saveNow(overwrite = false): Promise<boolean> {
    if (this.holdAutosave) return false;
    if (this.savePromise) {
      if (!(await this.savePromise)) return false;
      return this.dirty ? this.saveNow(overwrite) : true;
    }
    if (!this.dirty && !overwrite) return true;
    if (!this.current || !this.notePath || !this.note || (this.conflict && !overwrite)) return false;
    if (this.saveTimer) clearTimeout(this.saveTimer);
    const id = this.current.id, path = this.notePath, wsId = this.wsId;
    const before = this.note;
    this.saving = true;
    this.saveError = null;
    this.savePromise = (async () => {
      try {
        // Drain changes typed during a slow save as well as the initial draft.
        do {
          const savedDraft = this.draft;
          const meta = await writeVaultNote(wsId, id, {
            path, content: savedDraft,
            if_hash: overwrite ? undefined : this.note!.meta.hash,
            // A conflict overwrite is a deliberate act: its own revision.
            autosave: !overwrite,
          });
          overwrite = false;
          if (this.current?.id !== id || this.notePath !== path) return false;
          this.note = { ...this.note!, raw: savedDraft, meta };
          this.dirty = this.draft !== savedDraft;
          this.conflict = false;
          this.saveError = null;
          this.persistDraft();
        } while (this.dirty);
        this.busyRetries = 0;
        this.saveEpoch += 1;
        this.lastSavedAt = Date.now();
        // No backlinks reload: saving X cannot change X's INCOMING links.
        return true;
      } catch (e) {
        const kind = vaultConflictKind(e);
        if (kind === 'disk') this.conflict = true;
        else if (kind === 'busy') this.retryBusySave(id, path);
        else {
          const errText = msg(e);
          this.saveError = errText;
          toasts.error('Couldn’t save the note', errText);
        }
        return false;
      } finally {
        this.saving = false;
      }
    })();
    const success = await this.savePromise;
    this.savePromise = null;
    if (success) {
      const after = this.note;
      // The PUT returned the meta; only a changed link set needs the note
      // re-read (its resolved `outgoing` list).
      if (!before || !after || linkSignature(before.raw) !== linkSignature(after.raw)) void this.refreshOpenNote();
      void this.refreshStatus({
        titleChanged: before?.meta.title !== after?.meta.title,
        tagsChanged: (before?.meta.tags ?? []).join('\n') !== (after?.meta.tags ?? []).join('\n'),
      });
    }
    return success;
  }

  /** Transient "vault busy" 409: keep the draft (already persisted locally)
   *  and retry with backoff instead of raising the conflict banner. */
  private retryBusySave(id: number, path: string): void {
    const delay = Math.min(10_000, 500 * 2 ** this.busyRetries);
    this.busyRetries += 1;
    if (this.busyRetries === 1) {
      toasts.warn('Vault is busy indexing', 'Your edits are kept — saving will retry automatically.');
    }
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      if (this.current?.id === id && this.notePath === path && this.dirty) void this.saveNow();
    }, delay);
  }

  /** Conflict banner: discard local edits and reload the disk version. The
   *  one irreversible choice (the draft is not in revision history), so it is
   *  never a single click. */
  async conflictReload(): Promise<void> {
    if (!this.notePath || !this.current) return;
    const path = this.notePath, id = this.current.id, wsId = this.wsId;
    const draft = this.draft, note = this.note, epoch = this.saveEpoch;
    const unchanged = () => this.wsId === wsId && this.current?.id === id && this.notePath === path
      && this.note === note && this.draft === draft && !this.saving && this.saveEpoch === epoch;
    if (this.dirty && !(await confirmer.ask(
      `Discard your unsaved edits to "${path}" and load the version on disk? This can’t be undone.`,
      { title: 'Discard your edits?', confirmLabel: 'Discard my edits', danger: true },
    ))) return;
    if (!unchanged()) return;
    try {
      const disk = await vaultNote(wsId, id, path);
      if (!unchanged()) return;
      const key = this.draftKey(id, path);
      if (this.draftPending?.key === key) this.draftPending = null;
      lsSet(key, 'null');
      this.note = disk;
      this.draft = disk.raw;
      this.dirty = false;
      this.conflict = false;
      this.saveError = null;
      void this.reloadBacklinks();
    } catch (e) {
      if (unchanged()) toasts.error('Couldn’t load the version on disk', msg(e));
    }
  }

  /** Conflict banner: force-write the local draft over the disk version. */
  async conflictOverwrite(): Promise<void> {
    this.conflict = false;
    this.dirty = true;
    await this.saveNow(true);
  }


  /** Fire-and-forget callers rely on us to report creation failures. */
  async createNote(path: string, content: string): Promise<boolean> {
    if (!this.current) return false;
    const current = this.selectionOwner();
    try {
      await writeVaultNote(this.wsId, this.current.id, { path, content, if_hash: '' });
    } catch (e) {
      toasts.error(
        `Create ${path}`,
        e instanceof ApiError && e.status === 409 ? 'A note already exists at that path.' : msg(e),
      );
      return false;
    }
    if (!current()) return true;
    await this.refreshTree();
    if (current()) await this.open(path, { edit: true });
    return true;
  }

  async createFolder(path: string): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner();
    await createVaultFolder(this.wsId, this.current.id, path);
    if (current()) await this.refreshTree();
  }

  async rename(from: string, to: string): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner();
    if (!(await this.canLeaveNote()) || !current()) return;
    try {
      const r = await renameVaultPath(this.wsId, this.current.id, from, to);
      toasts.success(r.links_updated === 1 ? '1 link updated' : `${r.links_updated} links updated`);
      const failed = r.links_failed ?? [];
      if (failed.length) {
        const shown = failed.slice(0, 3).join(', ') + (failed.length > 3 ? ` +${failed.length - 3} more` : '');
        toasts.warn(`Moved, but links in ${failed.length === 1 ? '1 note' : `${failed.length} notes`} weren’t updated`, shown);
      }
      if (!current()) return;
      const old = r.from ?? from;
      this.invalidateReads((p) => p === old || p.startsWith(`${old}/`));
      const mapped = remapVaultRename(old, r.to ?? to, this);
      this.tabs = mapped.tabs; this.backStack = mapped.backStack;
      this.forwardStack = mapped.forwardStack; this.recentPaths = mapped.recentPaths;
      lsSet(`${RECENTS_KEY}:${this.current.id}`, JSON.stringify(this.recentPaths));
      this.persistView();
      if (mapped.nextNote && this.note) {
        // The move is already durable, even if the follow-up GET fails.
        this.notePath = mapped.nextNote;
        this.note = { ...this.note, meta: { ...this.note.meta, path: mapped.nextNote } };
        if (this.dirty) this.persistDraft();
        if (this.centerMode === 'note') await this.open(mapped.nextNote, { fromHistory: true });
      }
      if (mapped.nextFile) { if (this.centerMode === 'file') await this.loadFile(mapped.nextFile); else this.filePath = mapped.nextFile; }
      await this.refreshTree();
    } catch (e) { toasts.error('Couldn’t rename it', msg(e)); }
  }

  private invalidateReads(removed: (p: string) => boolean): void {
    if (removed(this.openingPath)) ++this.noteLoadSeq;
    if (this.noteOpenError && removed(this.noteOpenError.path)) this.noteOpenError = null;
  }

  private async dropRemovedPaths(removed: (p: string) => boolean): Promise<void> {
    const current = this.selectionOwner();
    this.invalidateReads(removed);
    const active = this.tabs[this.activeTab];
    this.tabs = this.tabs.filter((t) => !removed(t.path));
    this.recentPaths = this.recentPaths.filter((p) => !removed(p));
    if (this.current) lsSet(`${RECENTS_KEY}:${this.current.id}`, JSON.stringify(this.recentPaths));
    if (this.notePath && removed(this.notePath)) {
      this.note = null; this.notePath = null; this.draft = ''; this.dirty = false; this.conflict = false; this.saveError = null;
    }
    if (this.filePath && removed(this.filePath)) this.clearFileView();
    if (active && removed(active.path)) {
      this.activeTab = -1; this.centerMode = 'empty';
      if (this.tabs.length) await this.activateTab(0);
      if (!current()) return;
    } else this.activeTab = active ? this.tabs.findIndex((t) => t.path === active.path) : -1;
    this.backStack = pruneNavStack(this.backStack, removed, this.notePath);
    this.forwardStack = pruneNavStack(this.forwardStack, removed, this.notePath);
    this.persistView(); await this.refreshTree(); void this.refreshStatus();
  }

  async trash(path: string): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner();
    if (!(await this.canLeaveNote()) || !current()) return;
    try {
      await deleteVaultNote(this.wsId, this.current.id, path);
      if (!current()) return;
      toasts.push('success', 'Moved to trash', path, 6000, { action: { label: 'Show trash', run: () => this.openTrash() } });
      await this.dropRemovedPaths((p) => p === path || p.startsWith(`${path}/`));
    } catch (e) { toasts.error('Couldn’t move it to trash', msg(e)); }
  }

  async trashMany(paths: string[]): Promise<{ moved: string[]; failed: { path: string; reason: string }[] }> {
    const empty = { moved: [] as string[], failed: [] as { path: string; reason: string }[] };
    if (!this.current || paths.length === 0) return empty;
    const current = this.selectionOwner();
    if (!(await this.canLeaveNote()) || !current()) return empty;
    const wsId = this.wsId, vaultId = this.current.id;
    const movedList: string[] = []; const failed: { path: string; reason: string }[] = []; const removedSet = new Set<string>();
    for (const p of paths) {
      if (!current()) return { moved: movedList, failed };
      try { await deleteVaultNote(wsId, vaultId, p); removedSet.add(p); movedList.push(p); }
      catch (e) { failed.push({ path: p, reason: msg(e) }); }
    }
    if (!current()) return { moved: movedList, failed };
    if (movedList.length > 0) {
      await this.dropRemovedPaths((p) => [...removedSet].some((r) => p === r || p.startsWith(`${r}/`)));
      toasts.push('success', movedList.length === 1 ? 'Moved 1 item to trash' : `Moved ${movedList.length} items to trash`, failed.length ? `${failed.length} couldn’t be moved` : undefined, 6000, { action: { label: 'Show trash', run: () => this.openTrash() } });
    } else if (failed.length) {
      toasts.error('Couldn’t move items to trash', failed.slice(0, 3).map((f) => f.path).join(', '));
    }
    return { moved: movedList, failed };
  }
  searchInFolder(dir: string): void {
    this.leftMode = 'search';
    const tok = quoteSearchPathToken(dir);
    this.searchQuery = tok ? `${tok} ` : '';
    this.listRevealSeq += 1;
    this.searchFocusSeq += 1;
    if (tok) void this.runSearch();
  }

  async openHistory(path = '', since = ''): Promise<void> {
    if (!(await this.canLeaveNote())) return;
    this.historyPath = path; this.historySince = since; this.centerMode = 'history'; this.openIntentSeq += 1; this.persistView();
  }
  async openTrash(): Promise<void> {
    if (!(await this.canLeaveNote())) return;
    this.centerMode = 'trash'; this.openIntentSeq += 1; this.persistView();
  }
  openDocsAgents(dir = ''): void {
    this.docsAgentsDir = dir; this.centerMode = 'docs-agents'; this.openIntentSeq += 1; this.persistView();
  }

  reviewFixBundle(dir: string): void {
    this.docsAgentsPrefill = buildReviewFixBundlePrefill(dir);
    this.openDocsAgents(dir);
  }

  sendDirToAgent(dir: string, instruction: string): void {
    this.docsAgentsPrefill = buildDirAgentPrefill(dir, instruction);
    this.openDocsAgents(dir);
  }

  sendGroupToAgent(paths: string[], instruction: string | null, agent?: { provider: string; model?: string }): void {
    this.docsAgentsPrefill = buildGroupAgentPrefill(paths, instruction, agent);
    this.openDocsAgents();
  }

  reviewFixNote(path: string): void {
    this.pendingRefine = { path, prompt: buildReviewFixNotePrompt() };
    void this.open(path);
  }

  // -- search / tags / switcher ---------------------------------------------------------

  private setSearchResults(query: string, hits: VaultSearchHit[]): void {
    this.searchedQuery = query;
    this.searchHasMore = hits.length > SEARCH_PAGE_SIZE;
    this.searchHits = this.searchHasMore ? hits.slice(0, SEARCH_PAGE_SIZE) : hits;
  }

  async runSearch(externalSignal?: AbortSignal): Promise<void> {
    if (!this.current) return;
    this.searchAbort?.abort();
    const ac = typeof AbortController !== 'undefined' ? new AbortController() : null;
    this.searchAbort = ac;
    const aborted = () => Boolean(ac?.signal.aborted || externalSignal?.aborted);
    const q = this.searchQuery.trim();
    if (!q) {
      this.searchSeq++; this.searching = false; this.searchError = null; this.setSearchResults('', []);
      return;
    }
    const id = this.current.id, seq = ++this.searchSeq;
    const current = () => !aborted() && this.current?.id === id && this.searchSeq === seq;
    this.searching = true;
    this.searchError = null;
    try {
      // Search has no total. Only an extra row proves that the page was truncated.
      const hits = await vaultSearch(this.wsId, id, { query: q, limit: SEARCH_PAGE_SIZE + 1 });
      if (current()) this.setSearchResults(q, hits);
    } catch (e) {
      if (current()) { this.searchError = msg(e); this.setSearchResults('', []); }
    } finally {
      if (this.current?.id === id && this.searchSeq === seq) this.searching = false;
    }
  }

  searchTag(tag: string): void {
    this.leftMode = 'search';
    this.searchQuery = `tag:${tag}`;
    this.listRevealSeq += 1;
    this.searchFocusSeq += 1;
    void this.runSearch();
  }

  async loadTags(): Promise<void> {
    if (!this.current) return;
    const id = this.current.id, workspace = this.wsId, generation = this.lookupGeneration, sequence = ++this.tagsSequence;
    const current = () => this.current?.id === id && this.wsId === workspace && this.lookupGeneration === generation && this.tagsSequence === sequence;
    this.tagsLoading = true; this.tagsError = '';
    try { const next = await vaultTags(workspace, id); if (current()) this.tags = next; }
    catch (e) { if (current()) this.tagsError = msg(e); }
    finally { if (current()) this.tagsLoading = false; }
  }

  async switcherQuery(q: string, signal?: AbortSignal): Promise<VaultSwitchHit[]> {
    if (!this.current || signal?.aborted) return [];
    const hits = await vaultSwitcher(this.wsId, this.current.id, q);
    return signal?.aborted ? [] : hits;
  }

  // -- OKF ---------------------------------------------------------------------------

  async validateOkf(): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner(); this.okfBusy = true;
    try { const report = await okfValidate(this.wsId, this.current.id); if (current()) this.okfReport = report; }
    catch (e) { if (current()) toasts.error('Couldn’t validate OKF', msg(e)); }
    finally { if (current()) this.okfBusy = false; }
  }

  async generateIndexes(): Promise<void> {
    if (!this.current) return;
    const current = this.selectionOwner(); this.okfBusy = true;
    try {
      const r = await okfIndexes(this.wsId, this.current.id);
      toasts.success(`${r.written} index.md files written`);
      if (!current()) return;
      await this.refreshTree();
      if (current()) await this.validateOkf();
    } catch (e) { if (current()) toasts.error('Couldn’t generate OKF indexes', msg(e)); }
    finally { if (current()) this.okfBusy = false; }
  }
}

function msg(e: unknown): string { return loadErrorText(e); }
export const vault = new VaultStore();
