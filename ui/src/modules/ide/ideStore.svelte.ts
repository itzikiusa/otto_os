// Reactive Svelte 5 store for the Otto Full IDE module.
// Re-exports all canonical IDE types so components import everything from `./ideStore.svelte`.

export * from './store/ideTypes';

import { api, ApiError } from '../../lib/api/client';
import { pathToFileUri } from '../../lib/fileUri';
import { resolveTargetPath, targetPayload, targetQuery } from './ideTargetRequest';
import { idePreferences } from '../../lib/idePreferences.svelte';
import { ideWorkspacePort } from '../../lib/ideWorkspacePort.svelte';
import { appLive } from '../../lib/live';
import { type Poller } from '../../lib/poll';
import { lsGet, lsSet } from '../../lib/storage';
import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
import { toastError } from '../../lib/toastError';
import {
  attachProjectFolder, canonicalizeLocalProjectPath, canonicalRootKey, createTemplatedFile, detachProjectFolder,
  detectBuildToolFromState, formatRelativeToRoots, loadActiveProjectIdLocal, loadNamedProjectsLocal,
  confirmDiscardOnSwitch, mutatePathBreakpoints, normalizeRootPath, performCloseAllTabs, pushNavigationHistory,
  restoreWorkspaceTabsOrInitial, revealPathInTree, saveActiveProjectIdLocal, saveBuildToolPrefsLocal, saveLastIdeRoot, loadLastSshTarget, shouldSkipLocalTargetSwitch,
} from './shell/ideProjectHelpers';
import { queueFormat, saveEditorFile } from './editor/ideSavePrep';
import { applyFallbackPrefixSuffix, computeFallbackSelection } from './store/ideSelection';
import {
  IdeBufferPerfController, loadWorkspaceOpenTabs, nextTabAccessStamp,
  performAgentEdit, performCloseTab, performOpenFile, saveWorkspaceOpenTabs, type IdeOpenFileOpts,
} from './store/ideBufferPerf';
import {
  computeIdeProjectRoots, sortedProjectFolders, fetchIdeWorkspaceTree, loadIdeWorkspaceTree, persistIdeTreeExpansion, relistIdeTreeDir, toggledExpansion, withoutAutoExpandingNewRoots, IdeCollabState, IdeDebugState, IdeTargetEnvState,
  normalizePathDiagnostics, onIdeTargetReset, performCloseTabBatch, performCloseTabsToRight, resetTargetLifecycleState, syncAdditionalRootsFromEnvState,
  type IdeDebugLaunchMemo, type IdeRunLaunchMemo, type IncomingIdeDiagnostic,
} from './store/ideStateSlices.svelte';
import { cycleTabPath, reorderTabs, type IdeEditorPane } from './store/ideTabOrder';
import { ideFindInPath } from './search/ideFindInPathState.svelte';
import { setParkedRunReopener } from './store/ideParkedRuns';
import { restartRun as restartRunFlow, showIdeRun, stopIdeRun } from './store/ideRunStop';
import { debugEnvLoaded, lspRequested, loadCollabMod, loadDebugEnvMod, loadLspMod, loadProjMod, loadRepoActionsMod } from './store/ideLazyModules';
import type { RepoTestExecutionMode } from './store/ideRepoTestAndBuildTags';
import type * as DebugEnvMod from './store/ideDebugAndEnvController';
import { prepareLaunch } from './store/ideLaunchGuard';
import { IdeDebugHub } from './store/ideDebugHub';
import type {
  IdeBottomTab, IdeBreakpoint, IdeCodeAction, IdeCollabRole, IdeCollabRoom, IdeDebugSessionSnapshot,
  IdeDiagnostic, IdeEditorHandle, IdeEditorSelectionRange, IdeEnvVar, IdeFileReadResp, IdeFsEntry, IdeGutterItem,
  IdeInstalledSdk, IdeInstallJob, IdeKeymapPreset, IdeNamedProject, IdeNavLocation, IdeOpenTab,
  IdeProjectEnvironment, IdeProjectRoot, IdeQuickFix, IdeReferenceLocation, IdeRenameEdit, IdeReplaceResp,
  IdeRunConfig, IdeRunState, IdeSearchItem, IdeSearchMode, IdeShellEnvResp, IdeSymbolNode, IdeTargetSpec,
  IdeTextEdit, IdeVariable,
} from './store/ideTypes';
import { attachIdeAgentWriteProvenance, reconcileAgentWriteWithDisk, resolveConflictOriginForFile } from './store/ideAgentWriteProvenance';
import { newPickerDraft } from './shell/pickerDraft';

const DOCK_OPEN_KEY = 'otto.ide.dockOpen';
const DOCK_TAB_KEY = 'otto.ide.dockTab';

class IdeStore {
  readonly envState = new IdeTargetEnvState();
  readonly debugState = new IdeDebugState();
  readonly collabState = new IdeCollabState();

  target = $state<IdeTargetSpec>({ kind: 'local', workspace_id: null, root: '', connection_id: null, connection_name: null });
  additionalRoots = $state.raw<string[]>([]);
  namedProjects = $state<IdeNamedProject[]>(loadNamedProjectsLocal());
  activeProjectId = $state<string | null>(loadActiveProjectIdLocal());
  bulkRepoDraft = $state<ReturnType<typeof newPickerDraft> | null>(null);
  get bulkRepoPickerMode() { return this.bulkRepoDraft?.mode ?? null; }
  set bulkRepoPickerMode(mode: 'create' | 'attach' | null) {
    if (mode === this.bulkRepoPickerMode) return;
    this.bulkRepoDraft = mode
      ? newPickerDraft(mode, this.activeProjectId, this.target.root, this.target.kind === 'local', this.projectRoots)
      : null;
  }
  targetOs = $state('');
  localTreeReady?: Promise<void>;
  targetArch = $state('');
  treeRootEntries = $state.raw<IdeFsEntry[]>([]);
  childrenByDir = $state.raw<Record<string, IdeFsEntry[]>>({});
  expandedDirs = $state<Record<string, boolean>>({});
  treeLoading = $state(false);
  treeError = $state<string | null>(null);
  showHidden = $state(false);
  treeFilter = $state('');
  treeRevealRequest = $state<{ path: string; seq: number } | null>(null);

  tabs = $state<IdeOpenTab[]>([]);
  hasClosedAllTabs = $state(false);
  private _activePath = $state<string | null>(null);
  splitPath = $state<string | null>(null);
  splitDirection = $state<'right' | 'down' | null>(null);
  focusedPane = $state<IdeEditorPane>('primary');
  recentPaths = $state.raw<string[]>([]);
  navHistory = $state.raw<IdeNavLocation[]>([]);
  navIndex = $state(-1);
  cursorInfo = $state<{ line: number; col: number; cursors: number; selections: { anchor: number; head: number }[] }>({ line: 1, col: 1, cursors: 1, selections: [] });
  agentDestination = $state<{ file: string; line: number; previous: string | null; source: { line: number; col: number } } | null>(null);
  jumpRequest = $state<{ path: string; line: number; col: number; seq: number } | null>(null);

  gutterByPath = $state.raw<Record<string, IdeGutterItem[]>>({});
  symbolsByPath = $state.raw<Record<string, IdeSymbolNode[]>>({});
  symbolsLoading = $state(false);
  problems = $state.raw<IdeDiagnostic[]>([]);
  usages = $state.raw<IdeReferenceLocation[]>([]);
  usagesSymbol = $state(''); usagesSource = $state<'lsp' | 'text'>('text');
  usagesLoading = $state(false);
  renameState = $state<{ open: boolean; path: string; line: number; column: number; symbol: string; newName: string; edits: IdeRenameEdit[]; source: 'lsp' | 'text'; previewedName: string; loading: boolean; error: string | null }>({
    open: false, path: '', line: 1, column: 1, symbol: '', newName: '', edits: [], source: 'text', previewedName: '', loading: false, error: null });

  searchScopePath = $state<string | null>(null);
  searchReplaceMode = $state(false);
  searchResults = $state.raw<IdeSearchItem[]>([]);
  searchTruncated = $state(false);
  searchLoading = $state(false);
  searchError = $state<string | null>(null);
  replacePreview = $state.raw<IdeReplaceResp | null>(null);
  replaceLoading = $state(false);

