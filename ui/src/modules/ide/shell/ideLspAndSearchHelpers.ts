// Extracted LSP, Workspace Search/Replace, Debug Evaluation, and Collab/Plugin
// API delegates for `IdeStore` so `ideStore.svelte.ts` stays focused and under 800 lines.

import { api } from '../../../lib/api/client';
import { compileSafeRegExp } from '../../../lib/regexCache.ts';
import type { IdeRenameResp } from '../../../lib/api/types/ide-intelligence';
import { renameBody } from './ideRenameRequest';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { confirmer } from '../../../lib/confirm.svelte';
import { latestOnly } from '../../../lib/latest';
import { loadErrorText } from '../../../lib/loadError';
import { plural } from '../../../lib/plural';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { readProjectFile } from './ideFileActions';
import { ideHierarchy } from '../store/ideHierarchy.svelte';
import { namesOf, stillDirtyTabsIn, toastKeptTabs } from './ideWorkspaceOpGuards';
import { ideCollabNotices } from '../store/ideCollabNotices.svelte';
import { collabStatus, isNotKeepingUp, recoverRefusedEdit } from '../store/ideCollabSync';
import { type IdeBufferHost, type IdeBufferPerfController, reloadTabsFromDisk } from '../store/ideBufferPerf';
import {
  collabGuestPost,
  type IdeCollabRole,
  type IdeCollabRoom,
  type IdeDebugSessionSnapshot,
  type IdeEditorHandle,
  type IdePluginInfo,
  type IdeReferenceLocation,
  type IdeRenameEdit,
  type IdeReplaceResp,
  type IdeReplEntry,
  type IdeSearchItem,
  type IdeSearchMode,
  type IdeTextEdit,
  type IdeVariable,
} from '../store/ideTypes';

export interface IdeLspSearchHost extends IdeBufferHost {
  usages: IdeReferenceLocation[];
  usagesSymbol: string;
  usagesLoading: boolean;
  renameState: {
    open: boolean;
    path: string;
    line: number;
    column: number;
    symbol: string;
    newName: string;
    edits: IdeRenameEdit[];
    /** Where the previewed edits came from: the language server, or a text match. */
    source: 'lsp' | 'text';
    /** The name the shown preview was made for; Rename applies only that preview. */
    previewedName: string;
    loading: boolean;
    error: string | null;
  };
  searchScopePath: string | null;
  searchResults: IdeSearchItem[];
  searchTruncated: boolean;
  searchLoading: boolean;
  searchError: string | null;
  replacePreview: IdeReplaceResp | null;
  replaceLoading: boolean;
  activeDebug: IdeDebugSessionSnapshot | null;
  expandedVariables: Record<number, IdeVariable[]>;
  replEntries: IdeReplEntry[];
  collabRoom: IdeCollabRoom | null;
  collabRooms: IdeCollabRoom[];
  collabPeerId: string | null;
  collabPeerSecret: string | null;
  collabGuestToken: string | null;
  sharedBuffers: Record<string, { content: string; version: number }>;
  plugins: IdePluginInfo[];
  getBuffer(path?: string): string;
  lspRenameEdits(path: string, line: number, column: number, newName: string): Promise<IdeTextEdit[] | null>;
  editorHandleForPath(resolvedPath: string): IdeEditorHandle | null;
  usagesSource: 'lsp' | 'text';
  openBottomTab(tab: 'usages'): void;
  applyAgentEdit(path: string, nextContent: string, range?: { from: number; to: number }): Promise<boolean>;
  loadPlugins(): Promise<void>;
}

function isPathWithinScope(resolvedPath: string, resolvedScope: string): boolean {
  const normP = resolvedPath.replace(/\\/g, '/').replace(/\/+$/, '');
  const normS = resolvedScope.replace(/\\/g, '/').replace(/\/+$/, '');
  return normP === normS || normP.startsWith(`${normS}/`);
}


function bufferCouldMatchReplace(
  content: string,
  query: string,
  opts: { caseSensitive?: boolean; regex?: boolean },
): boolean {
  if (!query) return false;
  if (opts.regex) {
    const re = compileSafeRegExp(query, opts.caseSensitive ? 'm' : 'im');
    return re ? re.test(content) : true;
  }
  return opts.caseSensitive
    ? content.includes(query)
    : content.toLowerCase().includes(query.toLowerCase());
}

