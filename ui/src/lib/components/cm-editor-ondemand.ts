// On-demand async helpers for `CodeEditor.svelte` (LSP WebSocket attachment,
// Send-to-Agent action, and fallback quick-fix edits). Loaded dynamically only
// when `lsp={true}`, quick-fix edits, or "Send to agent" are invoked, keeping
// non-LSP CodeEditor consumers (`panel:files`, etc.) lean.

import { Compartment, type Extension } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import { api, baseUrl, getToken, WS_BEARER_SUBPROTOCOL } from '../api/client';
import type { IdeDiagnostic, LspCapabilities } from '../api/types';
import { auth } from '../stores/auth.svelte';
import { fileUriToPath, pathToFileUri } from '../fileUri';
import { extOf, langExtOf } from './cm-editor-helpers';
import type * as CmIdeDepsMod from './cm-ide-deps';
import type * as CmIdeMod from './cm-ide-extensions';
import { eslintLanguageId, eslintPackageDirFor } from './cm-ide-eslint-model';
import { isIdeManifestPath } from './cm-ide-manifest';
import { lspLanguageIdFor, normalizeIdeLspServerLang } from './cm-ide-keymap';
import {
  LSP_CODE_LANGUAGES,
  registerIdeLspPluginLanguage,
  resolveIdeLspModuleRoot,
  shouldAttachIdeLsp,
  toAbsoluteIdeFilePath,
} from './cm-ide-lsp-completion';
import { getLspTransportState, setLspTransportState } from './cm-ide-lsp-transport';

export { lspLanguageIdFor, normalizeIdeLspServerLang, resolveIdeLspModuleRoot, toAbsoluteIdeFilePath };

let preloadLspStarted = false;
/** Pre-warm the IDE LSP & CodeMirror-LanguageServer chunks off the critical file-read path. */
export function preloadIdeLspChunks(): void {
  if (preloadLspStarted) return;
  preloadLspStarted = true;
  void import('./cm-ide-lsp').then((m) => m.preloadMarimo()).catch(() => {});
  void import('./cm-ide-loader').then((m) => m.ensureIdeExtensionsMod()).catch(() => {});
}

function lspLangFor(filePath: string, ideMode: boolean, language?: string): string | null {
  return lspLanguageIdFor(filePath, ideMode, language);
}

export function uriToPath(uri: string): string {
  return fileUriToPath(uri);
}

export function lspWsUrl(
  lang: string,
  rootPath: string,
  filePath?: string | null,
  connId?: string | null,
): string {
  const fallback = typeof location !== 'undefined' && location?.href ? location.href : 'http://127.0.0.1:7700';
  let base: URL;
  try {
    base = new URL(baseUrl(), fallback);
  } catch {
    base = new URL('http://127.0.0.1:7700');
  }
  const proto = base.protocol === 'https:' ? 'wss:' : 'ws:';
  const params = new URLSearchParams({ lang, root: rootPath });
  if (connId) params.set('connection_id', connId);
  const trimmedFile = filePath?.trim();
  const fileSuffix = trimmedFile ? `&file=${encodeURIComponent(trimmedFile)}` : '';
  return `${proto}//${base.host}/ws/lsp?${params.toString()}${fileSuffix}`;
}

let capabilitiesCache: LspCapabilities | null = null;
let capabilitiesFetching: Promise<LspCapabilities | null> | null = null;
let capabilitiesFetchedAt = 0;

export async function getLspCapabilities(force = false): Promise<LspCapabilities | null> {
  if (force && Date.now() - capabilitiesFetchedAt > 15_000) {
    capabilitiesCache = null;
    capabilitiesFetching = null;
  }
  if (capabilitiesCache) return capabilitiesCache;
  if (capabilitiesFetching) return capabilitiesFetching;
  capabilitiesFetching = api.get<LspCapabilities>('/lsp/capabilities')
    .then((c) => { capabilitiesFetchedAt = Date.now(); capabilitiesCache = c; return c; })
    .catch(() => null);
  return capabilitiesFetching;
}

