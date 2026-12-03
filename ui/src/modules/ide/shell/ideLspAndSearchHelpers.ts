// Extracted LSP, Workspace Search/Replace, Debug Evaluation, and Collab/Plugin
// API delegates for `IdeStore` so `ideStore.svelte.ts` stays focused and under 800 lines.

import { api } from '../../../lib/api/client';
import type { IdeRenameResp } from '../../../lib/api/types/ide-intelligence';
import { renameBody } from './ideRenameRequest';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { confirmer } from '../../../lib/confirm.svelte';
import { latestOnly } from '../../../lib/latest';
import { loadErrorText } from '../../../lib/loadError';
import { plural } from '../../../lib/plural';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { auth } from '../../../lib/stores/auth.svelte';
import { buildFallbackQuickFixes } from './ideFallbackQuickFixes';
import { runApplyQuickFixEdits, runLspAction } from './ideServerEdits';
import { ideHierarchy } from '../store/ideHierarchy.svelte';
import { findContainingRoot } from './ideProjectHelpers';
import { namesOf, noteFormatSkipped, stillDirtyTabsIn, toastKeptTabs, type IdeFormatAnswer } from './ideWorkspaceOpGuards';
import { ideCollabNotices } from '../store/ideCollabNotices.svelte';
import { collabStatus, isNotKeepingUp, recoverRefusedEdit } from '../store/ideCollabSync';
import {
  type IdeBufferHost,
  type IdeBufferPerfController,
  reloadTabsFromDisk,
} from '../store/ideBufferPerf';
import {
  collabGuestPost,
  normalizeEditorLf,
  type IdeCodeAction,
  type IdeCollabRole,
  type IdeCollabRoom,
  type IdeDebugSessionSnapshot,
  type IdeEditorHandle,
  type IdeFileReadResp,
  type IdePluginInfo,
  type IdeQuickFix,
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
    try {
      return new RegExp(query, opts.caseSensitive ? 'm' : 'im').test(content);
    } catch {
      return true;
    }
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
  const dirtyTabs = host.tabs.filter(
    (t) =>
      !t.readOnly
      && !t.truncated
      && bufPerf.isTabDirty(t)
      && !bufPerf.conflictedPaths.has(t.path)
      && (!shouldPersistTab || shouldPersistTab(t.path)),
  );
  for (let i = 0; i < dirtyTabs.length; i++) {
    await host.saveFile(dirtyTabs[i].path, false, { silent: true });
  }
}

const findReferencesGate = latestOnly();
const previewRenameGate = latestOnly();

export async function runFindReferences(
  host: IdeLspSearchHost,
  path: string,
  line: number,
  column: number,
  symbol?: string,
  bufPerf?: IdeBufferPerfController,
): Promise<void> {
  const ticket = findReferencesGate.begin();
  ideHierarchy.close();
  host.usagesLoading = true;
  host.openBottomTab('usages');
  try {
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, false);
    if (!ticket.current) return;
    // A live server knows which `Put` this is; the daemon's answer is a whole-word text match.
    const lspLocs = await host.editorHandleForPath(host.resolvePath(path))?.lspReferences?.(line, column).catch(() => null);
    if (!ticket.current) return;
    if (lspLocs) {
      await fillServerUsages(host, lspLocs, symbol, () => ticket.current);
      return;
    }
    const resp = await api.post<{ symbol: string; locations: IdeReferenceLocation[] }>('/ide/lsp/references', {
      target: host.targetPayload,
      project_folders: host.targetPayload.project_folders,
      path,
      line,
      column,
      symbol,
      content: host.getBuffer(path),
    }, ticket.signal);
    if (!ticket.current) return;
    host.usagesSymbol = resp.symbol || symbol || '';
    host.usages = resp.locations ?? [];
    host.usagesSource = 'text';
  } catch (e) {
    if (ticket.current) toastError('Couldn’t find usages', e);
  } finally {
    if (ticket.current) host.usagesLoading = false;
  }
}