async function flushDirtyOpenTabsForWorkspaceOp(
  host: IdeLspSearchHost,
  bufPerf?: IdeBufferPerfController,
  persistAllDirty = false,
  shouldPersistTab?: (tabPath: string) => boolean,
): Promise<void> {
  if (!bufPerf) return;
  bufPerf.flushAll(host);
  if (!host.canEditCollab || host.collabIsGuest) return;
  if (!persistAllDirty && !readIdePreferences().autoSave) return;
  const target = host.target;
  const dirtyTabs = host.tabs.filter(
    (t) =>
      !t.readOnly
      && !t.truncated
      && bufPerf.isTabDirty(t)
      && !bufPerf.conflictedPaths.has(t.path)
      && (!shouldPersistTab || shouldPersistTab(t.path)),
  );
  for (let i = 0; i < dirtyTabs.length; i++) {
    if (host.target !== target) return;
    if (host.tabs.includes(dirtyTabs[i])) await host.saveFile(dirtyTabs[i].path, false, { silent: true });
  }
}

const findReferencesGate = latestOnly();
const previewRenameGate = latestOnly();
const previewEdits = new WeakMap<object, string>();

export async function runFindReferences(
  host: IdeLspSearchHost,
  path: string,
  line: number,
  column: number,
  symbol?: string,
  bufPerf?: IdeBufferPerfController,
  textOnly = false,
): Promise<void> {
  const ticket = findReferencesGate.begin();
  ideHierarchy.close();
  host.usagesLoading = true;
  host.openBottomTab('usages');
  try {
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, false);
    if (!ticket.current) return;
    // A live server knows which `Put` this is; the daemon's answer is a whole-word text match.
    const lspLocs = textOnly ? null : await host.editorHandleForPath(host.resolvePath(path))?.lspReferences?.(line, column).catch(() => null);
    if (!ticket.current) return;
    if (lspLocs) {
      await fillServerUsages(host, lspLocs, symbol, () => ticket.current);
      return;
    }
    const refStartMs = typeof performance !== 'undefined' ? performance.now() : 0;
    const resp = await api.post<{ symbol: string; locations: IdeReferenceLocation[] }>('/ide/lsp/references', {
      target: host.targetPayload,
      project_folders: host.targetPayload.project_folders,
      path,
      line,
      column,
      symbol,
      content: host.getBuffer(path),
    }, ticket.signal);
    if (refStartMs > 0 && typeof performance !== 'undefined') {
      const elapsed = Math.max(0, performance.now() - refStartMs);
      void import('../editor/ideEditingInsightsState.svelte').then((m) => m.ideEditingInsights.recordAnalysisSample('indexing', elapsed, path)).catch(() => {});
    }
    if (!ticket.current) return;
    host.usagesSymbol = resp.symbol || symbol || '';
    host.usages = resp.locations ?? [];
    host.usagesSource = 'text';
  } catch (e) {
    if (ticket.current) { host.usages = []; host.usagesSymbol = ''; toastError('Couldn’t find usages', e); }
  } finally {
    if (ticket.current) host.usagesLoading = false;
  }
}

/** Server locations as Usages rows, each with its line's text. */
async function fillServerUsages(host: IdeLspSearchHost, locs: ReadonlyArray<{ path: string; line: number; column: number }>, symbol: string | undefined, isCurrent: () => boolean): Promise<void> {
  const texts = new Map<string, string[]>();
  for (const p of new Set(locs.map((l) => l.path))) {
    texts.set(p, ((await readProjectFile(host, p)) ?? '').split('\n'));
    if (!isCurrent()) return;
  }
  host.usagesSymbol = symbol || '';
  host.usages = locs.map((l) => ({ ...l, preview: (texts.get(l.path)?.[l.line - 1] ?? '').trim() }));
  host.usagesSource = 'lsp';
}