  settingsOpen = $state(false);
  settingsSection = $state<string>('project.project');
  closedTabPaths = $state.raw<string[]>([]);
  toolchainsOpen = $state(false);
  environmentsOpen = $state(false);
  environmentsInitialTab = $state<'env' | 'configs'>('env');
  sshOpen = $state(false);
  shareOpen = $state(false);
  pluginsOpen = $state(false);
  searchEverywhereOpen = $state(false);
  searchInitialTab = $state<'all' | 'files' | 'symbols' | 'text' | 'actions'>('all');
  prefixSuffixOpen = $state(false);
  goToLineOpen = $state(false);
  keepTestcontainersAlive = $state(false);
  pendingTerminalCwd = $state<{ cwd: string; seq: number } | null>(null);
  bottomDockOpen = $state(lsGet(DOCK_OPEN_KEY) === '1');
  activeBottomTab = $state<IdeBottomTab>(((['debug', 'run', 'services', 'git', 'problems', 'usages', 'find', 'terminal', 'dbwatch', 'console', 'goopt'].includes(lsGet(DOCK_TAB_KEY) ?? '') ? lsGet(DOCK_TAB_KEY) : 'run') as IdeBottomTab));

  // Delegated sub-store accessors (single source of truth on `envState` / `debugState` / `collabState`)
  get toolchains() { return this.envState.toolchains; } set toolchains(v) { this.envState.toolchains = v; }
  get detectedSdks() { return this.envState.detectedSdks; } set detectedSdks(v) { this.envState.detectedSdks = v; }
  get toolchainsLoading() { return this.envState.toolchainsLoading; } set toolchainsLoading(v) { this.envState.toolchainsLoading = v; }
  get toolchainsError() { return this.envState.toolchainsError; } set toolchainsError(v) { this.envState.toolchainsError = v; }
  get installJobs() { return this.envState.installJobs; } set installJobs(v) { this.envState.installJobs = v; }
  get projectEnv() { return this.envState.projectEnv; } set projectEnv(v) { this.envState.projectEnv = v; }
  get effectiveEnv() { return this.envState.effectiveEnv; } set effectiveEnv(v) { this.envState.effectiveEnv = v; }
  get shellEnv() { return this.envState.shellEnv; } set shellEnv(v) { this.envState.shellEnv = v; }
  get shellEnvLoading() { return this.envState.shellEnvLoading; } set shellEnvLoading(v) { this.envState.shellEnvLoading = v; }
  get shellEnvAttempted() { return this.envState.shellEnvAttempted; } set shellEnvAttempted(v) { this.envState.shellEnvAttempted = v; }
  get shellEnvError() { return this.envState.shellEnvError; } set shellEnvError(v) { this.envState.shellEnvError = v; }
  get pythonVenvs() { return this.envState.pythonVenvs; } set pythonVenvs(v) { this.envState.pythonVenvs = v; } get accelerators() { return this.envState.accelerators; } set accelerators(v) { this.envState.accelerators = v; }
  get dotenvFiles() { return this.envState.dotenvFiles; } set dotenvFiles(v) { this.envState.dotenvFiles = v; }
  get runConfigs() { return this.envState.runConfigs; } set runConfigs(v) { this.envState.runConfigs = v; }
  get detectedConfigs() { return this.envState.detectedConfigs; } set detectedConfigs(v) { this.envState.detectedConfigs = v; }
  get selectedConfigId() { return this.envState.selectedConfigId; } set selectedConfigId(v) { this.envState.selectedConfigId = v; }
  get envLoading() { return this.envState.envLoading; } set envLoading(v) { this.envState.envLoading = v; }
  get envError() { return this.envState.envError; } set envError(v) { this.envState.envError = v; }
  get activeRun() { return this.envState.activeRun; } set activeRun(v) { this.envState.activeRun = v; }
  get runsHistory() { return this.envState.runsHistory; } set runsHistory(v) { this.envState.runsHistory = v; }
  get buildToolOpen() { return this.envState.buildToolOpen; } set buildToolOpen(v) { this.envState.buildToolOpen = v; }
  get detectedBuildToolOverride() { return this.envState.detectedBuildToolOverride; } set detectedBuildToolOverride(v) { this.envState.detectedBuildToolOverride = v; }
  get activeMavenProfiles() { return this.envState.activeMavenProfiles; } set activeMavenProfiles(v) { this.envState.activeMavenProfiles = v; }
  get activeSpringProfiles() { return this.envState.activeSpringProfiles; } set activeSpringProfiles(v) { this.envState.activeSpringProfiles = v; }
  get buildSkipTests() { return this.envState.buildSkipTests; } set buildSkipTests(v) { this.envState.buildSkipTests = v; }
  get buildOffline() { return this.envState.buildOffline; } set buildOffline(v) { this.envState.buildOffline = v; }

  get breakpointsByPath() { return this.debugState.breakpointsByPath; } set breakpointsByPath(v) { this.debugState.breakpointsByPath = v; }
  get breakpointsMuted() { return this.debugState.breakpointsMuted; } set breakpointsMuted(v) { this.debugState.breakpointsMuted = v; }
  get breakOnExceptions() { return this.debugState.breakOnExceptions; } set breakOnExceptions(v) { this.debugState.breakOnExceptions = v; }
  get activeDebug() { return this.debugState.activeDebug; } set activeDebug(v) { this.debugState.activeDebug = v; }
  /** Every debug session of this window, in start order; `activeDebug` is the selected one. */
  get debugSessions() { return this.debugState.sessions; }
  /** Several debug sessions: the switcher's rows, select / stop / restart / close one (also for the Services list). */
  readonly debugHub = new IdeDebugHub(this);
  get expandedVariables() { return this.debugState.expandedVariables; } set expandedVariables(v) { this.debugState.expandedVariables = v; }
  get watches() { return this.debugState.watches; } set watches(v) { this.debugState.watches = v; }
  get replEntries() { return this.debugState.replEntries; } set replEntries(v) { this.debugState.replEntries = v; }
  get debugLoading() { return this.debugState.debugLoading; } set debugLoading(v) { this.debugState.debugLoading = v; }
  get debugStreamActive() { return this.debugState.debugStreamActive; } set debugStreamActive(v) { this.debugState.debugStreamActive = v; }
  get lastDebugLaunch() { return this.debugState.lastDebugLaunch; } set lastDebugLaunch(v) { this.debugState.lastDebugLaunch = v; }
  get canRestartDebug() { return this.debugState.canRestart; }
  get allBreakpoints() { return this.debugState.allBreakpoints; } get breakpoints() { return this.debugState.allBreakpoints; }
  get effectiveBreakpoints() { return this.debugState.effectiveBreakpoints; }

  get collabRoom() { return this.collabState.collabRoom; } set collabRoom(v) { this.collabState.collabRoom = v; }
  get collabRooms() { return this.collabState.collabRooms; } set collabRooms(v) { this.collabState.collabRooms = v; }
  get collabInviteToken() { return this.collabState.collabInviteToken; } set collabInviteToken(v) { this.collabState.collabInviteToken = v; }
  get collabShareHash() { return this.collabState.collabShareHash; } set collabShareHash(v) { this.collabState.collabShareHash = v; }
  get collabIsGuest() { return this.collabState.collabIsGuest; } set collabIsGuest(v) { this.collabState.collabIsGuest = v; }
  get collabPeerId() { return this.collabState.collabPeerId; } set collabPeerId(v) { this.collabState.collabPeerId = v; }
  get collabPeerSecret() { return this.collabState.collabPeerSecret; } set collabPeerSecret(v) { this.collabState.collabPeerSecret = v; }
  get collabGuestToken() { return this.collabState.collabGuestToken; } set collabGuestToken(v) { this.collabState.collabGuestToken = v; }
  get peerCursors() { return this.collabState.peerCursors; } set peerCursors(v) { this.collabState.peerCursors = v; }
  get followingPeerId() { return this.collabState.followingPeerId; } set followingPeerId(v) { this.collabState.followingPeerId = v; }
  get sharedBuffers() { return this.collabState.sharedBuffers; } set sharedBuffers(v) { this.collabState.sharedBuffers = v; }
  get collabLoading() { return this.collabState.collabLoading; } set collabLoading(v) { this.collabState.collabLoading = v; }
  get collabError() { return this.collabState.collabError; } set collabError(v) { this.collabState.collabError = v; }
  get plugins() { return this.collabState.plugins; } set plugins(v) { this.collabState.plugins = v; }
  get pluginCatalog() { return this.collabState.pluginCatalog; } set pluginCatalog(v) { this.collabState.pluginCatalog = v; }
  get pluginsLoading() { return this.collabState.pluginsLoading; } set pluginsLoading(v) { this.collabState.pluginsLoading = v; }
  get pluginsError() { return this.collabState.pluginsError; } set pluginsError(v) { this.collabState.pluginsError = v; }
  get canEditCollab() { return this.collabState.canEditCollab; }