type LspTarget = {
  filePath: string; rootPath: string; connId?: string | null;
  projectFolders?: string[];
  ideMode: boolean; language?: string;
  onLocationJump: (targetPath: string, line: number, column: number, absLivePath: string) => void;
  onDiagnostics?: ((diags: IdeDiagnostic[]) => void) | null;
};

type CodeEditorLspOpts = LspTarget & {
  editorView: EditorView; lspCompartment: Compartment;
  isCurrent: () => boolean; ensureIdeMod: () => Promise<typeof CmIdeMod>;
};

function resolveLspTarget(opts: LspTarget) {
  if (!opts.connId && !auth.isRoot) return null;
  const resolvedRoot = resolveIdeLspModuleRoot(opts.rootPath, opts.filePath, opts.projectFolders ?? []);
  const absFile = toAbsoluteIdeFilePath(opts.rootPath, opts.filePath) || opts.filePath;
  const lspLang = lspLangFor(absFile, opts.ideMode, opts.language);
  if (!lspLang || !resolvedRoot) return null;
  const serverLang = normalizeIdeLspServerLang(lspLang);
  // The Jenkinsfile server runs for local projects only (lsp_host/servers.rs).
  if (serverLang === 'jenkinsfile' && opts.connId) return null;
  return { resolvedRoot, absFile, lspLang, serverLang, isBuiltIn: LSP_CODE_LANGUAGES.has(serverLang) };
}

function pooledOptions(opts: LspTarget, target: NonNullable<ReturnType<typeof resolveLspTarget>>): CmIdeMod.AttachPooledLspOptions {
  const { resolvedRoot, absFile, lspLang, serverLang } = target;
  const token = getToken();
  return {
    wsUri: lspWsUrl(serverLang, resolvedRoot, absFile, opts.connId),
    protocols: token ? [WS_BEARER_SUBPROTOCOL, token] : undefined,
    rootPath: resolvedRoot, projectFolders: opts.projectFolders, connId: opts.connId,
    filePath: absFile, languageId: lspLang,
    onLocationJump: (uri, line, column) => opts.onLocationJump(uriToPath(uri), line, column, absFile),
    onDiagnostics: opts.onDiagnostics,
  };
}

/** A warm IDE mount can install built-in language support immediately. Plugins
 * and ESLint need asynchronous discovery, so leave those to the normal attach. */
export function initialCodeEditorLsp(mod: typeof CmIdeMod, opts: LspTarget) {
  try {
    const target = resolveLspTarget(opts);
    if (!target?.isBuiltIn || eslintLanguageId(target.absFile) || !shouldAttachIdeLsp(opts.filePath, target.lspLang, opts.rootPath)) return null;
    const extensions = mod.initialPooledLspExtensions(pooledOptions(opts, target));
    return extensions && { root: target.resolvedRoot, extensions };
  } catch {
    // Preserve the async attach's direct-client fallback if construction fails.
    return null;
  }
}

/** True when a warm pooled LSP client already serves this file (including ESLint-capable files). */
export function hasWarmCodeEditorLsp(mod: typeof CmIdeMod, opts: LspTarget): boolean {
  try {
    const target = resolveLspTarget(opts);
    if (!target || !shouldAttachIdeLsp(opts.filePath, target.lspLang, opts.rootPath)) return false;
    return mod.hasWarmPooledLspClient(target.serverLang, target.resolvedRoot, opts.connId, target.absFile);
  } catch {
    return false;
  }
}

let eslintMod: typeof import('./cm-ide-eslint') | null = null;
const packageJsonReads = new Map<string, { at: number; text: Promise<string | null> }>();

/** A file ESLint's attach rule reads (a package.json, node_modules/eslint's), cached 30 s; null when absent. */
function readPackageFile(root: string, path: string): Promise<string | null> {
  const hit = packageJsonReads.get(path);
  if (hit && Date.now() - hit.at < 30_000) return hit.text;
  const text = api.get<{ content?: string }>(`/ide/fs/file?${new URLSearchParams({ kind: 'local', root, path })}`).then((r) => r.content ?? null, () => null);
  packageJsonReads.set(path, { at: Date.now(), text });
  return text;
}