/** A server code lens's references or implementations, listed in the Usages dock. */
export async function runShowLocations(host: IdeLspSearchHost, locs: ReadonlyArray<{ path: string; line: number; column: number }>, symbol?: string): Promise<void> {
  const ticket = findReferencesGate.begin();
  ideHierarchy.close();
  host.usagesLoading = true;
  host.openBottomTab('usages');
  try {
    await fillServerUsages(host, locs, symbol, () => ticket.current);
  } finally {
    if (ticket.current) host.usagesLoading = false;
  }
}

export async function runPreviewRename(
  host: IdeLspSearchHost,
  newName?: string,
  bufPerf?: IdeBufferPerfController,
): Promise<void> {
  const { renameState } = host;
  const next = (newName ?? renameState.newName).trim();
  renameState.newName = next;
  if (!next) {
    previewRenameGate.cancel();
    renameState.loading = false;
    return;
  }
  const ticket = previewRenameGate.begin();
  const current = () => ticket.current && host.renameState === renameState && renameState.open;
  renameState.loading = true;
  renameState.error = null;
  try {
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, false);
    if (!current()) return;
    const content = bufPerf ? bufPerf.flush(host, renameState.path) : host.getBuffer(renameState.path);
    const body = await renameBody(host, next, content, false);
    if (!current()) return;
    const resp = await api.post<IdeRenameResp>('/ide/lsp/rename', body, ticket.signal);
    if (!current()) return;
    if (resp.symbol && !renameState.symbol) renameState.symbol = resp.symbol;
    renameState.edits = resp.edits ?? [];
    renameState.source = resp.source === 'lsp' ? 'lsp' : 'text';
    previewEdits.set(renameState, JSON.stringify(body.lsp_edits ?? []));
    renameState.previewedName = next;
  } catch (e) {
    if (current()) { renameState.edits = []; renameState.previewedName = ''; renameState.error = loadErrorText(e); }
  } finally {
    if (ticket.current) renameState.loading = false;
  }
}

export async function runApplyRename(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
): Promise<boolean> {
  const { target, renameState } = host;
  const next = renameState.newName.trim();
  const current = () => host.target === target && host.renameState === renameState;
  if (!next || !renameState.open) return false;
  host.renameState.loading = true;
  host.renameState.error = null;
  try {
    const prefs = readIdePreferences();
    const paths = [renameState.path, ...renameState.edits.map((e) => e.path)];
    const renameTargets = new Set(paths.map((p) => host.resolvePath(p)));
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, true, (p) => renameTargets.has(p));
    if (!current()) return false;
    // A rename cannot skip a file and stay consistent: stop while a touched tab still
    // holds edits its save could not write (a conflict or a failed save).
    const blocked = stillDirtyTabsIn(host, bufPerf, paths);
    if (blocked.length > 0) {
      host.renameState.error = `${namesOf(blocked)} ${blocked.length === 1 ? 'has' : 'have'} unsaved changes that couldn’t be saved. Save or reload ${blocked.length === 1 ? 'it' : 'them'} first, then rename.`;
      return false;
    }
    const content = bufPerf.flush(host, host.renameState.path);
    const body = await renameBody(host, next, content, true);
    if (!current()) return false;
    // A vanished LSP switches the daemon to whole-word workspace replacement.
    // Require the same edits that backed this dialog, including the no-LSP case.
    if (renameState.previewedName !== next || previewEdits.get(renameState) !== JSON.stringify(body.lsp_edits ?? [])) {
      renameState.previewedName = '';
      renameState.error = 'The rename changed. Preview the changes again.';
      return false;
    }
    const resp = await api.post<IdeRenameResp>('/ide/lsp/rename', {
      ...body,
      local_history_enabled: prefs.localHistoryEnabled,
      local_history_retention_days: prefs.localHistoryRetentionDays,
    });
    if (!current()) return false;
    if (!resp.applied) {
      renameState.previewedName = '';
      renameState.edits = [];
      renameState.error = 'No changes were applied. Preview the rename again.';
      return false;
    }
    const touched = new Set((resp.edits ?? []).map((e) => e.path));
    toastKeptTabs(await reloadTabsFromDisk(host, bufPerf, touched));
    if (!current()) return false;
    host.renameState.open = false;
    toasts.success(`Renamed to “${next}”`, `${plural(touched.size, 'file')} updated`);
    return true;
  } catch (e) {
    if (current()) renameState.error = loadErrorText(e);
    return false;
  } finally {
    renameState.loading = false;
  }
}