  get keymapPreset(): IdeKeymapPreset { return idePreferences.current.keymapPreset; }
  set keymapPreset(v: IdeKeymapPreset) { idePreferences.update({ keymapPreset: v === 'standard' || v === 'vim' ? v : 'jetbrains' }); }
  get formatOnSave(): boolean { return idePreferences.current.formatOnSave; }
  set formatOnSave(v: boolean) { idePreferences.update({ formatOnSave: Boolean(v) }); }

  readonly hasTarget = $derived(Boolean(this.target.root));
  readonly buildToolKind = $derived(detectBuildToolFromState(this.detectedBuildToolOverride, this.treeRootEntries, {}, this.tabs, this.runConfigs));
  readonly activeProject = $derived<IdeNamedProject | null>(
    this.activeProjectId ? (this.namedProjects.find((p) => p.id === this.activeProjectId) ?? null) : null,
  );
  readonly projectRoots = $derived.by((): IdeProjectRoot[] => computeIdeProjectRoots(this.target.root, this.additionalRoots));
  readonly projectFolders = $derived(sortedProjectFolders(this.projectRoots));
  readonly activeTab = $derived(this.tabs.find((t) => t.path === this._activePath) ?? null);
  readonly splitTab = $derived(this.splitPath ? (this.tabs.find((t) => t.path === this.splitPath) ?? null) : null);
  readonly focusedPath = $derived(this.focusedPane === 'split' && this.splitPath ? this.splitPath : this._activePath);
  readonly focusedTab = $derived(this.focusedPane === 'split' && this.splitTab ? this.splitTab : this.activeTab);
  readonly activeSymbols = $derived(this._activePath ? (this.symbolsByPath[this._activePath] ?? []) : []);
  readonly canNavigateBack = $derived(this.navIndex > 0);
  readonly canNavigateForward = $derived(this.navIndex >= 0 && this.navIndex < this.navHistory.length - 1);

  private bufPerf = new IdeBufferPerfController();
  private editorHandles: { primary: IdeEditorHandle | null; split: IdeEditorHandle | null } = { primary: null, split: null };
  private jumpSeq = 0;
  private revealSeq = 0;
  private termSeq = 0;
  private isNavigatingHistory = false;
  private runPoller: Poller | null = null; private runSseCtl: AbortController | null = null;
  private jobsPoller: Poller | null = null;
  private collabSseCtl: AbortController | null = null;
  private cursorSendTimer: ReturnType<typeof setTimeout> | null = null;

  constructor() {
    onIdeTargetReset(() => { void lspRequested()?.then((m) => m.cancelLspAndSearch()); });
    onIdeTargetReset(() => this.debugHub.dropAll());
    attachIdeAgentWriteProvenance(appLive, () => ({
      target: this.target, sessions: ws.sessions, resolvePath: (p) => this.resolvePath(p),
      readDiskFile: async (p) => this.target.root ? api.bg.get<IdeFileReadResp>(`/ide/fs/file?${this.targetQuery({ path: p })}`).catch(() => null) : null,
    }));
    setParkedRunReopener((t) => {
      void (t.project_id && this.namedProjects.some((p) => p.id === t.project_id) ? this.activateProject(t.project_id) : t.kind === 'ssh' && t.connection_id ? this.setSshTarget(t.connection_id, t.root, t.connection_name ?? null) : this.setLocalTarget(t.root, t.workspace_id ?? null));
    });
    if (typeof window !== 'undefined') window.addEventListener('otto:ide-storage-cleared', () => { this.namedProjects = []; this.activeProjectId = null; this.closedTabPaths = []; this.recentPaths = []; this.tabs = []; this.hasClosedAllTabs = false; this.clearTarget(); });
  }

  private lspTabsMod: typeof import('../../lib/components/cm-ide-lsp') | null = null;
  private syncOpenTabsToLsp(): void { this.lspTabsMod?.setIdeOpenTabPaths(this.target.root, this.tabs.map((t) => t.path)); }
  private preloadEditorChunksForFile(filePath: string): void {
    if (typeof window === 'undefined' || !filePath) return;
    void Promise.all([import('../../lib/components/cm-langs'), import('../../lib/components/langForPath')]).then(([l, k]) => l.loadCmLang(k.langKeyFor(filePath))).catch(() => {});
    void import('../../lib/components/cm-editor-ondemand').then((m) => m.preloadIdeLspChunks()).catch(() => {});
    if (!this.lspTabsMod) void import('../../lib/components/cm-ide-lsp').then((m) => { this.lspTabsMod = m; this.syncOpenTabsToLsp(); }).catch(() => {});
  }

  syncWorkspacePort(): void {
    this.syncOpenTabsToLsp();
    ideWorkspacePort.publish({
      root: this.target.kind === 'local' && this.target.root ? this.target.root : null,
      additionalRoots: this.target.kind === 'local' ? this.additionalRoots : [],
      activePath: this._activePath,
      tabs: this.tabs.map((t) => ({ path: t.path, dirty: this.bufPerf.isTabDirty(t) })),
    });
  }

  get activePath(): string | null { return this._activePath; }
  set activePath(next: string | null) {
    if (this._activePath === next) return;
    const prev = this._activePath;
    this.bufPerf.flushAll(this);
    this._activePath = next;
    this.agentDestination = null;
    if (next) {
      const focused = this.tabs.find((t) => t.path === next);
      if (focused) focused.lastAccessedAt = nextTabAccessStamp();
    }
    if (prev && prev !== next && idePreferences.current.autoSave) {
      void this.bufPerf.flushDirtyAutoSave(this, prev);
    }
    this.bufPerf.cancelHiddenLoads(this);
    if (next && !this.collabIsGuest) {
      const tab = this.tabs.find((t) => t.path === next); // a restored tab not read yet is read now:
      if (tab?.deferred) void this.openFile(next, { background: true }); else if (tab && !tab.loading && !tab.error) {
        if (tab.pendingCursor) { const pc = tab.pendingCursor; tab.pendingCursor = null; this.jumpTo(next, pc.line, pc.col); }
        if (this.gutterByPath[next] === undefined) void this.loadGutter(next, this.getBuffer(next), true);
        if (this.symbolsByPath[next] === undefined) void this.loadSymbols(next, this.getBuffer(next), true);
      }
    }
    saveWorkspaceOpenTabs(this); this.syncWorkspacePort();
  }

  get targetPayload(): IdeTargetSpec {
    return targetPayload(this.target, this.additionalRoots, this.projectRoots);
  }
  targetQuery(extra: Record<string, string | boolean | null | undefined> = {}): string {
    return targetQuery(this.target, extra);
  }
  resolvePath(p: string): string {
    if (!p) return this.target.root;
    if (/^(?:jdt|jar):/i.test(p)) return p;
    const resolved = resolveTargetPath(this.target.root, p);
    return this.target.kind === 'local' ? canonicalizeLocalProjectPath(resolved, this.projectRoots) : resolved;
  }
  relativePath(p: string): string { return formatRelativeToRoots(p, this.target.root, this.projectRoots); }

  attachDefaultWorkspace(): void {
    if (this.target.root || this.collabIsGuest) return;
    void loadProjMod().then((m) => m.syncNamedProjectsFromBackend(this));
    const ssh = loadLastSshTarget(); if (ssh) { void this.setSshTarget(ssh.connection_id, ssh.root, ssh.connection_name); return; }
    const savedProj = this.activeProjectId ? this.namedProjects.find((p) => p.id === this.activeProjectId) : undefined;
    if (savedProj) { void this.activateProject(savedProj.id); return; }
    if (!ws.current && !ws.listSettled) return;
    const cur = ws.current ?? ws.workspaces.find((w) => w.id !== SCRATCH_WORKSPACE_ID && w.root_path) ?? ws.workspaces[0];
    void (cur?.root_path ? this.setLocalTarget(cur.root_path, cur.id) : import('./shell/ideScratches.svelte').then((m) => m.openScratches())); // else the default project
  }