/** Server locations as Usages rows, each with its line's text. */
async function fillServerUsages(host: IdeLspSearchHost, locs: ReadonlyArray<{ path: string; line: number; column: number }>, symbol: string | undefined, isCurrent: () => boolean): Promise<void> {
  const texts = new Map<string, string[]>();
  for (const p of new Set(locs.map((l) => l.path))) {
    texts.set(p, (await readProjectFile(host, p)).split('\n'));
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
  const next = (newName ?? host.renameState.newName).trim();
  host.renameState.newName = next;
  if (!next) {
    previewRenameGate.cancel();
    host.renameState.loading = false;
    return;
  }
  const ticket = previewRenameGate.begin();
  host.renameState.loading = true;
  host.renameState.error = null;
  try {
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, false);
    if (!ticket.current) return;
    const content = bufPerf ? bufPerf.flush(host, host.renameState.path) : host.getBuffer(host.renameState.path);
    const body = await renameBody(host, next, content, false);
    if (!ticket.current) return;
    const resp = await api.post<IdeRenameResp>('/ide/lsp/rename', body, ticket.signal);
    if (!ticket.current) return;
    if (resp.symbol && !host.renameState.symbol) host.renameState.symbol = resp.symbol;
    host.renameState.edits = resp.edits ?? [];
    host.renameState.source = resp.source === 'lsp' ? 'lsp' : 'text';
    host.renameState.previewedName = next;
  } catch (e) {
    if (ticket.current) host.renameState.error = loadErrorText(e);
  } finally {
    if (ticket.current) host.renameState.loading = false;
  }
}

export async function runApplyRename(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
): Promise<boolean> {
  const next = host.renameState.newName.trim();
  if (!next) return false;
  host.renameState.loading = true;
  host.renameState.error = null;
  try {
    const prefs = readIdePreferences();
    const renameTargets = new Set(
      [host.renameState.path, ...host.renameState.edits.map((e) => e.path)].map((p) => host.resolvePath(p)),
    );
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, true, (p) => renameTargets.has(p));
    // A rename cannot skip a file and stay consistent: stop while a touched tab still
    // holds edits its save could not write (a conflict or a failed save).
    const blocked = stillDirtyTabsIn(host, bufPerf, [host.renameState.path, ...host.renameState.edits.map((e) => e.path)]);
    if (blocked.length > 0) {
      host.renameState.error = `${namesOf(blocked)} ${blocked.length === 1 ? 'has' : 'have'} unsaved changes that couldn’t be saved. Save or reload ${blocked.length === 1 ? 'it' : 'them'} first, then rename.`;
      return false;
    }
    const content = bufPerf.flush(host, host.renameState.path);
    const resp = await api.post<IdeRenameResp>('/ide/lsp/rename', {
      ...(await renameBody(host, next, content, true)),
      local_history_enabled: prefs.localHistoryEnabled,
      local_history_retention_days: prefs.localHistoryRetentionDays,
    });
    const touched = new Set((resp.edits ?? []).map((e) => e.path));
    toastKeptTabs(await reloadTabsFromDisk(host, bufPerf, touched));
    host.renameState.open = false;
    toasts.success(`Renamed to “${next}”`, `${plural(touched.size, 'file')} updated`);
    return true;
  } catch (e) {
    host.renameState.error = loadErrorText(e);
    return false;
  } finally {
    host.renameState.loading = false;
  }
}

export async function runFormatActiveFile(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  opts: { organizeImports?: boolean; path?: string } = {},
): Promise<void> {
  const tab = opts.path ? (host.tabs.find((t) => t.path === opts.path) ?? null) : host.activeTab;
  if (!tab || tab.readOnly || tab.truncated) return;
  const targetPath = tab.path;
  const content = bufPerf.flush(host, targetPath);
  const local = opts.organizeImports ? null : /\.(sql|xml|svg)$/i.exec(targetPath)?.[1].toLowerCase(); // no daemon formatter
  try {
    const resp: IdeFormatAnswer & { formatted: string; changed: boolean; formatter: string } = local
      ? await (await import('../filetools/lib/format')).formatForIde(local, content)
      : await api.post('/ide/lsp/format', {
          target: host.targetPayload,
          path: targetPath,
          content,
          language: tab.language,
          organize_imports: Boolean(opts.organizeImports),
        });
    if (noteFormatSkipped(targetPath, resp)) return; // on purpose, not an error: buffer untouched
    if (resp.changed && typeof resp.formatted === 'string') {
      if (!host.tabs.some((t) => t.path === targetPath)) return;
      if (bufPerf.getBuffer(host, targetPath) !== content) {
        toasts.info('The file changed while formatting. Format it again');
        return;
      }
      await host.applyAgentEdit(targetPath, normalizeEditorLf(resp.formatted));
      toasts.info(opts.organizeImports ? 'Optimized imports' : `Formatted with ${resp.formatter || 'formatter'}`);
    } else {
      toasts.info(opts.organizeImports ? 'Imports are already in order'
        : resp.formatter === 'builtin' ? 'No changes: no formatter is installed for this file type'
        : `Already formatted (${resp.formatter || 'formatter'})`);
    }
  } catch (e) {
    toastError(opts.organizeImports ? 'Couldn’t optimize imports' : 'Couldn’t format file', e);
  }
}