export { runApplyCodeAction, runFetchCodeActions, runFormatActiveFile, toIdeCodeAction } from './ideFileActions';
export { runApplyQuickFixEdits, runApplyWorkspaceEdit } from './ideServerEdits';
export { textEditToOffsets } from './ideTextEdits';

export async function runSearchWorkspace(
  host: IdeLspSearchHost,
  query: string,
  mode: IdeSearchMode = 'all',
  opts: {
    caseSensitive?: boolean;
    wholeWord?: boolean;
    regex?: boolean;
    fileGlob?: string;
    scopePath?: string | null;
    limit?: number;
    excludeDependencyTreesOnce?: boolean;
    selectedKey?: string | null;
    onWarmHits?: (items: IdeSearchItem[]) => void;
    onSearchMeta?: (meta: { activeSelectionKey: string | null; excludedCount: number }) => void;
  } = {},
): Promise<void> {
  const effectiveQuery = mode === 'text' ? query : query.trim();
  // Each search supersedes (and aborts) the one before it, so a slow broad query that
  // answers last can never paint its hits under a newer query.
  const ticket = workspaceSearch.begin();
  host.searchError = null;
  if (!host.target.root || effectiveQuery.length === 0) {
    host.searchResults = [];
    host.searchTruncated = false;
    host.searchLoading = false;
    stableSearchSession = null;
    return;
  }
  host.searchLoading = true;
  const rootKey = `${host.target.kind}:${host.target.connection_id ?? ''}:${host.target.root}`;
  const querySessionKey = `${rootKey}::${mode}::${effectiveQuery}::${opts.caseSensitive ? 1 : 0}::${opts.wholeWord ? 1 : 0}::${opts.regex ? 1 : 0}::${opts.fileGlob ?? ''}::${opts.scopePath ?? host.searchScopePath ?? ''}::${opts.excludeDependencyTreesOnce ? 1 : 0}`;
  if (stableSearchSession && stableSearchSession.key !== querySessionKey) {
    stableSearchSession = null;
  }

  const searchEnhMod = await import('./ideSearchEnhanced').catch(() => null);
  const filterItems = (rawItems: IdeSearchItem[]): { kept: IdeSearchItem[]; excludedCount: number } => {
    if (!opts.excludeDependencyTreesOnce || !searchEnhMod) return { kept: rawItems, excludedCount: 0 };
    const oneShot = searchEnhMod.createOneShotSearchExclude(true);
    const filtered = searchEnhMod.applyOneShotDependencyExclude(
      rawItems,
      { excludePatterns: [], caseSensitive: Boolean(opts.caseSensitive), regex: Boolean(opts.regex) },
      oneShot,
    );
    return { kept: filtered.kept, excludedCount: filtered.excludedCount };
  };
  const reconcileItems = (rawItems: IdeSearchItem[]): { items: IdeSearchItem[]; activeSelectionKey: string | null } => {
    if (!searchEnhMod) return { items: rawItems, activeSelectionKey: opts.selectedKey ?? null };
    const byKey = new Map<string, IdeSearchItem>();
    const incoming = rawItems.map((it) => {
      const m = {
        path: it.path,
        line: it.line ?? 0,
        column: it.column ?? 0,
        matchText: it.kind === 'file' ? it.path : (it.preview ?? ''),
        linePreview: it.preview ?? '',
      };
      const k = searchEnhMod.stableSearchMatchKey(m);
      if (!byKey.has(k)) byKey.set(k, it);
      return m;
    });
    const prev = stableSearchSession?.key === querySessionKey ? stableSearchSession.items : [];
    const reconciled = searchEnhMod.reconcileStableSearchResults({
      previous: prev,
      incoming,
      activeSelectionKey: opts.selectedKey ?? null,
    });
    stableSearchSession = { key: querySessionKey, items: reconciled.items };
    const ordered: IdeSearchItem[] = [];
    for (const st of reconciled.items) {
      const original = byKey.get(st.stableKey);
      if (original) ordered.push(original);
    }
    return { items: ordered, activeSelectionKey: reconciled.activeSelectionKey };
  };

  const warmEligible = mode === 'all' || mode === 'files' || mode === 'symbols';
  let warmMod: typeof import('./ideWarmIndexState.svelte') | null = null;
  let warmHitsUsed = false;
  if (warmEligible) {
    warmMod = await import('./ideWarmIndexState.svelte').catch(() => null);
    if (!ticket.current) return;
    const warmRes = warmMod?.ideWarmIndex.searchWarm(rootKey, effectiveQuery, {
      mode,
      limit: opts.limit ?? 80,
      scopePath: opts.scopePath ?? host.searchScopePath ?? null,
      excludeDependencyTrees: Boolean(opts.excludeDependencyTreesOnce),
    });
    if (warmRes && warmRes.items.length > 0) {
      const filteredWarm = filterItems(warmRes.items);
      const stabilizedWarm = reconcileItems(filteredWarm.kept);
      host.searchResults = stabilizedWarm.items;
      host.searchTruncated = false;
      warmHitsUsed = true;
      opts.onWarmHits?.(stabilizedWarm.items);
      opts.onSearchMeta?.({
        activeSelectionKey: stabilizedWarm.activeSelectionKey,
        excludedCount: (warmRes.excludedCount ?? 0) + filteredWarm.excludedCount,
      });
    }
  }
  try {
    const resp = await api.long.post<{ items: IdeSearchItem[]; truncated: boolean }>('/ide/search', {
      target: host.targetPayload,
      query: effectiveQuery,
      mode,
      case_sensitive: opts.caseSensitive ?? false,
      whole_word: opts.wholeWord ?? false,
      regex: opts.regex ?? false,
      file_glob: opts.fileGlob || undefined,
      scope_path: opts.scopePath ?? host.searchScopePath ?? undefined,
      limit: opts.limit ?? 80,
      exclude_dependency_trees: opts.excludeDependencyTreesOnce ? true : undefined,
    }, ticket.signal);
    if (!ticket.current) return;
    const filteredDaemon = filterItems(resp.items ?? []);
    const stabilizedDaemon = reconcileItems(filteredDaemon.kept);
    host.searchResults = stabilizedDaemon.items;
    host.searchTruncated = Boolean(resp.truncated);
    opts.onSearchMeta?.({ activeSelectionKey: stabilizedDaemon.activeSelectionKey, excludedCount: filteredDaemon.excludedCount });
    if (warmEligible && (resp.items?.length ?? 0) > 0) {
      warmMod?.ideWarmIndex.ingestSearchItems(rootKey, resp.items);
    }
  } catch (e) {
    if (ticket.current) {
      if (!warmHitsUsed) {
        host.searchResults = [];
        host.searchTruncated = false;
      }
      host.searchError = loadErrorText(e);
    }
  } finally {
    if (ticket.current) host.searchLoading = false;
  }
}