  // Zero-wait cold open: launches saved active tab, language/IDE chunks, fast env load, and shallow tree in parallel.
  async setLocalTarget(root: string, workspaceId: string | null = null, opts: { additionalRoots?: string[]; projectId?: string | null; skipAutoOpen?: boolean; discardConfirmed?: boolean } = {}): Promise<boolean> {
    // Named projects normalize /private/{var,tmp} before the workspace list
    // arrives. Restore the spelling used by the existing tab and draft keys.
    let clean = normalizeRootPath(root);
    if (opts.projectId && !opts.skipAutoOpen && /^\/(var|tmp)\//.test(clean) && !loadWorkspaceOpenTabs(clean)) {
      const original = '/private' + clean;
      if (loadWorkspaceOpenTabs(original)) clean = original;
    }
    if (!clean) return false;
    if (shouldSkipLocalTargetSwitch(this, clean, opts)) return true;
    if (!opts.discardConfirmed && !(await this.confirmDiscardUnsaved())) return false;
    const matchedProj = opts.projectId !== undefined ? opts.projectId : (this.namedProjects.find((p) => canonicalRootKey(p.primary_root) === canonicalRootKey(clean))?.id ?? null); // `/var` ≡ `/private/var` (I3-21)
    this.activeProjectId = matchedProj; saveLastIdeRoot(clean); saveActiveProjectIdLocal(matchedProj, this.namedProjects, clean);
    this.resetTargetState({ kind: 'local', workspace_id: workspaceId, root: clean, connection_id: null, connection_name: null }, opts.additionalRoots);
    if (opts.skipAutoOpen) this.hasClosedAllTabs = true;
    void this.loadEnvironments({ mode: 'fast' });
    const treePromise = fetchIdeWorkspaceTree(this, undefined, () => void loadProjMod().then((m) => m.probeWorkspaceBuildTool(this)), { deferTabRestore: true });
    this.localTreeReady = treePromise;
    const hasUrlOverride = typeof window !== 'undefined' && /[?&](file|collab)=/.test(window.location.hash);
    const savedTabs = !opts.skipAutoOpen && !this.collabIsGuest && !hasUrlOverride ? loadWorkspaceOpenTabs(clean) : null;
    if (savedTabs && savedTabs.paths.length > 0) {
      const activeSaved = savedTabs.activePath && savedTabs.paths.includes(savedTabs.activePath) ? savedTabs.activePath : savedTabs.paths[0];
      this.preloadEditorChunksForFile(activeSaved);
      void restoreWorkspaceTabsOrInitial(this, { saved: savedTabs, waitForTree: treePromise });
    } else if (typeof window !== 'undefined') {
      void import('../../lib/components/cm-editor-ondemand').then((m) => m.preloadIdeLspChunks()).catch(() => {});
    }
    await treePromise;
    if (opts.skipAutoOpen) this.hasClosedAllTabs = false;
    else if (!savedTabs && this.target.kind === 'local' && this.target.root === clean) void restoreWorkspaceTabsOrInitial(this); // not if switched meanwhile
    return true;
  }

  async setSshTarget(connectionId: string, root: string, connectionName: string | null = null): Promise<boolean> {
    const clean = normalizeRootPath(root) || '~';
    if (this.target.kind === 'ssh' && this.target.connection_id === connectionId && normalizeRootPath(this.target.root) === clean) {
      if (connectionName !== null && this.target.connection_name !== connectionName) this.target = { ...this.target, connection_name: connectionName };
      void this.loadEnvironments({ mode: 'fast' }); await this.loadTree();
      return true;
    }
    if (!(await this.confirmDiscardUnsaved())) return false;
    (await loadProjMod()).leaveProjectForSsh(this, { connection_id: connectionId, root: clean, connection_name: connectionName });
    this.resetTargetState({ kind: 'ssh', workspace_id: null, root: clean, connection_id: connectionId, connection_name: connectionName });
    void this.loadEnvironments({ mode: 'fast' }); await this.loadTree();
    return true;
  }

  clearTarget(): void { this.resetTargetState({ kind: 'local', workspace_id: null, root: '', connection_id: null, connection_name: null }); }
  confirmDiscardUnsaved(): Promise<boolean> { return confirmDiscardOnSwitch(this, this.bufPerf, () => this.flushAutoSave(), (p) => this.saveFile(p)); }
  private resetTargetState(next: IdeTargetSpec, overrideAdditionalRoots?: string[]): void { this.disposeStreams(); resetTargetLifecycleState(this, next, () => { this._activePath = null; this.agentDestination = null; }, overrideAdditionalRoots); }
  private persistBuildToolPrefs(): void { saveBuildToolPrefsLocal(this.target.root, { open: this.buildToolOpen, mavenProfiles: this.activeMavenProfiles, springProfiles: this.activeSpringProfiles, skipTests: this.buildSkipTests, offline: this.buildOffline }); }
  toggleBuildTool(open?: boolean): void { this.buildToolOpen = open ?? !this.buildToolOpen; this.persistBuildToolPrefs(); }
  toggleMavenProfile(id: string): void { this.activeMavenProfiles = this.activeMavenProfiles.includes(id) ? this.activeMavenProfiles.filter((x) => x !== id) : [...this.activeMavenProfiles, id]; this.persistBuildToolPrefs(); }
  toggleSpringProfile(id: string): void { this.activeSpringProfiles = this.activeSpringProfiles.includes(id) ? this.activeSpringProfiles.filter((x) => x !== id) : [...this.activeSpringProfiles, id]; this.persistBuildToolPrefs(); }
  setBuildSkipTests(v: boolean): void { this.buildSkipTests = v; this.persistBuildToolPrefs(); }
  setBuildOffline(v: boolean): void { this.buildOffline = v; this.persistBuildToolPrefs(); }

  syncAdditionalRootsFromEnv(envRoots: string[]): void {
    syncAdditionalRootsFromEnvState(this, envRoots, () => void loadProjMod().then((m) => m.syncCurrentProjectFolders(this)));
  }

  get bottomTab(): IdeBottomTab { return this.activeBottomTab; }
  set bottomTab(tab: IdeBottomTab) { this.openBottomTab(tab); }
  get workspaceRoot(): string { return this.target.root; }
  refreshTree(dirPath?: string): Promise<void> { return this.loadTree(dirPath); }
  openSettings(section?: string): void { if (section) this.settingsSection = section; this.settingsOpen = true; }
  setKeymapPreset(preset: IdeKeymapPreset): void { idePreferences.update({ keymapPreset: preset }); }
  setFormatOnSave(next: boolean): void { idePreferences.update({ formatOnSave: Boolean(next) }); }
  openEnvironmentsModal(tab: 'env' | 'configs' = 'env'): void { this.environmentsInitialTab = tab; this.environmentsOpen = true; }
  openSearchEverywhere(tab: 'all' | 'files' | 'symbols' | 'text' | 'actions' = 'all', opts: { scopePath?: string | null; replace?: boolean } = {}): void {
    if (tab === 'text') { ideFindInPath.seedFromSelection(this.getSelectionRange()?.text); if (opts.scopePath) ideFindInPath.applyScopeOverride(opts.scopePath); }
    if (opts.scopePath !== undefined) this.searchScopePath = opts.scopePath;
    this.searchReplaceMode = opts.replace ?? false; this.searchInitialTab = tab; this.searchEverywhereOpen = true;
  }
  openFindInPath(opts: { scopePath?: string | null; replace?: boolean } = {}): void {
    this.openSearchEverywhere('text', { scopePath: opts.scopePath ?? null, replace: opts.replace ?? false });
  }
  openTerminalAt(cwd: string): void { this.termSeq += 1; this.pendingTerminalCwd = { cwd: cwd || this.target.root, seq: this.termSeq }; this.openBottomTab('terminal'); }
  openBottomTab(tab: IdeBottomTab): void {
    this.activeBottomTab = tab; this.bottomDockOpen = true; lsSet(DOCK_OPEN_KEY, '1'); lsSet(DOCK_TAB_KEY, tab);
    if ((tab === 'run' || tab === 'debug' || tab === 'services') && this.target.root && !this.envState.envFullLoaded && !this.envLoading) {
      void this.loadEnvironments();
    }
  }
  toggleBottomDock(open?: boolean): void { this.bottomDockOpen = open ?? !this.bottomDockOpen; lsSet(DOCK_OPEN_KEY, this.bottomDockOpen ? '1' : '0'); }
  registerEditorHandle(slot: 'primary' | 'split', handle: IdeEditorHandle | null): void { this.editorHandles[slot] = handle; }
  clearProblems(): void { this.problems = []; }
  clearRepl(): void { this.replEntries = []; }
  flushHistorySnapshot(path?: string): void { this.bufPerf.flushHistorySnapshot(this, path); }
  flushAutoSave(path?: string): Promise<void> { return this.bufPerf.flushDirtyAutoSave(this, path); }
  clearLiveBuffer(path: string): void { this.bufPerf.liveBuffers.delete(this.resolvePath(path)); }
  loadTree(dirPath?: string): Promise<void> { return loadIdeWorkspaceTree(this, dirPath, () => void loadProjMod().then((m) => m.probeWorkspaceBuildTool(this))); }
  relistDir(dirPath: string): Promise<void> { return relistIdeTreeDir(this, dirPath); }
  async toggleDir(dirPath: string): Promise<void> {
    const clean = normalizeRootPath(dirPath); const next = !this.expandedDirs[clean];
    this.expandedDirs = toggledExpansion(this.expandedDirs, clean, next); persistIdeTreeExpansion(this);
    if (next) await this.loadTree(clean); // every expand rereads the disk (no fs watcher); the cached listing shows meanwhile
  }
  collapseAllDirs(): void {
    this.expandedDirs = Object.fromEntries(this.projectRoots.map((r) => [normalizeRootPath(r.path), false]));
    persistIdeTreeExpansion(this);
  }
  async addProjectFolder(folderPath: string): Promise<boolean> {
    const ok = await attachProjectFolder(withoutAutoExpandingNewRoots(this), folderPath);
    if (ok) { persistIdeTreeExpansion(this); this.syncWorkspacePort(); void loadProjMod().then((m) => m.syncCurrentProjectFolders(this)); }
    return ok;
  }
  async attachProjectFolders(paths: string[], opts?: { quiet?: boolean }): Promise<number | null> {
    const count = await (await loadProjMod()).attachProjectFoldersBatch(withoutAutoExpandingNewRoots(this), paths, opts);
    if (count !== null && count > 0) { persistIdeTreeExpansion(this); this.syncWorkspacePort(); }
    return count;
  }
  async removeProjectFolder(folderPath: string): Promise<boolean> {
    const ok = await detachProjectFolder(this, folderPath);
    if (ok) { this.syncWorkspacePort(); void loadProjMod().then((m) => m.syncCurrentProjectFolders(this)); }
    return ok;
  }
  activateProject(projectId: string): Promise<void> { return loadProjMod().then((m) => m.activateNamedProject(this, projectId)); }
  saveNamedProject(spec: { id?: string; name: string; primary_root: string; folders: string[]; pinned?: boolean }): Promise<IdeNamedProject | null> { return loadProjMod().then((m) => m.upsertNamedProject(this, spec)); }
  deleteNamedProject(projectId: string): Promise<void> { return loadProjMod().then((m) => m.removeNamedProject(this, projectId)); }
  createFileWithTemplate(fullPath: string): Promise<boolean> { return createTemplatedFile(this, fullPath, (op, p) => this.mutateFs(op, p)); }
  revealInProjectTree(rawPath?: string): Promise<void> {
    const target = rawPath ?? this._activePath;
    if (!target) return Promise.resolve();
    this.revealSeq += 1; return revealPathInTree(this, target, this.revealSeq).then(() => persistIdeTreeExpansion(this));
  }