/** ESLint beside the file's language server (cm-ide-eslint.ts), in the nested `comp`: a local
 *  IDE file it lints, in a package that lists eslint, with the server installed. */
async function attachEslint(opts: CodeEditorLspOpts, absFile: string, comp: Compartment): Promise<void> {
  if (opts.connId || !opts.ideMode || !auth.isRoot || !eslintLanguageId(absFile)) return;
  const caps = await getLspCapabilities(false);
  if (!caps?.servers.some((s) => s.lang === 'eslint' && s.available)) return;
  if (!(await eslintPackageDirFor(absFile, opts.rootPath, (path) => readPackageFile(opts.rootPath, path))) || !opts.isCurrent()) return;
  const m = (eslintMod ??= await import('./cm-ide-eslint'));
  if (!opts.isCurrent()) return;
  const token = getToken();
  opts.editorView.dispatch({ effects: comp.reconfigure(m.createEslintExtension({
    wsUri: lspWsUrl('eslint', opts.rootPath, absFile), protocols: token ? [WS_BEARER_SUBPROTOCOL, token] : undefined,
    projectRoot: opts.rootPath, filePath: absFile,
  })) });
}

/** The language server's quick fixes at 1-based `line`, then ESLint's (when one serves `view`). */
export async function withEslintQuickFixes<T>(view: EditorView, line: number, fixes: Promise<T[] | null>): Promise<Array<T | import('./cm-ide-eslint').EslintQuickFix> | null> {
  const [own, lint] = await Promise.all([fixes, eslintMod?.eslintQuickFixes(view, line) ?? []]);
  return lint.length ? [...(own ?? []), ...lint] : own;
}
interface ActiveLspAttach {
  cancel: () => void;
}
const activeLspAttachByView = new WeakMap<EditorView, ActiveLspAttach>();