const workspaceSearch = latestOnly();
let stableSearchSession: { key: string; items: import('./ideSearchEnhanced').StabilizedSearchItem[] } | null = null;

/** Drop any in-flight workspace search (the search sheet closed, or the project changed). */
export function cancelWorkspaceSearch(): void {
  workspaceSearch.cancel();
  stableSearchSession = null;
}

/** Cancel all in-flight workspace search, find-references, and rename-preview requests on target reset. */
export function cancelLspAndSearch(): void {
  workspaceSearch.cancel();
  findReferencesGate.cancel();
  previewRenameGate.cancel();
}

export async function runReplaceInWorkspace(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  query: string,
  replacement: string,
  dryRun: boolean,
  opts: {
    caseSensitive?: boolean;
    wholeWord?: boolean;
    regex?: boolean;
    fileGlob?: string;
    scopePath?: string | null;
    paths?: string[];
  } = {},
): Promise<IdeReplaceResp | null> {
  if (!host.target.root || query.length === 0) return null;
  const target = host.target;
  const payload = host.targetPayload;
  host.replaceLoading = true;
  try {
    // `#44`: Only persist dirty tabs that are actually within the replacement
    // scope; never force-save unrelated dirty files when Auto Save is off.
    const candidates = opts.paths ?? (dryRun ? null : host.replacePreview?.previews.map((p) => p.path)) ?? null;
    // The daemon treats an empty list like no filter. Never expand a preview to the whole project.
    if (candidates?.length === 0) return null;
    const candidateSet = candidates ? new Set(candidates.map((p) => host.resolvePath(p))) : null;
    const rawScope = opts.scopePath ?? host.searchScopePath;
    const resolvedScope = rawScope ? host.resolvePath(rawScope) : null;
    const tabAffectedByReplace = (tabPath: string): boolean => {
      if (candidateSet) return candidateSet.has(tabPath);
      if (resolvedScope && !isPathWithinScope(tabPath, resolvedScope)) return false;
      return bufferCouldMatchReplace(bufPerf.getBuffer(host, tabPath), query, opts);
    };
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, !dryRun, !dryRun ? tabAffectedByReplace : undefined);
    if (host.target !== target) return null;
    let paths = candidates ?? undefined;
    if (!dryRun) {
      const blocked = stillDirtyTabsIn(host, bufPerf, candidates);
      if (blocked.length > 0) {
        const what = `${namesOf(blocked)} ${blocked.length === 1 ? 'has' : 'have'} unsaved changes that couldn’t be saved`;
        const rest = candidates ? candidates.filter((p) => !blocked.some((t) => t.path === host.resolvePath(p))) : [];
        if (rest.length === 0) {
          toasts.error('Nothing replaced', `${what}. Save or reload ${blocked.length === 1 ? 'it' : 'them'} first.`);
          return null;
        }
        const skip = await confirmer.ask(`${what}. Replace in the other files and leave ${blocked.length === 1 ? 'it' : 'them'} unchanged?`, {
          title: 'Unsaved changes', confirmLabel: 'Skip and replace',
        });
        if (!skip || host.target !== target) return null;
        paths = rest;
      }
    }
    const resp = await api.long.post<IdeReplaceResp>('/ide/replace', {
      target: payload,
      query,
      replacement,
      case_sensitive: opts.caseSensitive ?? false,
      whole_word: opts.wholeWord ?? false,
      regex: opts.regex ?? false,
      file_glob: opts.fileGlob || undefined,
      scope_path: rawScope ?? undefined,
      paths,
      dry_run: dryRun,
    });
    if (host.target !== target) return null;
    if (dryRun && (resp.previews?.length ?? 0) > 0) {
      const [bridgeMod, diskMod] = await Promise.all([
        import('./ideSearchFormatBridge').catch(() => null),
        import('../store/ideDiskChange.svelte').catch(() => null),
      ]);
      if (bridgeMod) {
        const plan = await bridgeMod.buildMultiFileCapturePlan({
          query,
          replacement,
          regex: opts.regex,
          wholeWord: opts.wholeWord,
          caseSensitive: opts.caseSensitive,
          previews: resp.previews,
          loadTarget: async (relOrFull) => {
            const resolvedPath = host.resolvePath(relOrFull);
            const openTab = host.tabs.find((t) => t.path === resolvedPath);
            const content = await readProjectFile(host, resolvedPath, bufPerf);
            if (content === null) return null;
            return {
              path: relOrFull,
              content,
              baseContent: openTab?.savedContent,
              externalDiskContent: diskMod?.ideDiskChange.notices[resolvedPath]?.diskContent,
              dirty: Boolean(openTab && bufPerf.isTabDirty(openTab)),
            };
          },
        });
        if (plan && host.target === target) {
          resp.capturePlan = plan;
        }
      }
    }
    host.replacePreview = resp;
    if (!dryRun) {
      toastKeptTabs(await reloadTabsFromDisk(host, bufPerf, new Set(resp.previews.map((p) => p.path))));
      toasts.success(
        `Replaced ${plural(resp.replacements, 'occurrence')}`,
        `${plural(resp.files_changed, 'file')} updated`,
      );
    }
    return resp;
  } catch (e) {
    toastError('Couldn’t replace in project', e);
    return null;
  } finally {
    host.replaceLoading = false;
  }
}