  async mutateFs(op: 'mkdir' | 'create_file' | 'rename' | 'delete' | 'duplicate', path: string, destPath?: string, expectedSha?: string): Promise<boolean> {
    const ok = await (await loadProjMod()).performMutateFs(
      this, (p) => this.bufPerf.flush(this, p), (ps, cp) => this.evictClosedMetadata(ps, cp),
      (p) => { this._activePath = p; }, op, path, destPath, expectedSha,
    );
    if (ok) {
      if (op === 'rename' && destPath) { const o = this.resolvePath(path), n = this.resolvePath(destPath); void import('./editor/ideEditingInsightsState.svelte').then((m) => m.ideEditingInsights.rebindSelectionsOnRename(o, n)).catch(() => {}); }
      this.syncWorkspacePort();
    }
    return ok;
  }

  /** Allow or keep read-only editing for a symlink whose destination escapes the project root (OT-16.17). */
  async resolveSymlinkDisclosure(path: string, action: 'allow_edit' | 'keep_read_only'): Promise<void> {
    const tab = this.tabs.find((t) => t.path === this.resolvePath(path)), disc = tab?.symlinkDisclosure;
    if (!tab || !disc) return;
    const bridge = await import('./store/ideBufferInsightsBridge');
    if (this.tabs.includes(tab) && tab.symlinkDisclosure === disc) bridge.applySymlinkDisclosureChoice(this.target.root, tab, action);
  }
  private evictClosedMetadata(paths: string[], clearProblems = true): void {
    if (paths.length === 0) return;
    this.bufPerf.evictPaths(this, paths, clearProblems);
    if (!this.collabRoom) {
      const set = new Set(paths);
      this.sharedBuffers = Object.fromEntries(Object.entries(this.sharedBuffers).filter(([k]) => !set.has(k)));
    }
  }
  async openFile(rawPath: string, opts: IdeOpenFileOpts = {}): Promise<void> {
    if (!opts.defer && !opts.background) {
      this.preloadEditorChunksForFile(this.resolvePath(rawPath));
    }
    await performOpenFile(this, this.bufPerf, this.isNavigatingHistory, rawPath, opts);
    saveWorkspaceOpenTabs(this);
    this.syncWorkspacePort();
  }
  /** Open a historical source revision in a read-only virtual tab (OT-17.02). */
  async openReadOnlyRevision(opts: { filePath: string; revision: string; content: string; line?: number; language?: string }): Promise<IdeOpenTab> {
    const { openReadOnlyRevisionTab } = await import('./debug/ideSourceRevisionView');
    const tab = openReadOnlyRevisionTab(this, { ...opts, lastAccessedAt: nextTabAccessStamp() });
    this.syncWorkspacePort();
    return tab;
  }
  pushNavLocation(path: string, line: number, col = 1): void {
    const res = pushNavigationHistory(this.navHistory, this.navIndex, { path, line, col });
    this.navHistory = res.history; this.navIndex = res.index;
  }
  async navigateToHistoryIndex(idx: number): Promise<void> {
    if (idx < 0 || idx >= this.navHistory.length) return;
    const loc = this.navHistory[(this.navIndex = idx)];
    if (!loc) return;
    this.isNavigatingHistory = true;
    try { await this.openFile(loc.path, { line: loc.line, col: loc.col }); } finally { this.isNavigatingHistory = false; }
  }
  navigateBack(): Promise<void> { return this.canNavigateBack ? this.navigateToHistoryIndex(this.navIndex - 1) : Promise.resolve(); }
  navigateForward(): Promise<void> { return this.canNavigateForward ? this.navigateToHistoryIndex(this.navIndex + 1) : Promise.resolve(); }
  pinTab(path: string): void { const tab = this.tabs.find((t) => t.path === path); if (tab) { tab.preview = false; tab.pinned = true; saveWorkspaceOpenTabs(this); } }
  togglePinTab(path: string): void { const tab = this.tabs.find((t) => t.path === path); if (tab) { tab.preview = false; tab.pinned = !tab.pinned; saveWorkspaceOpenTabs(this); } }
  openInSplit(path: string, dir: 'right' | 'down' = 'right'): void {
    this.bufPerf.flushAll(this); const tab = this.tabs.find((t) => t.path === path);
    if (tab) tab.lastAccessedAt = nextTabAccessStamp();
    if (!this._activePath || !this.tabs.some((t) => t.path === this._activePath)) { this._activePath = path; this.focusedPane = 'primary'; saveWorkspaceOpenTabs(this); return; }
    this.splitPath = path; this.splitDirection = dir; this.focusedPane = 'split'; saveWorkspaceOpenTabs(this); if (tab?.deferred && !this.collabIsGuest) void this.openFile(path, { background: true }); else if (tab?.pendingCursor) { const pc = tab.pendingCursor; tab.pendingCursor = null; this.jumpTo(path, pc.line, pc.col); }
  }
  closeSplit(): void { this.bufPerf.flushAll(this); this.splitPath = null; this.splitDirection = null; this.focusedPane = 'primary'; saveWorkspaceOpenTabs(this); this.bufPerf.cancelHiddenLoads(this); }
  setFocusedPane(pane: IdeEditorPane): void { this.focusedPane = pane === 'split' && this.splitPath ? 'split' : 'primary'; }
  toggleFocusedPane(): void { if (!this.splitPath) return; this.focusedPane = this.focusedPane === 'split' ? 'primary' : 'split'; this.editorHandles[this.focusedPane]?.focus(); }
  cycleTab(delta: 1 | -1): void { const next = cycleTabPath(this.tabs, this._activePath, delta); if (next) this.activePath = next; }
  reorderTab(fromPath: string, toPath: string): void { const next = reorderTabs(this.tabs, fromPath, toPath); if (next.some((t, i) => t !== this.tabs[i])) { this.tabs = next; saveWorkspaceOpenTabs(this); this.syncWorkspacePort(); } }
  jumpTo(path: string, line: number, col = 1): void { this.jumpSeq += 1; this.jumpRequest = { path, line, col, seq: this.jumpSeq }; }
  consumeJumpRequest(seq: number): void { if (this.jumpRequest && this.jumpRequest.seq === seq) this.jumpRequest = null; }
  async closeTab(path: string): Promise<void> {
    const target = this.target;
    if (!(await performCloseTab(this, this.bufPerf, path)) || target !== this.target) return;
    if (!this.tabs.some((t) => t.path === path)) { this.forgetClosedTabs([path]); saveWorkspaceOpenTabs(this); }
    this.syncWorkspacePort();
  }
  async reopenClosedTab(): Promise<void> {
    const next = this.closedTabPaths[0];
    if (!next) return;
    this.closedTabPaths = this.closedTabPaths.slice(1);
    await this.openFile(next, { preview: false });
  }
  private forgetClosedTabs(paths: string[]): void {
    const pathSet = new Set(paths);
    if (this.jumpRequest && pathSet.has(this.jumpRequest.path)) this.jumpRequest = null;
    this.closedTabPaths = [...paths, ...this.closedTabPaths.filter((p) => !pathSet.has(p))].slice(0, 20);
    this.evictClosedMetadata(paths);
    if (this.lspTabsMod) for (const p of paths) this.lspTabsMod.notifyIdeTabClosed(this.target.root, p);
    for (const p of paths) if (p.endsWith('.ipynb')) void api.post('/ide/notebooks/shutdown', { target: this.target, notebook_path: p }).catch(() => {});
  }
  closeOtherTabs(keepPath: string): void { performCloseTabBatch(this, this.bufPerf, (closing) => this.forgetClosedTabs(closing), keepPath); }
  closeTabsToRight(anchorPath: string): void { performCloseTabsToRight(this, this.bufPerf, (closing) => this.forgetClosedTabs(closing), anchorPath); }
  closeUnmodifiedTabs(): void { performCloseTabBatch(this, this.bufPerf, (closing) => this.forgetClosedTabs(closing)); }
  async closeAllTabs(opts?: { force?: boolean }): Promise<void> {
    await performCloseAllTabs(this, this.bufPerf, (paths) => this.forgetClosedTabs(paths), (p) => this.saveFile(p), opts);
    saveWorkspaceOpenTabs(this); this.syncWorkspacePort();
  }