export { runApplyQuickFixEdits } from './ideServerEdits';
export { textEditToOffsets } from './ideTextEdits';

export function toIdeCodeAction(
  path: string,
  item: IdeCodeAction | IdeQuickFix,
  idx = 0,
  content = '',
): IdeCodeAction {
  if ('id' in item) return item;
  let edits = item.edits;
  if (!edits || edits.length === 0) {
    const lines = content ? content.split('\n') : null;
    const endIdx = Math.max(0, item.end_line - 1);
    if (item.delete_line) {
      const hasNext = lines ? item.end_line < lines.length : true;
      edits = hasNext
        ? [{ path, start_line: item.line, start_col: 1, end_line: item.end_line + 1, end_col: 1, new_text: '' }]
        : [{ path, start_line: item.line, start_col: 1, end_line: item.end_line, end_col: (lines?.[endIdx]?.length ?? 0) + 1, new_text: '' }];
    } else {
      const endCol = lines && endIdx < lines.length ? lines[endIdx].length + 1 : 1;
      const endLine = lines && endIdx < lines.length ? item.end_line : item.end_line + 1;
      const text = lines && endIdx < lines.length ? item.replacement : `${item.replacement}\n`;
      edits = [{ path, start_line: item.line, start_col: 1, end_line: endLine, end_col: endCol, new_text: text }];
    }
  }
  return {
    id: `qf-${item.line}-${idx}`,
    title: item.title,
    kind: 'quickfix',
    is_preferred: item.is_preferred ?? idx === 0,
    edits,
  };
}

/** A file's text: the open buffer, else the disk copy (from the project folder that holds it). */
async function readProjectFile(host: IdeLspSearchHost, resolved: string, bufPerf?: IdeBufferPerfController): Promise<string> {
  if (host.tabs.some((t) => t.path === resolved)) return bufPerf ? bufPerf.flush(host, resolved) : host.getBuffer(resolved);
  try {
    const containing = host.target.kind === 'local' && host.projectRoots
      ? findContainingRoot(resolved, host.projectRoots)
      : null;
    const q = containing && !containing.isPrimary && host.target.kind === 'local'
      ? host.targetQuery({ root: containing.path, path: resolved })
      : host.targetQuery({ path: resolved });
    return (await api.get<IdeFileReadResp>(`/ide/fs/file?${q}`)).content ?? '';
  } catch {
    return '';
  }
}