export async function attachCodeEditorLsp(opts: CodeEditorLspOpts): Promise<void> {
  // Cancel any superseded cold LSP attach on this editor view immediately so the
  // latest visible tab gets priority without waiting behind a stale attach.
  const prevAttach = activeLspAttachByView.get(opts.editorView);
  if (prevAttach) {
    activeLspAttachByView.delete(opts.editorView);
    prevAttach.cancel();
  }

  let canceled = false;
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let resolveDebounce: (() => void) | null = null;
  let markedConnecting = false;
  let connectingRoot = '';
  let connectingParentRoot = '';
  let connectingLang = '';

  const resetConnectingIfOwned = () => {
    if (!markedConnecting) return;
    markedConnecting = false;
    if (connectingRoot && getLspTransportState(connectingRoot, connectingLang) === 'connecting') {
      setLspTransportState(connectingRoot, connectingLang, 'idle');
    }
    if (connectingParentRoot && getLspTransportState(connectingParentRoot, connectingLang) === 'connecting') {
      setLspTransportState(connectingParentRoot, connectingLang, 'idle');
    }
  };

  const handle: ActiveLspAttach = {
    cancel: () => {
      canceled = true;
      if (debounceTimer !== null) {
        clearTimeout(debounceTimer);
        debounceTimer = null;
      }
      if (resolveDebounce) {
        const done = resolveDebounce;
        resolveDebounce = null;
        done();
      }
      resetConnectingIfOwned();
    },
  };
  activeLspAttachByView.set(opts.editorView, handle);

  const isStillCurrent = (): boolean => !canceled && opts.isCurrent();

  const eslintComp = new Compartment();
  /** The file's own language server extensions, then ESLint's (filled in once it attaches). */
  const withEslint = (exts: Extension, absFile: string): Extension[] => {
    void attachEslint({ ...opts, isCurrent: isStillCurrent }, absFile, eslintComp);
    return [exts, eslintComp.of([])];
  };
  try {
    const target = resolveLspTarget(opts);
    if (!target) return;
    const { resolvedRoot, absFile, lspLang, serverLang, isBuiltIn } = target;
    if (!shouldAttachIdeLsp(opts.filePath, lspLang, opts.rootPath)) {
      // A plugin server (Kotlin, …) is known only from the daemon's capability list.
      if (opts.connId || !auth.isRoot) return;
      const caps = await getLspCapabilities(false);
      if (!isStillCurrent()) return;
      if (!caps?.servers.some((s) => s.lang === serverLang && s.available)) return;
      registerIdeLspPluginLanguage(serverLang);
      if (!shouldAttachIdeLsp(opts.filePath, lspLang, opts.rootPath)) return;
    }
    if (!opts.connId) {
      // The daemon serves a local pooled language server to root only (403 otherwise).
      if (!auth.isRoot) return;
      // Built-in LSP_CODE_LANGUAGES dial /ws/lsp directly (skipping the /lsp/capabilities
      // HTTP preflight roundtrip); close/unavailable is handled cleanly by the transport.
      if (!isBuiltIn) {
        let caps = await getLspCapabilities(false);
        if (!isStillCurrent()) return;
        if (opts.ideMode && caps && !caps.servers.some((s) => s.lang === serverLang && s.available)) {
          caps = await getLspCapabilities(true);
          if (!isStillCurrent()) return;
        }
        if (!caps?.servers.some((s) => s.lang === serverLang && s.available)) {
          if (eslintLanguageId(absFile) && isStillCurrent()) opts.editorView.dispatch({ effects: opts.lspCompartment.reconfigure(withEslint([], absFile)) });
          return;
        }
      }
    }
    if (!isStillCurrent()) return;

    // Mark connecting immediately so cm-ide-semantic suppresses its t=10ms HTTP diagnostics
    // fallback while chunks load and the WS dials.
    if (getLspTransportState(resolvedRoot, serverLang) === 'idle') {
      setLspTransportState(resolvedRoot, serverLang, 'connecting');
      connectingRoot = resolvedRoot;
      connectingLang = serverLang;
      if (opts.rootPath && opts.rootPath !== resolvedRoot && getLspTransportState(opts.rootPath, serverLang) === 'idle') {
        setLspTransportState(opts.rootPath, serverLang, 'connecting');
        connectingParentRoot = opts.rootPath;
      }
      markedConnecting = true;
    }

    const pooled = pooledOptions(opts, target);
    const rootUri = pathToFileUri(resolvedRoot);
    const documentUri = absFile.includes('://') ? absFile : pathToFileUri(absFile);

    // Parallelize ensureIdeMod() and @marimo-team/codemirror-languageserver chunk preload.
    const [mod] = await Promise.all([
      opts.ensureIdeMod(),
      import('@marimo-team/codemirror-languageserver').catch(() => null),
    ]);
    if (!isStillCurrent()) {
      resetConnectingIfOwned();
      return;
    }
    // Give the latest visible tab immediate priority on fresh opens or warm pools;
    // only wait a short cancellable settle window when actively superseding another
    // still-in-flight cold attach (rapid scrubbing).
    if (prevAttach && !mod.hasWarmPooledLspClient(serverLang, resolvedRoot, opts.connId, absFile)) {
      await new Promise<void>((resolve) => {
        resolveDebounce = resolve;
        debounceTimer = setTimeout(() => {
          debounceTimer = null;
          resolveDebounce = null;
          resolve();
        }, 60);
      });
      if (!isStillCurrent()) {
        resetConnectingIfOwned();
        return;
      }
    }

    try {
      const lspExtensions = await mod.buildPooledLspExtensions(pooled);
      if (!isStillCurrent()) {
        resetConnectingIfOwned();
        mod.disposePooledLspClients();
        return;
      }
      markedConnecting = false;
      opts.editorView.dispatch({ effects: opts.lspCompartment.reconfigure(withEslint(lspExtensions, absFile)) });
    } catch {
      if (!isStillCurrent()) {
        resetConnectingIfOwned();
        return;
      }
      markedConnecting = false;
      const fallbackExt = mod.createDirectLspExtension({
        wsUri: pooled.wsUri, protocols: pooled.protocols, rootUri, documentUri, filePath: absFile, languageId: lspLang,
        onLocationJump: pooled.onLocationJump, onDiagnostics: opts.onDiagnostics ?? undefined,
      });
      opts.editorView.dispatch({ effects: opts.lspCompartment.reconfigure(withEslint(fallbackExt, absFile)) });
    }
  } catch {
    if (markedConnecting && connectingRoot && getLspTransportState(connectingRoot, connectingLang) === 'connecting') {
      setLspTransportState(connectingRoot, connectingLang, 'unavailable');
    }
    if (markedConnecting && connectingParentRoot && getLspTransportState(connectingParentRoot, connectingLang) === 'connecting') {
      setLspTransportState(connectingParentRoot, connectingLang, 'unavailable');
    }
    markedConnecting = false;
    /* LSP failures are silent — editor still shows highlighted code */
  } finally {
    if (activeLspAttachByView.get(opts.editorView) === handle) {
      activeLspAttachByView.delete(opts.editorView);
    }
  }
}