  getBuffer(path?: string): string {
    const targetPath = path ? this.resolvePath(path) : this._activePath;
    return targetPath ? this.bufPerf.getBuffer(this, targetPath) : '';
  }

  updateBuffer(path: string, content: string): void {
    const fullPath = this.resolvePath(path);
    if (!this.bufPerf.recordEdit(this, fullPath, content)) return;
    this.syncWorkspacePort();
    if (this.collabRoom && this.canEditCollab) {
      this.bufPerf.scheduleCollabEdit(fullPath, () => void this.sendCollabEdit(fullPath, this.getBuffer(fullPath), false));
    }
  }

  updateCursor(path: string, info: { line: number; col: number; cursors: number; selections: { anchor: number; head: number }[] }): void {
    this.cursorInfo = info;
    const tab = this.tabs.find((t) => t.path === this.resolvePath(path));
    if (tab) { tab.cursor = { line: Math.max(1, Math.trunc(info.line || 1)), col: Math.max(1, Math.trunc(info.col || 1)) }; if (tab.pendingCursor && (info.line > 1 || info.col > 1)) tab.pendingCursor = null; }
    if (this.collabRoom && this.collabPeerId && this.collabPeerSecret) {
      if (this.cursorSendTimer) clearTimeout(this.cursorSendTimer);
      this.cursorSendTimer = setTimeout(() => void this.sendCursorUpdate(path, info.selections, info.line), 90);
    }
  }
  describeConflictOrigin(path: string, diskSha256?: string | null) { return resolveConflictOriginForFile({ target: this.target, path: this.resolvePath(path), revisionSha256: diskSha256, sessions: ws.sessions }); }
  reconcileDiskWriteProvenance(path: string, diskContent: string, diskSha256: string, baseContent: string): void { reconcileAgentWriteWithDisk({ target: this.target, path: this.resolvePath(path), diskContent, diskSha256, baseContent, sessions: ws.sessions }); }
  async saveFile(path?: string, forceOverwrite = false, opts: { silent?: boolean } = {}): Promise<boolean> { return saveEditorFile(this, this.bufPerf, path, forceOverwrite, opts); }

  async saveAll(): Promise<boolean> {
    this.bufPerf.flushAll(this);
    const dirty = this.tabs.filter((t) => this.bufPerf.isTabDirty(t) && !t.readOnly);
    let saved = true;
    for (const tab of dirty) if (!this.tabs.includes(tab) || !await this.saveFile(tab.path)) saved = false;
    return saved && !this.tabs.some(t => !t.readOnly && this.bufPerf.isTabDirty(t));
  }

  getSelectionRange(): IdeEditorSelectionRange | null {
    const handle = this.focusedPane === 'split' && this.splitPath ? this.editorHandles.split : this.editorHandles.primary;
    if (handle?.getSelectionRange) return handle.getSelectionRange();
    const tab = this.focusedTab;
    return tab ? computeFallbackSelection(this.getBuffer(tab.path), this.cursorInfo) : null;
  }

  editorHandleForPath(resolvedPath: string): IdeEditorHandle | null {
    if (this._activePath === resolvedPath) return this.editorHandles.primary;
    if (this.splitPath === resolvedPath) return this.editorHandles.split;
    return null;
  }
  replaceBufferContent(path: string, nextContent: string, range?: { from: number; to: number }): boolean {
    return Boolean(this.editorHandleForPath(this.resolvePath(path))?.applyAgentEdit?.(nextContent, range));
  }

  async applyAgentEdit(path: string, nextContent: string, range?: { from: number; to: number }): Promise<boolean> {
    const ok = await performAgentEdit(this, this.bufPerf, (resolved) => this.editorHandleForPath(resolved), path, nextContent, range);
    if (ok) this.syncWorkspacePort();
    return ok;
  }

  applyPrefixSuffix(prefix: string, suffix: string): void {
    if ((!prefix && !suffix) || !this.canEditCollab) return;
    const handle = this.editorHandles[this.focusedPane];
    if (handle) { handle.applyPrefixSuffix(prefix, suffix); return; }
    const tab = this.focusedTab;
    if (!tab || tab.readOnly) return;
    this.updateBuffer(tab.path, applyFallbackPrefixSuffix(this.getBuffer(tab.path), this.cursorInfo, prefix, suffix));
    this.bufPerf.flush(this, tab.path);
  }

  splitSelectionToLines(): void { this.editorHandles[this.focusedPane]?.splitSelectionToLines(); }
  loadGutter(path: string, content?: string, immediate = false): Promise<void> { return this.bufPerf.scheduleGutter(this, path, content, immediate); }
  loadSymbols(path: string, content?: string, immediate = false): Promise<void> { return this.bufPerf.scheduleSymbols(this, path, content, immediate); }
  setDiagnostics(path: string, items: readonly IncomingIdeDiagnostic[], source?: string): void {
    this.problems = [...this.problems.filter((d) => d.path !== path || (source === 'eslint') !== (d.source === 'eslint')), ...normalizePathDiagnostics(path, items)];
  }