export { runExpandVariables, runEvaluateDebug, runSetDebugVariable } from './ideDebugExpressions';

export async function runSendCursorUpdate(
  host: IdeLspSearchHost,
  path: string,
  selections: { anchor: number; head: number }[],
  activeLine: number,
): Promise<void> {
  if (!host.collabRoom || !host.collabPeerId || !host.collabPeerSecret) return;
  try {
    await collabGuestPost(
      `/ide/collab/guest/${encodeURIComponent(host.collabRoom.id)}/cursor`,
      host.collabGuestToken,
      { peer_id: host.collabPeerId, peer_secret: host.collabPeerSecret, path, selections, active_line: activeLine },
    );
  } catch {
    /* transient */
  }
}

export async function runSendCollabEdit(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  path: string,
  content: string,
  save = false,
): Promise<boolean> {
  bufPerf.flush(host, path);
  if (!host.collabRoom || !host.collabPeerId || !host.collabPeerSecret || !host.canEditCollab) return false;
  const roomId = host.collabRoom.id, peer = host.collabPeerId;
  const current = () => host.collabRoom?.id === roomId && host.collabPeerId === peer;
  const send = async (text: string): Promise<void> => {
    if (!current() || !host.canEditCollab || !host.collabPeerSecret) throw new Error('left the room');
    const res = await collabGuestPost<{ version: number }>(
      `/ide/collab/guest/${encodeURIComponent(roomId)}/edit`,
      host.collabGuestToken,
      {
        peer_id: peer,
        peer_secret: host.collabPeerSecret,
        path,
        content: text,
        base_version: host.sharedBuffers[path]?.version,
        save,
      },
    );
    if (!current()) throw new Error('left the room');
    if ((host.sharedBuffers[path]?.version ?? -1) < res.version) {
      host.sharedBuffers = { ...host.sharedBuffers, [path]: { content: text, version: res.version } };
    }
  };
  try {
    await send(content);
    if (save) ideCollabNotices.clearSave(path);
    return true;
  } catch (e) {
    if (!current()) return false;
    if (isNotKeepingUp(e)) {
      // One recovery per file at a time; a typing burst meanwhile rides on its resend.
      const key = JSON.stringify([roomId, peer, path]);
      if (collabRecovering.has(key)) return false;
      collabRecovering.add(key);
      try {
        // A save resends what was saved; a live edit resends the CURRENT buffer.
        const ok = await recoverRefusedEdit(host, () => send(save ? content : host.getBuffer(path)));
        if (ok && save) ideCollabNotices.clearSave(path);
        return ok;
      } finally {
        collabRecovering.delete(key);
      }
    }
    if (save && collabStatus(e) === 403) {
      // The host refused this file (git/agent config, instructions, launch configs, …):
      // its reason shows on the file, not in a toast.
      ideCollabNotices.refuseSave(path, (e as Error).message);
      return false;
    }
    if (save) toastError('Couldn’t sync edit to room', e);
    return false;
  }
}