export async function runFetchCodeActions(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  path: string,
  line: number,
  column: number,
): Promise<IdeCodeAction[]> {
  const resolved = host.resolvePath(path);
  const content = await readProjectFile(host, resolved, bufPerf);
  // The live server's own fixes (an import for an unknown name, …) rank first; its refactors and
  // source actions for the selection or caret (command-only ones for root on a local project)
  // are asked at the same time.
  const [lspFixes, lspMore] = await Promise.all([
    host.editorHandleForPath(resolved)?.lspQuickFixes?.(line).catch(() => null),
    import('../../../lib/components/cm-ide-lsp-actions').then((m) => m.queryPooledLspActionsAt(resolved, line, column, auth.isRoot && host.target.kind === 'local')).catch(() => null),
  ]);
  const lspActions: IdeCodeAction[] = [
    ...(lspFixes ?? []).map((f, idx): IdeCodeAction => ({ id: `lsp-${line}-${idx}`, title: f.title, kind: 'quickfix', is_preferred: f.isPreferred, edits: f.edits })),
    ...(lspMore ?? []).map((a, idx): IdeCodeAction => ({ id: `lsp-r-${line}-${idx}`, title: a.title, kind: a.kind, is_preferred: a.isPreferred, lsp: a })),
  ];
  const diagOnLine = host.problems.find((d) => host.resolvePath(d.path) === resolved && d.line === line);
  const diagActions = (diagOnLine?.quick_fixes ?? []).map((qf, idx) => toIdeCodeAction(resolved, qf, idx, content));
  try {
    const resp = await api.post<{ actions: IdeCodeAction[] }>('/ide/lsp/code-actions', {
      target: host.targetPayload,
      project_folders: host.targetPayload.project_folders,
      path: resolved,
      line,
      column,
      content,
    });
    const serverActions = resp.actions ?? [];
    if (serverActions.some((a) => (a.edits && a.edits.length > 0) || typeof a.replacement_content === 'string')) {
      return [...lspActions, ...serverActions];
    }
    const fallbacks = buildFallbackQuickFixes(resolved, content, line, diagOnLine?.message);
    return [...lspActions, ...diagActions, ...fallbacks, ...serverActions];
  } catch {
    return [...lspActions, ...diagActions, ...buildFallbackQuickFixes(resolved, content, line, diagOnLine?.message)];
  }
}

export async function runApplyCodeAction(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  path: string,
  rawAction: IdeCodeAction | IdeQuickFix,
): Promise<boolean> {
  const resolved = host.resolvePath(path);
  const action = 'id' in rawAction ? rawAction : toIdeCodeAction(resolved, rawAction, 0, bufPerf.flush(host, resolved));
  if (action.lsp) return runLspAction(host, bufPerf, action.lsp);
  if (action.edits && action.edits.length > 0) {
    return runApplyQuickFixEdits(host, bufPerf, action.edits, action.title);
  }
  if (typeof action.replacement_content === 'string') {
    const ok = await host.applyAgentEdit(resolved, action.replacement_content);
    if (ok) toasts.info(action.title);
    return ok;
  }
  return false;
}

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
  } = {},
): Promise<void> {
  const effectiveQuery = mode === 'text' ? query : query.trim();
  // Each search supersedes (and aborts) the one before it, so a slow broad query that
  // answers last can never paint its hits under a newer query.
  const ticket = workspaceSearch.begin();
  if (!host.target.root || effectiveQuery.length === 0) {
    host.searchResults = [];
    host.searchTruncated = false;
    host.searchLoading = false;
    return;
  }
  host.searchLoading = true;
  host.searchError = null;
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
    }, ticket.signal);
    if (!ticket.current) return;
    host.searchResults = resp.items ?? [];
    host.searchTruncated = Boolean(resp.truncated);
  } catch (e) {
    if (ticket.current) host.searchError = loadErrorText(e);
  } finally {
    if (ticket.current) host.searchLoading = false;
  }
}

const workspaceSearch = latestOnly();

/** Drop any in-flight workspace search (the search sheet closed, or the project changed). */
export function cancelWorkspaceSearch(): void {
  workspaceSearch.cancel();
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
  host.replaceLoading = true;
  try {
    // `#44`: Only persist dirty tabs that are actually within the replacement
    // scope; never force-save unrelated dirty files when Auto Save is off.
    const candidates = opts.paths ?? host.replacePreview?.previews.map((p) => p.path) ?? null;
    const candidateSet = candidates ? new Set(candidates.map((p) => host.resolvePath(p))) : null;
    const rawScope = opts.scopePath ?? host.searchScopePath;
    const resolvedScope = rawScope ? host.resolvePath(rawScope) : null;
    const tabAffectedByReplace = (tabPath: string): boolean => {
      if (candidateSet) return candidateSet.has(tabPath);
      if (resolvedScope && !isPathWithinScope(tabPath, resolvedScope)) return false;
      return bufferCouldMatchReplace(bufPerf.getBuffer(host, tabPath), query, opts);
    };
    await flushDirtyOpenTabsForWorkspaceOp(host, bufPerf, !dryRun, !dryRun ? tabAffectedByReplace : undefined);
    let paths = opts.paths;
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
        if (!skip) return null;
        paths = rest;
      }
    }
    const resp = await api.long.post<IdeReplaceResp>('/ide/replace', {
      target: host.targetPayload,
      query,
      replacement,
      case_sensitive: opts.caseSensitive ?? false,
      whole_word: opts.wholeWord ?? false,
      regex: opts.regex ?? false,
      file_glob: opts.fileGlob || undefined,
      scope_path: opts.scopePath ?? host.searchScopePath ?? undefined,
      paths,
      dry_run: dryRun,
    });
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