  findReferences(path: string, line: number, column: number, symbol?: string, textOnly = false): Promise<void> { return loadLspMod().then((m) => m.runFindReferences(this, path, line, column, symbol, this.bufPerf, textOnly)); }
  async openRenameModal(path: string, line: number, column: number, symbol = '', initialNewName?: string): Promise<void> {
    const startName = initialNewName ?? symbol;
    this.renameState = { open: true, path, line, column, symbol, newName: startName, edits: [], source: 'text', previewedName: '', loading: Boolean(startName), error: null };
    if (startName) await this.previewRename(startName);
  }
  lspRenameEdits(path: string, line: number, column: number, name: string): Promise<IdeTextEdit[] | null> { return this.editorHandleForPath(path)?.lspRenameEdits?.(line, column, name) ?? Promise.resolve(null); }
  previewRename(newName?: string): Promise<void> { return loadLspMod().then((m) => m.runPreviewRename(this, newName, this.bufPerf)); }
  applyRename(): Promise<boolean> { return loadLspMod().then((m) => m.runApplyRename(this, this.bufPerf)); }
  formatActiveFile(path?: string): Promise<void> { return queueFormat(this, this.bufPerf, path); }
  organizeImportsActiveFile(path?: string): Promise<void> { return queueFormat(this, this.bufPerf, path, true); }
  switchHeaderSource(path?: string): Promise<boolean> { return import('./editor/ideHeaderSwitchAction').then((m) => m.runSwitchHeaderSource(this, path)); }
  fetchCodeActions(path: string, line: number, column: number): Promise<IdeCodeAction[]> { const owner = this.target; return loadLspMod().then((m) => owner === this.target ? m.runFetchCodeActions(this, this.bufPerf, path, line, column) : []); }
  applyCodeAction(path: string, action: IdeCodeAction | IdeQuickFix): Promise<boolean> { const owner = this.target; return loadLspMod().then((m) => owner === this.target ? m.runApplyCodeAction(this, this.bufPerf, path, action) : false); }
  lspDocumentVersion(path: string): number | null { const resolved = this.resolvePath(path); return this.lspTabsMod?.pooledLspDocumentVersionFor(resolved.includes('://') ? resolved : pathToFileUri(resolved)) ?? null; }
  applyWorkspaceEdit(plan: import('../../lib/components/cm-ide-lsp-workspace-edit').ParsedLspWorkspaceEdit, title?: string): Promise<boolean> { const owner = this.target; return loadLspMod().then((m) => owner === this.target ? m.runApplyWorkspaceEdit(this, this.bufPerf, plan, title) : false); }
  applyQuickFixEdits(edits: IdeTextEdit[], title?: string): Promise<boolean> { const owner = this.target; return loadLspMod().then((m) => owner === this.target ? m.runApplyQuickFixEdits(this, this.bufPerf, edits, title) : false); }
  searchWorkspace(query: string, mode: IdeSearchMode = 'all', opts: { caseSensitive?: boolean; wholeWord?: boolean; regex?: boolean; fileGlob?: string; scopePath?: string | null; limit?: number; excludeDependencyTreesOnce?: boolean; selectedKey?: string | null; onWarmHits?: (items: IdeSearchItem[]) => void; onSearchMeta?: (meta: { activeSelectionKey: string | null; excludedCount: number }) => void } = {}): Promise<void> { const target = this.target; return loadLspMod().then((m) => target === this.target ? m.runSearchWorkspace(this, query, mode, opts) : undefined); }
  replaceInWorkspace(query: string, replacement: string, dryRun: boolean, opts: { caseSensitive?: boolean; wholeWord?: boolean; regex?: boolean; fileGlob?: string; scopePath?: string | null; paths?: string[] } = {}): Promise<IdeReplaceResp | null> { const owner = this.target; return loadLspMod().then((m) => owner === this.target ? m.runReplaceInWorkspace(this, this.bufPerf, query, replacement, dryRun, opts) : null); }
  async loadToolchains(opts: { includeCatalog?: boolean } = {}): Promise<void> { if (!this.collabIsGuest) await (await loadDebugEnvMod()).fetchToolchains(this, () => this.ensureJobsPoller(), opts); }
  private ensureJobsPoller(): void { void loadDebugEnvMod().then((m) => { this.jobsPoller = m.startJobsPoller(this, this.jobsPoller, () => void this.loadToolchains({ includeCatalog: this.toolchainsOpen })); }); }
  addLocalToolchain(ecosystem: string, sdkPath: string): Promise<IdeInstalledSdk | null> { return loadDebugEnvMod().then((m) => m.registerLocalToolchain(this, ecosystem, sdkPath)); }
  async loadShellEnv(reload = false): Promise<IdeShellEnvResp | null> { return this.collabIsGuest ? null : (await loadDebugEnvMod()).fetchShellEnv(this, reload); }
  reloadShellEnv(): Promise<IdeShellEnvResp | null> { return this.loadShellEnv(true); }
  async loadEnvironments(opts: { mode?: 'fast' | 'full' } = {}): Promise<void> { if (!this.collabIsGuest) await (await loadDebugEnvMod()).fetchEnvironments(this, opts); }
  saveEnvironment(patch: Partial<IdeProjectEnvironment> & { env_vars?: IdeEnvVar[]; confirm_prod_targets?: boolean }): Promise<boolean> { const target = this.target; return loadDebugEnvMod().then((m) => target === this.target && m.persistEnvironment(this, patch)); }
  setRepoGoBuildTags(pathOrRoot: string, tags: readonly string[] | string): Promise<boolean> { return loadRepoActionsMod().then((m) => m.performSetRepoGoBuildTags(this, pathOrRoot, tags)); }
  runRepoTests(pathOrRoot?: string | null, mode: RepoTestExecutionMode = 'run'): Promise<void> { return loadRepoActionsMod().then((m) => m.performRunRepoTests(this, pathOrRoot, mode)); }
  saveRunConfig(cfg: Partial<IdeRunConfig> & { name: string; runner: string }): Promise<IdeRunConfig | null> { const target = this.target; return loadDebugEnvMod().then((m) => target === this.target ? m.upsertRunConfig(this, cfg) : null); }
  recordRunLaunch(runId: string, memo: IdeRunLaunchMemo): void {
    this.envState.lastRunLaunch = memo;
    this.envState.runLaunchById[runId] = memo;
  }
  rerunRun(runId?: string): Promise<void> {
    const memo = (runId ? this.envState.runLaunchById[runId] : null) ?? this.envState.lastRunLaunch ?? {};
    return this.startRun(memo);
  }
  /** Run `runId`'s configuration again on the tests it failed only. */
  rerunFailedTests(runId: string): Promise<void> {
    const memo = this.envState.runLaunchById[runId] ?? this.envState.lastRunLaunch ?? {};
    return this.startRun({ ...memo, rerunFailedOf: runId });
  }
  async startRun(opts: { configId?: string; adhoc?: Partial<IdeRunConfig>; keepTestcontainers?: boolean; coverage?: boolean; skipProdConfirm?: boolean; rerunFailedOf?: string; stayOnTab?: boolean } = {}): Promise<void> {
    const target = this.target, gate = await prepareLaunch(this, opts);
    if (!gate?.current()) return;
    const { poller, sseCtl } = await gate.controller.launchIdeRun(this, { ...opts, confirmProdTargets: gate.confirmProdTargets }, this.runPoller, this.runSseCtl);
    if (this.target === target) { this.runPoller = poller; this.runSseCtl = sseCtl; }
  }
  runFromGutter(item: IdeGutterItem, mode: 'run' | 'debug' | 'run_keep_tc'): void {
    const target = this.target;
    void loadDebugEnvMod().then((m) => target === this.target && m.launchGutterAction(this, item, mode, (adhoc, keepTc) => void this.startRun({ adhoc, keepTestcontainers: keepTc }), (opts) => void this.startDebug(opts)));
  }
  installToolchain(ecosystem: string, component: 'sdk' | 'lsp' | 'dap' | 'unity_dap' | 'all', version?: string): Promise<IdeInstallJob | null> {
    return loadDebugEnvMod().then((m) => m.installToolchainJob(this, ecosystem, component, version, () => this.ensureJobsPoller()));
  }
  createPythonVenv(venvDir = '.venv', pythonVersion?: string, moduleRoot?: string): Promise<{ path: string; interpreter_path: string; version: string } | null> {
    return loadDebugEnvMod().then((m) => m.createProjectPythonVenv(this, venvDir, pythonVersion, moduleRoot));
  }
  deleteRunConfig(id: string): Promise<void> { const target = this.target; return loadDebugEnvMod().then((m) => target === this.target ? m.removeSavedRunConfig(this, id) : undefined); }
  /** Stop (SIGTERM, 30 s grace); `force` (Stop pressed again) kills now. */
  stopRun(runId?: string, force = false, restarting = false): Promise<IdeRunState | null> { return stopIdeRun(this, runId ?? this.activeRun?.id, force, () => { this.runSseCtl?.abort(); this.runSseCtl = null; this.runPoller?.stop(); this.runPoller = null; }, restarting); }
  /** Restart: a live run stops, then `start` (pressed again while it stops: kill now). */
  restartRun(runId: string, start: () => Promise<void> = () => this.rerunRun(runId)): Promise<void> {
    const target = this.target;
    return restartRunFlow(runId, (force) => this.stopRun(runId, force, true), async () => { if (this.target === target) await start(); });
  }
  /** Show a run (a Services row) in the Run panel and follow it live. */
  async showRun(runId: string): Promise<void> {
    const w = await showIdeRun(this, runId, this.runPoller, this.runSseCtl, loadDebugEnvMod);
    if (w) { this.runPoller = w.poller; this.runSseCtl = w.sseCtl; }
  }
  async stopActiveExecution(): Promise<void> {
    if (this.activeRun?.status === 'running') await this.stopRun(undefined, Boolean(this.activeRun.stopping));
    if (this.activeDebug && this.activeDebug.state !== 'terminated') await this.stopDebug();
  }
  toggleBreakpoint(rawPath: string, rawLine: number): void { const line = Math.max(1, Math.floor(rawLine)); mutatePathBreakpoints(this, rawPath, (path, list) => list.some((b) => b.line === line) ? list.filter((b) => b.line !== line) : [...list, { path, line, enabled: true }]); }
  updateBreakpoint(rawPath: string, rawLine: number, patch: Partial<IdeBreakpoint>): void { const line = Math.max(1, Math.floor(rawLine)); mutatePathBreakpoints(this, rawPath, (path, list) => list.some((b) => b.line === line) ? list.map((b) => (b.line === line ? { ...b, ...patch } : b)) : [...list, { path, line, enabled: true, ...patch }]); }
  removeBreakpoint(rawPath: string, rawLine: number): void { const line = Math.max(1, Math.floor(rawLine)); mutatePathBreakpoints(this, rawPath, (_path, list) => list.filter((b) => b.line !== line)); }
  toggleMuteBreakpoints(): void { this.breakpointsMuted = !this.breakpointsMuted; void this.syncBreakpointsToSession(); }
  async syncBreakpointsToSession(): Promise<void> { await this.debugHub.syncBreakpoints(); }
  async startDebug(opts: { configId?: string; language?: string; skipProdConfirm?: boolean; launch?: IdeDebugLaunchMemo['launch'] } = {}): Promise<void> {
    const gate = await prepareLaunch(this, opts);
    if (!gate?.current()) return;
    await gate.controller.launchDebugSession(this, { ...opts, confirmProdTargets: gate.confirmProdTargets }, (s, launched) => this.applyDebugSnapshot(s, { launched }), async () => { if (gate.current()) await this.startDebug(opts); });
  }
  /** Every snapshot of every debug session comes here (`IdeDebugHub.apply`). */
  applyDebugSnapshot(raw: IdeDebugSessionSnapshot, opts: { launched?: boolean; background?: boolean } = {}): void { this.debugHub.apply(raw, opts); }