export async function sendSelectionToAgentSession(
  filePath: string, language: string | undefined, startLine: number, endLine: number, text: string, current: () => boolean,
): Promise<void> {
  const snippet = `Re: ${filePath}:${startLine}-${endLine}\n\n\`\`\`${langExtOf(filePath, language)}\n${text}\n\`\`\`\n\n`;
  const { openHandoff } = await import('../openHandoff');
  openHandoff({
    title: `${filePath || 'Editor'} · ${startLine === endLine ? `Line ${startLine}` : `Lines ${startLine}–${endLine}`}`, text: snippet, current,
    scope: 'Includes the selected text and its location. Excludes the rest of the editor and other files.',
  });
}

let cachedDepsMod: typeof CmIdeDepsMod | null = null;
let cachedDepsModPromise: Promise<typeof CmIdeDepsMod> | null = null;

export function mountIdeManifestDeps(opts: {
  target: EditorView; forPath: string; ideMode: boolean; appliedPath: string;
  setAppliedPath: (p: string) => void; isCurrent: () => boolean;
  ideDepsCompartment: Compartment; root: string; connectionId?: string | null; projectFolders?: string[];
  onApplyContent: (next: string) => void;
  onOpenIntentionMenu: (line: number, dep: CmIdeDepsMod.IdeDepItem | null) => void;
  onJumpLocation: (loc: { path?: string; line: number; column: number }) => void;
  onAddAgentContext: () => void; onOpenLocalHistory: () => void; onOpenDepAnalyzer: () => void;
  onToggleBlame?: (() => void) | null;
  onDepsUpdated: (items: CmIdeDepsMod.IdeDepItem[]) => void;
}): void {
  if (!opts.ideMode || !isIdeManifestPath(opts.forPath)) {
    if (opts.appliedPath) {
      opts.setAppliedPath('');
      opts.target.dispatch({ effects: opts.ideDepsCompartment.reconfigure([]) });
      opts.onDepsUpdated([]);
    }
    return;
  }
  if (opts.appliedPath === opts.forPath) return;
  opts.setAppliedPath(opts.forPath);
  const apply = (m: typeof CmIdeDepsMod) => {
    if (!opts.isCurrent()) return;
    const ext = m.createIdeDepsExtension({
      filePath: opts.forPath, root: opts.root, connectionId: opts.connectionId, projectFolders: opts.projectFolders,
      onApplyContent: opts.onApplyContent, onOpenIntentionMenu: opts.onOpenIntentionMenu,
      onJumpLocation: opts.onJumpLocation, onAddAgentContext: opts.onAddAgentContext,
      onOpenLocalHistory: opts.onOpenLocalHistory, onOpenDepAnalyzer: opts.onOpenDepAnalyzer,
      onToggleBlame: opts.onToggleBlame, onDepsUpdated: opts.onDepsUpdated,
    });
    opts.target.dispatch({ effects: opts.ideDepsCompartment.reconfigure(ext) });
  };
  if (cachedDepsMod) apply(cachedDepsMod);
  else void (cachedDepsModPromise ??= import('./cm-ide-deps').then((m) => ((cachedDepsMod = m), m))).then(apply, () => {});
}