export async function runExpandVariables(host: IdeLspSearchHost, variablesRef: number): Promise<IdeVariable[]> {
  if (!host.activeDebug || variablesRef <= 0) return [];
  try {
    const resp = await api.post<{ variables: IdeVariable[] }>(
      `/ide/debug/sessions/${encodeURIComponent(host.activeDebug.id)}/variables`,
      { variables_reference: variablesRef },
    );
    const list = resp.variables ?? [];
    host.expandedVariables = { ...host.expandedVariables, [variablesRef]: list };
    return list;
  } catch (e) {
    toastError('Couldn’t inspect variables', e);
    return [];
  }
}

export async function runEvaluateDebug(
  host: IdeLspSearchHost,
  expression: string,
  context: 'watch' | 'repl' | 'hover' = 'repl',
  frameId?: number,
): Promise<string> {
  const expr = expression.trim();
  if (!expr || !host.activeDebug) return '';
  const afterSeq = host.activeDebug.output?.[host.activeDebug.output.length - 1]?.seq; // console position (daemons that send `seq`)
  try {
    const resp = await api.post<{ result: string; var_type?: string; variables_reference: number }>(
      `/ide/debug/sessions/${encodeURIComponent(host.activeDebug.id)}/evaluate`,
      { expression: expr, frame_id: frameId ?? host.activeDebug.active_frame_id ?? undefined, context },
    );
    if (context === 'repl') {
      host.replEntries = [
        ...host.replEntries,
        { id: `${Date.now()}-${host.replEntries.length}`, expression: expr, result: resp.result, var_type: resp.var_type, variables_reference: resp.variables_reference ?? 0, afterSeq },
      ].slice(-100);
    }
    return resp.result;
  } catch (e) {
    const msg = loadErrorText(e);
    if (context === 'repl') {
      host.replEntries = [...host.replEntries, { id: `${Date.now()}-${host.replEntries.length}`, expression: expr, result: msg, isError: true, afterSeq }].slice(-100);
    }
    return msg;
  }
}

export async function runSetDebugVariable(
  host: IdeLspSearchHost,
  variablesRef: number,
  name: string,
  value: string,
): Promise<boolean> {
  if (!host.activeDebug || variablesRef <= 0 || !name.trim()) return false;
  try {
    await api.post<{ value: string; var_type?: string | null; variables_reference: number }>(
      `/ide/debug/sessions/${encodeURIComponent(host.activeDebug.id)}/set-variable`,
      { variables_reference: variablesRef, name, value },
    );
    await runExpandVariables(host, variablesRef);
    return true;
  } catch (e) {
    toastError(`Couldn’t set ${name}`, e);
    return false;
  }
}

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
  const send = async (text: string): Promise<void> => {
    if (!host.collabRoom || !host.collabPeerId || !host.collabPeerSecret) throw new Error('left the room');
    const res = await collabGuestPost<{ version: number }>(
      `/ide/collab/guest/${encodeURIComponent(host.collabRoom.id)}/edit`,
      host.collabGuestToken,
      {
        peer_id: host.collabPeerId,
        peer_secret: host.collabPeerSecret,
        path,
        content: text,
        base_version: host.sharedBuffers[path]?.version,
        save,
      },
    );
    host.sharedBuffers = { ...host.sharedBuffers, [path]: { content: text, version: res.version } };
  };
  try {
    await send(content);
    if (save) ideCollabNotices.clearSave(path);
    return true;
  } catch (e) {
    if (isNotKeepingUp(e)) {
      // One recovery per file at a time; a typing burst meanwhile rides on its resend.
      if (collabRecovering.has(path)) return false;
      collabRecovering.add(path);
      try {
        // A save resends what was saved; a live edit resends the CURRENT buffer.
        const ok = await recoverRefusedEdit(host, () => send(save ? content : host.getBuffer(path)));
        if (ok && save) ideCollabNotices.clearSave(path);
        return ok;
      } finally {
        collabRecovering.delete(path);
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