  async debugCommand(action: 'continue' | 'pause' | 'step_over' | 'step_into' | 'step_out' | 'run_to_cursor' | 'select_frame' | 'restart' | 'stop' | 'kill' | 'skip_step', extra: { thread_id?: number; frame_id?: number; path?: string; line?: number } = {}): Promise<void> {
    const id = this.activeDebug?.id, controller = await loadDebugEnvMod();
    if (id && id === this.activeDebug?.id) await controller.sendDebugAction(this, action, extra, (s) => this.applyDebugSnapshot(s));
  }
  stepOver = () => this.debugCommand('step_over');
  stepInto = () => this.debugCommand('step_into');
  stepOut = () => this.debugCommand('step_out');
  resumeDebug = () => this.debugCommand('continue');
  pauseDebug = () => this.debugCommand('pause');
  restartDebug = async (): Promise<void> => {
    if (this.collabIsGuest) await this.debugCommand('restart');
    else if (this.activeDebug) await this.debugHub.restart(this.activeDebug.id);
    else await this.startDebug(this.debugState.lastDebugLaunch ?? {});
  };
  /** A Stop in flight on the shown session: Stop again kills the debuggee (`IdeDebugHub.stop`). */
  get debugStopping(): boolean { return !!this.activeDebug && this.debugState.stopping.includes(this.activeDebug.id); }
  stopDebug = async (): Promise<void> => { if (this.activeDebug) await this.debugHub.stop(this.activeDebug.id); };
  runToCursor = (path?: string, line?: number) => this.debugCommand('run_to_cursor', { path: path ?? this._activePath ?? undefined, line: line ?? this.cursorInfo.line });
  selectFrame = (frameId: number, threadId?: number) => this.debugCommand('select_frame', { frame_id: frameId, thread_id: threadId });
  expandVariables(variablesRef: number): Promise<IdeVariable[]> { const owner = this.activeDebug?.id; return loadLspMod().then((m) => owner === this.activeDebug?.id ? m.runExpandVariables(this, variablesRef) : []); }
  evaluateDebug(expression: string, context: 'watch' | 'repl' | 'hover' = 'repl', frameId?: number): Promise<string> { const owner = this.activeDebug?.id; return loadLspMod().then((m) => owner === this.activeDebug?.id ? m.runEvaluateDebug(this, expression, context, frameId) : ''); }
  setDebugVariable(variablesRef: number, name: string, value: string): Promise<boolean> { const owner = this.activeDebug?.id; return loadLspMod().then((m) => owner === this.activeDebug?.id ? m.runSetDebugVariable(this, variablesRef, name, value) : false); }
  addWatch(expression: string): void {
    const expr = expression.trim(); if (!expr) return;
    this.watches = [...this.watches, { id: `w-${Date.now()}-${this.watches.length}`, expression: expr, value: '…' }];
    void this.refreshWatches();
  }
  removeWatch(id: string): void { this.watches = this.watches.filter((w) => w.id !== id); }
  async refreshWatches(force = false): Promise<void> { await (await loadDebugEnvMod()).refreshWatchValues(this, force); }
  async loadCollabRooms(): Promise<void> { if (!this.collabIsGuest) try { this.collabRooms = (await api.get<{ rooms: IdeCollabRoom[] }>('/ide/collab/rooms')).rooms ?? []; } catch { /* ignore */ } }
  async startCollabRoom(defaultRole: IdeCollabRole = 'editor', title?: string): Promise<void> {
    this.bufPerf.flushAll(this); const target = this.target, controller = await loadCollabMod();
    if (target !== this.target) return;
    const stream = await controller.startCollabSession(this, defaultRole, title, this.collabSseCtl);
    if (stream && this.target === target) this.collabSseCtl = stream;
  }
  setCollabPeerRole(peerId: string, role: IdeCollabRole): Promise<boolean> { return loadLspMod().then((m) => m.runSetCollabPeerRole(this, peerId, role)); }
  async stopCollabRoom(): Promise<boolean> {
    if (!this.collabRoom) return false;
    if (!this.collabIsGuest) {
      try { await api.del(`/ide/collab/rooms/${encodeURIComponent(this.collabRoom.id)}`); }
      catch (e) { if (!(e instanceof ApiError && e.status === 404)) { toastError('Couldn’t close shared session', e); return false; } }
    }
    this.leaveCollabRoom();
    return true;
  }
  leaveCollabRoom(): void { this.bufPerf.clearAllCollabEditTimers(); this.collabSseCtl?.abort(); this.collabSseCtl = null; this.collabState.leave(); }
  onCollabJoinFailed(errorMsg: string): void { this.bufPerf.clearAllCollabEditTimers(); this.collabSseCtl?.abort(); this.collabSseCtl = null; this.collabState.joinFailed(errorMsg); }
  async joinCollabRoom(roomId: string, token: string, displayName = 'Teammate'): Promise<void> {
    this.collabSseCtl = await (await loadCollabMod()).joinCollabSession(this, roomId, token, displayName, this.collabSseCtl);
  }
  followPeer(peerId: string | null): void { void loadCollabMod().then((m) => m.followCollabPeer(this, peerId)); }
  sendCursorUpdate(path: string, selections: { anchor: number; head: number }[], activeLine: number): Promise<void> { return loadLspMod().then((m) => m.runSendCursorUpdate(this, path, selections, activeLine)); }
  sendCollabEdit(path: string, content: string, save = false): Promise<boolean> { const owner = this.collabPeerId; return loadLspMod().then((m) => owner === this.collabPeerId ? m.runSendCollabEdit(this, this.bufPerf, path, content, save) : false); }
  async loadPlugins(): Promise<void> { await (await loadCollabMod()).loadIdePlugins(this); }
  installPlugin(source: string): Promise<boolean> { return loadCollabMod().then((m) => m.installIdePlugin(this, source)); }
  togglePlugin(slug: string, enabled: boolean): Promise<boolean> { return loadLspMod().then((m) => m.runTogglePlugin(this, slug, enabled)); }
  removePlugin(slug: string): Promise<boolean> { return loadLspMod().then((m) => m.runRemovePlugin(this, slug)); }

  suspendOnPageLeave(): void {
    persistIdeTreeExpansion(this); if (idePreferences.current.autoSave) void this.flushAutoSave();
    this.bufPerf.flushAndSnapshotAll(this);
  }
  disposeStreams(): void {
    this.bufPerf.resetAll(this, { discardDirty: true }); // only after the discard prompt (or a storage wipe)
    if (this.cursorSendTimer) clearTimeout(this.cursorSendTimer);
    this.cursorSendTimer = null;
    this.runPoller?.stop(); this.runPoller = null; this.runSseCtl?.abort(); this.runSseCtl = null;
    this.jobsPoller?.stop(); this.jobsPoller = null;
    this.debugHub.dropAll(); this.collabSseCtl?.abort(); this.collabSseCtl = null;
  }
}

export const ide = new IdeStore();