const collabRecovering = new Set<string>();

export async function runSetCollabPeerRole(
  host: IdeLspSearchHost,
  peerId: string,
  role: IdeCollabRole,
): Promise<boolean> {
  if (!host.collabRoom) return false;
  try {
    host.collabRoom = (
      await api.post<{ room: IdeCollabRoom }>(
        `/ide/collab/rooms/${encodeURIComponent(host.collabRoom.id)}/role`,
        { peer_id: peerId, role },
      )
    ).room;
    return true;
  } catch (e) {
    toastError('Couldn’t update teammate role', e);
    return false;
  }
}

export async function runTogglePlugin(host: IdeLspSearchHost, slug: string, enabled: boolean): Promise<boolean> {
  try {
    const resp = await api.post<{ plugin: IdePluginInfo }>(
      `/ide/plugins/${encodeURIComponent(slug)}/toggle`,
      { enabled },
    );
    host.plugins = host.plugins.map((p) => (p.slug === slug ? resp.plugin : p));
    return true;
  } catch (e) {
    toastError('Couldn’t toggle IDE plugin', e);
    return false;
  }
}

export async function runRemovePlugin(host: IdeLspSearchHost, slug: string): Promise<boolean> {
  try {
    await api.del(`/ide/plugins/${encodeURIComponent(slug)}`);
    host.plugins = host.plugins.filter((p) => p.slug !== slug);
    await host.loadPlugins();
    return true;
  } catch (e) {
    toastError('Couldn’t remove IDE plugin', e);
    return false;
  }
}
