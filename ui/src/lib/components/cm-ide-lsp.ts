// Pooled CodeMirror 6 LSP Client + GoLand Cmd-Hover Dive-In (Definition & Implementation),
// Signature Help, Dot-Triggered Auto-Imports (`additionalTextEdits`), `semanticTokens/full`,
// and Direct JSON-RPC WS Fallback.

import { canonicalModuleRootByDir, parentDirOf, recordCanonicalModuleRoot } from './cm-ide-module-roots.ts';
import { EditorView, ViewPlugin, type ViewUpdate } from '@codemirror/view';
import { linter } from '@codemirror/lint';
import { marimoExtensions, type MarimoMod } from './cm-ide-marimo.ts';
import type { Extension } from '@codemirror/state';
import type { IdeDiagnostic } from '../api/types';
import { pathToFileUri } from '../fileUri.ts';
import { getPooledRpc, indexProgress, LspIndexProgress, lookupNavigation, queryPluginLocations } from './cm-ide-lsp-navigation.ts';
import {
  clearLiveLspDiagnostics,
  hasLiveLspDiagnosticsForFile,
  isSecretIdePath,
  markLiveLspDiagnostics,
} from './cm-ide-drafts.ts';
import {
  buildLspCompletionChangeSpec,
  buildLspInitializationOptions,
  createIdeLspCompletionExtension,
  createLspSemanticTokensExtension,
  decodeLspSemanticTokens,
  dedupeLspDiagnostics,
  dedupeLspJsonRpcMessage,
  DEFAULT_LSP_TOKEN_MODIFIERS,
  DEFAULT_LSP_TOKEN_TYPES,
  detectLspCompletionTrigger,
  extractGoBuildTagsFromSource,
  IDLE_CLOSE_MS,
  isPosInCommentOrString,
  LSP_CODE_LANGUAGES,
  lspDiagnosticDedupeKey,
  lspDocumentLanguageIdFor,
  MAX_POOLED_LSP_CLIENTS,
  normalizeIdeLspLanguage,
  posToLsp,
  resolveIdeLspModuleRoot,
  rewriteGoBuildTagDiagnostic,
  shouldAttachIdeLsp,
  toAbsoluteIdeFilePath,
  workspaceEditToTextEdits,
  type LspFileTextEdit,
  type LspPos,
  type LspRange,
  type RawLspCompletionItem,
  type RawLspDiagnosticLike,
  type RawLspTextEdit,
} from './cm-ide-lsp-completion.ts';
import {
  createDirectLspExtension as createDirectLspExtensionCore,
  type DirectLspOptions,
} from './cm-ide-lsp-direct.ts';
import {
  createCmdHoverDiveExtension,
  lspTooltipTheme,
  lspUriToPath,
  pathBasename,
  registerDiveLocationLookup,
  requestIdeDiveAtPos,
  tokenSpanAtPos,
  type IdeDiveCallbacks,
  type IdeLspJumpTarget,
} from './cm-ide-lsp-dive.ts';
import { appLive } from '../live.ts';
import { clearLspClientVersions, clearLspDocumentVersion, getTrackedLspDocumentVersion, trackLspDocumentVersion } from './cm-ide-lsp-workspace-edit.ts';
export { getTrackedLspDocumentVersion as pooledLspDocumentVersionFor };
import { answerLspApplyEdit } from './cm-ide-lsp-actions.ts';
import { clearLspTransportStates, closeTransportSilently, setLspTransportState, setLspTransportStates } from './cm-ide-lsp-transport.ts';
import { createLspInlayExtension } from './cm-ide-lsp-inlay.ts';
import { jenkinsLspSettings, onJenkinsLspSettings } from './cm-ide-lsp-jenkins.ts';
import { cancelLspReconnects, IDE_LSP_DIAGNOSTICS_EVENT, isLspReconnecting, lspCooldownKey, lspHandshakeFailureReason, noteLspDaemonShutdown, noteLspSessionReady, noteLspSocketClosed, noteLspStatus } from './cm-ide-lsp-reconnect.ts';

export {
  buildLspCompletionChangeSpec,
  buildLspInitializationOptions,
  clearLiveLspDiagnostics,
  createCmdHoverDiveExtension,
  decodeLspSemanticTokens,
  dedupeLspDiagnostics,
  dedupeLspJsonRpcMessage,
  DEFAULT_LSP_TOKEN_MODIFIERS,
  DEFAULT_LSP_TOKEN_TYPES,
  detectLspCompletionTrigger,
  extractGoBuildTagsFromSource,
  hasLiveLspDiagnosticsForFile,
  IDLE_CLOSE_MS,
  isPosInCommentOrString,
  LSP_CODE_LANGUAGES,
  lspDiagnosticDedupeKey,
  lspUriToPath,
  markLiveLspDiagnostics,
  MAX_POOLED_LSP_CLIENTS,
  normalizeIdeLspLanguage,
  requestIdeDiveAtPos,
  resolveIdeLspModuleRoot,
  rewriteGoBuildTagDiagnostic,
  shouldAttachIdeLsp,
  toAbsoluteIdeFilePath,
  tokenSpanAtPos,
  type IdeDiveCallbacks,
  type IdeLspJumpTarget,
  type LspPos,
  type LspRange,
  type RawLspCompletionItem,
  type RawLspDiagnosticLike,
  type RawLspTextEdit,
};

// ── Pooled LanguageServerClient Registry (Refcounted + <=3 LRU Cap) ──────────


interface PooledClientEntry {
  key: string;
  aliasKeys: Set<string>;
  rootPath: string;
  client: InstanceType<MarimoMod['LanguageServerClient']>;
  transport: InstanceType<MarimoMod['WebSocketTransport']>;
  offTransportClose: (() => void) | null;
  evictFn: () => void;
  diagListeners: Map<string, Set<(diags: IdeDiagnostic[]) => void>>;
  /** Live views per document URI; the first one owns document sync (`didChange`). */
  openViews: Map<string, EditorView[]>;
  /** URIs whose `didOpen` has been sent to the pooled server (including suppressed-close open tabs). */
  openedUris: Set<string>;
  /** Last text sent in `didOpen` per URI so switching back to a kept-open tab skips redundant `didOpen`. */
  lastOpenedText: Map<string, string>;
  /** Waiters unblocked as soon as `didOpen` completes for a URI. */
  didOpenWaiters: Map<string, Set<() => void>>;
  /** Listeners notified immediately when `$/progress` ends or `language/status` becomes ready. */
  progressIdleListeners: Set<() => void>;
  /** Listeners notified when the server sends `workspace/semanticTokens/refresh`. */
  semanticRefreshListeners: Set<() => void>;
  refCount: number;
  closeTimer: ReturnType<typeof setTimeout> | null;
  disposed: boolean;
}

const MODULE_SCOPED_LSP_LANGS = new Set(['go', 'rust', 'zig', 'cpp', 'csharp', 'fsharp', 'java', 'kotlin', 'python', 'svelte', 'vue', 'angular']);

let marimoPromise: Promise<MarimoMod> | null = null;
let marimoCache: MarimoMod | null = null;
const clientPool = new Map<string, PooledClientEntry>();
const unavailableLangUntil = new Map<string, number>();
/** URIs of tabs currently open in the IDE tab bar: switching away does not send `didClose`. */
const ideOpenTabUris = new Set<string>();

/** Keep `ideOpenTabUris` in sync with the IDE's open tab list so tab switches skip `didClose`. */
export function setIdeOpenTabPaths(rootPath: string, paths: readonly string[]): void {
  ideOpenTabUris.clear();
  if (!rootPath) return;
  for (let i = 0; i < paths.length; i++) {
    const abs = toAbsoluteIdeFilePath(rootPath, paths[i]);
    if (abs) ideOpenTabUris.add(paths[i].includes('://') ? paths[i] : pathToFileUri(abs));
  }
}

/** Explicitly close a document on any live pooled client when its IDE tab is actually closed. */
export function notifyIdeTabClosed(rootPath: string, filePath: string): void {
  const abs = toAbsoluteIdeFilePath(rootPath, filePath);
  if (!abs) return;
  const uri = filePath.includes('://') ? filePath : pathToFileUri(abs);
  ideOpenTabUris.delete(uri);
  for (const entry of new Set(clientPool.values())) {
    if (entry.disposed) continue;
    if (entry.openedUris.delete(uri)) {
      entry.lastOpenedText.delete(uri);
      clearLspDocumentVersion(entry.client, uri);
      const notify = (entry.client as unknown as { notify: (m: string, p: unknown) => Promise<void> }).notify;
      void notify.call(entry.client, 'textDocument/didClose', { textDocument: { uri } });
    }
  }
}

/** Preload `@marimo-team/codemirror-languageserver` chunk concurrently with file fetch. */
export function preloadMarimo(): Promise<MarimoMod> {
  return loadMarimo();
}
function resolvePoolKeyForFile(
  serverLang: string,
  connId: string | null | undefined,
  resolvedRoot: string,
  filePath?: string | null,
): string {
  const connKey = connId ?? 'local';
  const normRoot = resolvedRoot.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  if (!filePath || !MODULE_SCOPED_LSP_LANGS.has(serverLang)) {
    return `${serverLang}::${connKey}::${normRoot}`;
  }
  const absFile = toAbsoluteIdeFilePath(normRoot, filePath);
  // A file outside the root (a dependency reached by ⌘B) rides the workspace's client:
  // the daemon serves it from the workspace server too.
  if (!absFile || !absFile.startsWith(`${normRoot}/`)) return `${serverLang}::${connKey}::${normRoot}`;
  const fileDir = parentDirOf(absFile);
  let probe = fileDir;
  for (let depth = 0; depth < 32; depth++) {
    const knownCanon = canonicalModuleRootByDir.get(`${serverLang}::${connKey}::${probe}`);
    if (knownCanon) return `${serverLang}::${connKey}::${knownCanon}`;
    if (probe === normRoot || !probe.startsWith(`${normRoot}/`)) break;
    const next = parentDirOf(probe);
    if (next === probe) break;
    probe = next;
  }
  if (fileDir === normRoot) return `${serverLang}::${connKey}::${normRoot}`;
  return `${serverLang}::${connKey}::dir:${fileDir}`;
}

function loadMarimo(): Promise<MarimoMod> {
  if (marimoCache) return Promise.resolve(marimoCache);
  return (marimoPromise ??= import('@marimo-team/codemirror-languageserver').then((m) => ((marimoCache = m), m)));
}

function disposePooledEntry(entry: PooledClientEntry): void {
  if (entry.disposed) return;
  entry.disposed = true;
  indexProgress.get(entry.client)?.close();
  if (entry.closeTimer !== null) {
    clearTimeout(entry.closeTimer);
    entry.closeTimer = null;
  }
  if (clientPool.get(entry.key) === entry) clientPool.delete(entry.key);
  for (const ak of entry.aliasKeys) {
    if (clientPool.get(ak) === entry) clientPool.delete(ak);
  }
  entry.aliasKeys.clear();
  clearLiveLspDiagnostics(entry.rootPath);
  entry.diagListeners.clear();
  entry.openViews.clear();
  entry.openedUris.clear();
  entry.lastOpenedText.clear();
  clearLspClientVersions(entry.client);
  for (const waiters of entry.didOpenWaiters.values()) {
    for (const resolve of waiters) resolve();
  }
  entry.didOpenWaiters.clear();
  entry.progressIdleListeners.clear();
  entry.semanticRefreshListeners.clear();
  try { entry.offTransportClose?.(); } catch { /* ignore */ }
  entry.offTransportClose = null;
  try { (entry.client as unknown as { close?: () => void }).close?.(); } catch { /* ignore */ }
  closeTransportSilently(entry.transport);
}

function scheduleIdleDispose(entry: PooledClientEntry, delayMs = IDLE_CLOSE_MS): void {
  if (entry.disposed) return;
  if (entry.closeTimer !== null) clearTimeout(entry.closeTimer);
  entry.closeTimer = setTimeout(() => {
    entry.closeTimer = null;
    if (entry.refCount <= 0) disposePooledEntry(entry);
  }, delayMs);
}

/** The first editor a live pooled client syncs for `documentUri` (code actions read its selection). */
export function pooledLspViewFor(documentUri: string): EditorView | null {
  for (const entry of new Set(clientPool.values())) {
    const view = entry.disposed ? undefined : entry.openViews.get(documentUri)?.[0];
    if (view) return view;
  }
  return null;
}

/** True when a live pooled client already exists for `(lang, connId, resolvedRoot, filePath)`. */
export function hasWarmPooledLspClient(
  languageId: string,
  resolvedRoot: string,
  connId?: string | null,
  filePath?: string | null,
): boolean {
  const serverLang = normalizeIdeLspLanguage(languageId) ?? languageId;
  const key = resolvePoolKeyForFile(serverLang, connId, resolvedRoot, filePath);
  const entry = clientPool.get(key) ?? clientPool.get(`${serverLang}::${connId ?? 'local'}::${resolvedRoot}`);
  return Boolean(entry && !entry.disposed);
}

/** Deterministically close pooled LSP WebSocket clients (e.g. on project switch, build-tag change, or closing tabs). */
export function disposePooledLspClients(opts?: {
  rootPath?: string;
  forceAll?: boolean;
  exceptKey?: string;
}): void {
  const normFilter = opts?.rootPath ? opts.rootPath.replace(/\\/g, '/').replace(/\/+$/, '') : '';
  // Everything torn down (project switch, IDE closed): no reattach is wanted any more.
  if (!normFilter && opts?.forceAll) {
    cancelLspReconnects();
    clearLspTransportStates();
  }
  if (normFilter && opts?.forceAll) {
    clearLspTransportStates(normFilter);
    for (const [dirKey, canon] of [...canonicalModuleRootByDir.entries()]) {
      if (canon === normFilter || canon.startsWith(`${normFilter}/`) || dirKey.endsWith(`::${normFilter}`) || dirKey.includes(`::${normFilter}/`)) {
        canonicalModuleRootByDir.delete(dirKey);
      }
    }
    // An explicit reattach (environment saved, project trusted): the "unavailable" cooldown
    // of a server refused a moment ago must not swallow it.
    for (const k of [...unavailableLangUntil.keys()]) {
      if (k.endsWith(`::${normFilter}`) || k.includes(`::${normFilter}/`)) unavailableLangUntil.delete(k);
    }
  }
  const uniqueEntries = new Set<PooledClientEntry>(clientPool.values());
  for (const entry of uniqueEntries) {
    if (opts?.exceptKey && entry.key === opts.exceptKey) continue;
    if (normFilter) {
      const entryRoot = entry.rootPath.replace(/\\/g, '/').replace(/\/+$/, '');
      if (entryRoot !== normFilter && !entryRoot.startsWith(`${normFilter}/`)) continue;
    }
    if (opts?.forceAll || entry.refCount <= 0) disposePooledEntry(entry);
  }
}

export interface AttachPooledLspOptions {
  wsUri: string;
  protocols?: string[];
  rootPath: string;
  projectFolders?: readonly string[];
  connId?: string | null;
  filePath: string;
  languageId: string;
  onLocationJump: (uri: string, line: number, column: number) => void;
  onDiagnostics?: ((diags: IdeDiagnostic[]) => void) | null;
}

function acquirePooledClient(mod: MarimoMod, opts: AttachPooledLspOptions, resolvedRoot: string): PooledClientEntry {
  const serverLang = normalizeIdeLspLanguage(opts.languageId) ?? opts.languageId;
  const connKey = opts.connId ?? 'local';
  const absFile = toAbsoluteIdeFilePath(resolvedRoot, opts.filePath) || opts.filePath;
  const fileDir = absFile ? parentDirOf(absFile) : resolvedRoot;
  const key = resolvePoolKeyForFile(serverLang, opts.connId, resolvedRoot, absFile);
  const existing = clientPool.get(key);
  if (existing && !existing.disposed) {
    clientPool.delete(key);
    clientPool.set(key, existing);
    if (existing.closeTimer !== null) {
      clearTimeout(existing.closeTimer);
      existing.closeTimer = null;
    }
    return existing;
  }

  const distinctPooled = () => new Set(clientPool.values());
  while (distinctPooled().size >= MAX_POOLED_LSP_CLIENTS) {
    let victim: PooledClientEntry | undefined;
    for (const candidate of distinctPooled()) {
      if (candidate.refCount <= 0) {
        victim = candidate;
        break;
      }
    }
    victim ??= distinctPooled().values().next().value;
    if (!victim) break;
    disposePooledEntry(victim);
  }

  const rootUri = pathToFileUri(resolvedRoot);
  const langProbeKey = lspCooldownKey(serverLang, opts.connId, resolvedRoot);
  const openViews = new Map<string, EditorView[]>();
  const transport = new mod.WebSocketTransport(opts.wsUri, opts.protocols);
  const origOnMessage = transport.onMessage.bind(transport);
  transport.onMessage = (handler) =>
    origOnMessage((msg) =>
      handler(
        dedupeLspJsonRpcMessage(msg, (uri) => {
          const v = openViews.get(uri)?.[0];
          return v ? v.state.sliceDoc(0, Math.min(v.state.doc.length, 4096)) : null;
        }),
      ),
    );
  const diagListeners = new Map<string, Set<(diags: IdeDiagnostic[]) => void>>();
  const openedUris = new Set<string>();
  const lastOpenedText = new Map<string, string>();
  const didOpenWaiters = new Map<string, Set<() => void>>();
  const progressIdleListeners = new Set<() => void>();
  const semanticRefreshListeners = new Set<() => void>();
  const resolveDidOpenWaiters = (uri: string) => {
    openedUris.add(uri);
    const set = didOpenWaiters.get(uri);
    if (!set) return;
    didOpenWaiters.delete(uri);
    for (const fn of set) fn();
  };

  let onHandshakeAborted: (() => void) | null = null;
  class PooledLanguageServerClient extends mod.LanguageServerClient {
    override async initialize(): Promise<void> {
      try {
        await super.initialize();
        unavailableLangUntil.delete(langProbeKey);
        if (this.ready && serverLang === 'jenkinsfile') void this.notify('workspace/didChangeConfiguration', { settings: jenkinsLspSettings() });
        if (this.ready) { setLspTransportStates([resolvedRoot, opts.rootPath], serverLang, 'ready'); noteLspSessionReady(resolvedRoot); noteLspStatus(resolvedRoot, 'ready', serverLang); }
      } catch {
        const self = this as unknown as { isClosed?: boolean }; self.isClosed = true; this.ready = false; onHandshakeAborted?.();
      }
    }

    override textDocumentDidOpen(
      params: Parameters<InstanceType<MarimoMod['LanguageServerClient']>['textDocumentDidOpen']>[0],
    ): Promise<boolean> {
      const self = this as unknown as { isClosed?: boolean; documentOpenCounts?: Map<string, number> };
      if (self.isClosed || !this.ready) return Promise.resolve(false);
      const uri = params.textDocument.uri;
      const text = params.textDocument.text;
      // When switching back to a tab whose `didClose` was suppressed because the tab stayed open,
      // skip re-sending an identical `didOpen` so gopls/LSP never reloads the file.
      if (openedUris.has(uri) && lastOpenedText.get(uri) === text) {
        const prev = self.documentOpenCounts?.get(uri) ?? 0;
        self.documentOpenCounts?.set(uri, prev + 1);
        resolveDidOpenWaiters(uri);
        return Promise.resolve(false);
      }
      lastOpenedText.set(uri, text);
      if (typeof params.textDocument.version === 'number') trackLspDocumentVersion(this, uri, params.textDocument.version);
      return super.textDocumentDidOpen(params).then((sent) => {
        resolveDidOpenWaiters(uri);
        return sent;
      }).catch(() => {
        resolveDidOpenWaiters(uri);
        return false;
      });
    }

    // The lint tooltip lists these as the diagnostic's fixes: refactors ("Move to a new
    // file", "Inline variable") are not fixes.
    override async textDocumentCodeAction(
      params: Parameters<InstanceType<MarimoMod['LanguageServerClient']>['textDocumentCodeAction']>[0],
    ): ReturnType<InstanceType<MarimoMod['LanguageServerClient']>['textDocumentCodeAction']> {
      const res = await super.textDocumentCodeAction(params.context.only ? params : { ...params, context: { ...params.context, only: ['quickfix'] } });
      return res && res.filter((a) => !('kind' in a) || !a.kind || a.kind.startsWith('quickfix'));
    }

    override notify(method: string, params: unknown): Promise<void> {
      const self = this as unknown as { isClosed?: boolean };
      if (self.isClosed) return Promise.resolve();
      if (method === 'textDocument/didClose') {
        const uri = (params as { textDocument?: { uri?: string } } | null)?.textDocument?.uri;
        if (uri && ideOpenTabUris.has(uri)) {
          // Tab is still open in the IDE tab bar: keep it open in the LSP server.
          return Promise.resolve();
        }
        if (uri) { openedUris.delete(uri); lastOpenedText.delete(uri); clearLspDocumentVersion(this, uri); }
      } else if (method === 'textDocument/didChange') {
        const td = (params as { textDocument?: { uri?: string; version?: number } } | null)?.textDocument;
        if (td?.uri) { lastOpenedText.delete(td.uri); if (typeof td.version === 'number') trackLspDocumentVersion(this, td.uri, td.version); }
      }
      return super.notify(method as never, params as never).catch(() => {});
    }

    override close(): void {
      // Detach only this browser WebSocket multiplexer client; never send LSP
      // `shutdown`/`exit` to the shared daemon LspPool server.
      const self = this as unknown as {
        isClosed?: boolean;
        notificationListeners?: Set<unknown>;
        serverRequestHandlers?: Map<unknown, unknown>;
        dynamicCapabilities?: Map<unknown, unknown>;
        documentOpenCounts?: Map<unknown, unknown>;
        client?: { close?: () => void };
      };
      if (self.isClosed) return;
      self.isClosed = true;
      this.ready = false;
      self.notificationListeners?.clear();
      self.serverRequestHandlers?.clear();
      self.dynamicCapabilities?.clear();
      self.documentOpenCounts?.clear();
      self.client?.close?.();
    }
  }

  const client = new PooledLanguageServerClient({
    rootUri,
    workspaceFolders: [{ name: pathBasename(resolvedRoot) || 'workspace', uri: rootUri }],
    transport,
    initializationOptions: buildLspInitializationOptions(serverLang),
    capabilities: (defaults) => ({
      ...defaults,
      window: { ...defaults?.window, workDoneProgress: true },
      // rust-analyzer makes its usage lenses only for a client that can show references.
      experimental: { ...defaults?.experimental, commands: { commands: ['rust-analyzer.showReferences'] } },
      // A command-only code action's edit comes back as `workspace/applyEdit` (ordered create/edit/rename; abort on failure).
      workspace: {
        ...defaults?.workspace,
        inlayHint: { refreshSupport: true },
        codeLens: { refreshSupport: true },
        semanticTokens: { refreshSupport: true },
        applyEdit: true,
        workspaceEdit: { documentChanges: true, resourceOperations: ['create', 'rename'], failureHandling: 'abort' },
      },
      textDocument: {
        ...defaults?.textDocument,
        synchronization: {
          dynamicRegistration: false,
          willSave: false,
          willSaveWaitUntil: false,
          didSave: true,
        },
        // The daemon handles dynamic registrations inside the shared server pool.
        // Ask for navigation capabilities in the initialize response each editor receives.
        definition: { dynamicRegistration: false, linkSupport: true },
        typeDefinition: { dynamicRegistration: false, linkSupport: true },
        implementation: { dynamicRegistration: false, linkSupport: true },
        inlayHint: { dynamicRegistration: false },
        codeLens: { dynamicRegistration: false },
        callHierarchy: { dynamicRegistration: false },
        typeHierarchy: { dynamicRegistration: false },
        // Static, so jdtls announces code actions (and `resolveProvider`) in its initialize answer.
        codeAction: { ...defaults?.textDocument?.codeAction, dynamicRegistration: false, dataSupport: true, isPreferredSupport: true },
        semanticTokens: {
          dynamicRegistration: false,
          requests: { range: true, full: { delta: true } },
          tokenTypes: [...DEFAULT_LSP_TOKEN_TYPES],
          tokenModifiers: [...DEFAULT_LSP_TOKEN_MODIFIERS],
          formats: ['relative'],
        },
        completion: {
          ...defaults?.textDocument?.completion,
          contextSupport: true,
          completionItem: {
            ...defaults?.textDocument?.completion?.completionItem,
            snippetSupport: true,
            additionalTextEditsSupport: true,
            resolveSupport: { properties: ['documentation', 'detail', 'additionalTextEdits'] },
          },
        },
      },
    }),
  });

  client.onRequest('workspace/applyEdit', answerLspApplyEdit);
  client.onRequest('workspace/semanticTokens/refresh', () => {
    for (const cb of semanticRefreshListeners) cb();
    return null;
  });

  const entry: PooledClientEntry = {
    key,
    aliasKeys: new Set<string>(),
    rootPath: resolvedRoot,
    client,
    transport,
    offTransportClose: null,
    evictFn: () => {},
    diagListeners,
    openViews,
    openedUris,
    lastOpenedText,
    didOpenWaiters,
    progressIdleListeners,
    semanticRefreshListeners,
    refCount: 0,
    closeTimer: null,
    disposed: false,
  };
  entry.evictFn = () => disposePooledEntry(entry);
  // The Jenkinsfile server reads the catalogue of the controller the IDE's Jenkins store names.
  if (serverLang === 'jenkinsfile') {
    const off = onJenkinsLspSettings(() => {
      if (entry.disposed) off();
      else if (client.ready) void client.notify('workspace/didChangeConfiguration', { settings: jenkinsLspSettings() });
    });
  }
  // A dropped socket (any close: plain, with a reason, or after an eviction notice) evicts
  // the entry; a working session with editors attached then reattaches with backoff, and
  // a failed reattach attempt continues that sequence instead of cooling the language off.
  // `daemonShutdown` (eviction reason `shutdown`): no backoff against a daemon going
  // down; reattach once the app's own event socket is connected again.
  const onSocketGone = (handshakeFailed: boolean, daemonShutdown = false): void => {
    if (entry.disposed) return;
    const hadSession = !handshakeFailed && Boolean(client.ready) && entry.refCount > 0;
    if (!hadSession && !daemonShutdown && !isLspReconnecting(entry.rootPath)) {
      unavailableLangUntil.set(langProbeKey, Date.now() + 30_000);
      // Closed before any session (no binary: 503, or refused: 403 trust): say so instead of going silent.
      if (handshakeFailed || !client.ready) {
        noteLspStatus(entry.rootPath, 'unavailable', serverLang, lspHandshakeFailureReason(serverLang));
      }
    }
    const root = entry.rootPath;
    setLspTransportStates([root, resolvedRoot, opts.rootPath], serverLang, 'unavailable');
    entry.evictFn();
    if (daemonShutdown) noteLspDaemonShutdown(root, hadSession, (resume) => appLive.onConnection((up) => { if (up) resume(); }));
    else noteLspSocketClosed(root, hadSession);
  };
  onHandshakeAborted = () => onSocketGone(true);
  entry.offTransportClose = transport.onClose?.(() => onSocketGone(false)) ?? null;

  const indexing = new LspIndexProgress();
  indexProgress.set(client, indexing);
  client.onNotification((n) => {
    if (entry.disposed) return;
    const rawNotif = n as unknown as { method?: string; params?: Record<string, unknown> };
    const wasBusy = indexing.busy;
    indexing.update(rawNotif.method, rawNotif.params);
    const isProgressEnd =
      (rawNotif.method === '$/progress' && (rawNotif.params?.value as { kind?: string } | undefined)?.kind === 'end') ||
      (rawNotif.method === 'language/status' && (rawNotif.params?.type === 'ServiceReady' || rawNotif.params?.type === 'Started'));
    if (isProgressEnd || (wasBusy && !indexing.busy)) {
      for (const cb of entry.progressIdleListeners) cb();
    }
    // `otto/lspEvicted {reason, lang, root}` (docs/contracts/ws.md): the daemon is stopping
    // this server and closes the socket next. Treat it as that close so editors reattach
    // (`server_cap`, `build_tags_changed`, any future reason) — except `shutdown`, which
    // waits for the daemon instead of retrying against it.
    if (typeof rawNotif.method === 'string' && /^otto\/.*evict/i.test(rawNotif.method)) {
      onSocketGone(false, rawNotif.params?.reason === 'shutdown');
      return;
    }
    if (rawNotif.method === 'otto/lspAttached' && typeof rawNotif.params?.root === 'string' && rawNotif.params.root) {
      const canonRoot = rawNotif.params.root.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
      entry.rootPath = canonRoot;
      setLspTransportState(canonRoot, serverLang, client.ready ? 'ready' : 'connecting');
      recordCanonicalModuleRoot(serverLang, connKey, fileDir, canonRoot);
      const canonKey = `${serverLang}::${connKey}::${canonRoot}`;
      if (canonKey !== entry.key) { entry.aliasKeys.add(canonKey); const curCanon = clientPool.get(canonKey); if (!curCanon || curCanon.disposed) clientPool.set(canonKey, entry); }
      const rawMismatch = (rawNotif.params as { rootMismatch?: unknown }).rootMismatch;
      if (rawMismatch && typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('otto:ide-lsp-root-mismatch', { detail: { lang: serverLang, root: canonRoot, report: rawMismatch } }));
      }
      return;
    }
    if (n.method !== 'textDocument/publishDiagnostics' || !n.params?.uri) return;
    const fPath = lspUriToPath(n.params.uri);
    markLiveLspDiagnostics(entry.rootPath, fPath);
    if (resolvedRoot !== entry.rootPath) markLiveLspDiagnostics(resolvedRoot, fPath);
    if (opts.rootPath && opts.rootPath !== resolvedRoot) {
      markLiveLspDiagnostics(opts.rootPath, fPath);
    }
    const subs = diagListeners.get(n.params.uri);
    // `dedupeLspJsonRpcMessage` in `transport.onMessage` already rewrote build-tag diagnostics;
    // avoid a redundant second pass and `sliceDoc` scan unless an unrewritten entry slips through.
    let headerText: string | null | undefined = undefined;
    const mapped: IdeDiagnostic[] = (n.params.diagnostics ?? []).map((d) => {
      const rawMsg = typeof d.message === 'string' ? d.message : d.message.value;
      const alreadyRewritten = d.code === 'otto_go_build_tag';
      let isBuildTagDiag = alreadyRewritten;
      let message = rawMsg;
      if (!alreadyRewritten && d.source === 'go list') {
        if (headerText === undefined) {
          const viewForDoc = openViews.get(n.params.uri)?.[0];
          headerText = viewForDoc ? viewForDoc.state.sliceDoc(0, Math.min(viewForDoc.state.doc.length, 4096)) : null;
        }
        const rw = rewriteGoBuildTagDiagnostic(rawMsg, d.code, headerText);
        isBuildTagDiag = rw.isBuildTagDiag;
        message = rw.message;
      }
      const relatedInfo = (d as { relatedInformation?: Array<{ location?: { uri?: string } }> }).relatedInformation;
      const relatedPaths = Array.isArray(relatedInfo)
        ? Array.from(new Set(
            relatedInfo
              .map((ri) => ri?.location?.uri)
              .filter((u): u is string => typeof u === 'string' && u.length > 0)
              .map((u) => lspUriToPath(u)),
          ))
        : [];
      return {
        path: fPath,
        line: d.range.start.line + 1,
        column: d.range.start.character + 1,
        end_line: d.range.end.line + 1,
        end_column: d.range.end.character + 1,
        severity: isBuildTagDiag
          ? 'warning'
          : d.severity === 1 ? 'error' : d.severity === 2 ? 'warning' : d.severity === 4 ? 'hint' : 'info',
        message,
        source: isBuildTagDiag && d.source === 'go list' ? 'gopls (build tags)' : (d.source ?? null),
        code: isBuildTagDiag ? 'otto_go_build_tag' : (d.code != null ? String(d.code) : null),
        href: (d as { codeDescription?: { href?: string } }).codeDescription?.href ?? null,
        ...(relatedPaths.length > 0 ? { related_paths: relatedPaths, relatedPaths } : {}),
      };
    });
    // No mounted editor listens (a background tab, a split-only view, a file that isn't
    // open): the IDE still files the diagnostics under Problems.
    if (subs?.size) for (const cb of subs) cb(mapped);
    else if (typeof window !== 'undefined') window.dispatchEvent(new CustomEvent(IDE_LSP_DIAGNOSTICS_EVENT, { detail: { path: fPath, diagnostics: mapped } }));
  });

  clientPool.set(key, entry);
  scheduleIdleDispose(entry, IDLE_CLOSE_MS);
  setLspTransportStates([resolvedRoot, opts.rootPath], serverLang, 'connecting');
  noteLspStatus(resolvedRoot, 'starting', serverLang);
  return entry;
}

export async function buildPooledLspExtensions(opts: AttachPooledLspOptions): Promise<Extension[]> {
  return buildLoadedPooledLspExtensions(opts, await loadMarimo());
}

/** Use an already-loaded module on mount, without starting a cold import. */
export function initialPooledLspExtensions(opts: AttachPooledLspOptions): Extension[] | null {
  return marimoCache && buildLoadedPooledLspExtensions(opts, marimoCache);
}

function buildLoadedPooledLspExtensions(opts: AttachPooledLspOptions, mod: MarimoMod): Extension[] {
  if (!shouldAttachIdeLsp(opts.filePath, opts.languageId, opts.rootPath)) return [];
  const serverLang = normalizeIdeLspLanguage(opts.languageId) ?? opts.languageId;
  const resolvedRoot = resolveIdeLspModuleRoot(opts.rootPath, opts.filePath, opts.projectFolders);
  const langProbeKey = lspCooldownKey(serverLang, opts.connId, resolvedRoot);
  const cooldownUntil = unavailableLangUntil.get(langProbeKey) ?? 0;
  if (cooldownUntil > Date.now() && !isLspReconnecting(resolvedRoot) && !isLspReconnecting(opts.rootPath)) {
    setLspTransportStates([resolvedRoot, opts.rootPath], serverLang, 'unavailable');
    return [];
  }
  if (cooldownUntil > 0) unavailableLangUntil.delete(langProbeKey);
  const absFile = toAbsoluteIdeFilePath(resolvedRoot, opts.filePath);
  if (!absFile || isSecretIdePath(absFile)) return [];

  const pooled = acquirePooledClient(mod, opts, resolvedRoot);
  const documentUri = opts.filePath.includes('://') ? opts.filePath : pathToFileUri(absFile);

  const lifecycleCleanup = ViewPlugin.fromClass(class {
    private unsubDiag: (() => void) | null = null;
    private readonly view: EditorView;
    constructor(view: EditorView) {
      this.view = view;
      if (pooled.closeTimer !== null) {
        clearTimeout(pooled.closeTimer);
        pooled.closeTimer = null;
      }
      pooled.refCount += 1;
      const openBucket = pooled.openViews.get(documentUri); if (openBucket) openBucket.push(view); else pooled.openViews.set(documentUri, [view]);
      if (pooled.client.ready) {
        markLiveLspDiagnostics(pooled.rootPath, absFile, false);
        if (opts.rootPath && opts.rootPath !== pooled.rootPath) markLiveLspDiagnostics(opts.rootPath, absFile, false);
      } else {
        void pooled.client.initializePromise?.then(() => {
          if (!pooled.disposed && pooled.client.ready && pooled.openViews.get(documentUri)?.includes(view)) {
            markLiveLspDiagnostics(pooled.rootPath, absFile, false);
            if (opts.rootPath && opts.rootPath !== pooled.rootPath) markLiveLspDiagnostics(opts.rootPath, absFile, false);
          }
        }).catch(() => {});
      }
      if (opts.onDiagnostics) {
        const cb = opts.onDiagnostics;
        let set = pooled.diagListeners.get(documentUri);
        if (!set) {
          set = new Set();
          pooled.diagListeners.set(documentUri, set);
        }
        set.add(cb);
        this.unsubDiag = () => {
          set?.delete(cb);
          if (set && set.size === 0) pooled.diagListeners.delete(documentUri);
        };
      }
    }
    destroy() {
      const rest = (pooled.openViews.get(documentUri) ?? []).filter((v) => v !== this.view);
      if (rest.length) pooled.openViews.set(documentUri, rest);
      else { pooled.openViews.delete(documentUri); clearLiveLspDiagnostics(pooled.rootPath, absFile); }
      this.unsubDiag?.();
      this.unsubDiag = null;
      pooled.refCount = Math.max(0, pooled.refCount - 1);
      if (pooled.refCount <= 0) scheduleIdleDispose(pooled, IDLE_CLOSE_MS);
    }
  });

  const exts = marimoExtensions(mod, pooled.client, documentUri, lspDocumentLanguageIdFor(opts.languageId, opts.filePath), opts.onLocationJump);

  // Split views of one file all see every edit (the store mirrors it): only the URI's first
  // view sends `didChange`; the others render diagnostics and keep their version in step.
  const syncGate = ViewPlugin.fromClass(class {
    constructor(view: EditorView) {
      const plugin = mod.getLanguageServerPlugin(view) as unknown as { update: (u: ViewUpdate) => void; destroy: () => void; documentVersion: number } | undefined;
      if (!plugin) return;
      // marimo's destroy() dispatches: mid-update (a compartment swap) that threw and skipped didClose.
      const destroy = plugin.destroy.bind(plugin);
      plugin.destroy = () => queueMicrotask(destroy);
      const update = plugin.update.bind(plugin);
      plugin.update = (u) => {
        if (pooled.openViews.get(documentUri)?.[0] === view) update(u);
        else if (u.docChanged) plugin.documentVersion += 1;
      };
    }
  });

  const rpcRequest = (method: string, params: unknown, signal?: AbortSignal): Promise<unknown> => {
    const rpc = getPooledRpc(pooled.client) as {
      request: (m: string, p: unknown, timeout?: number, sig?: AbortSignal) => Promise<unknown>;
    } | null;
    if (!rpc) return Promise.reject(new Error('no LSP connection'));
    return rpc.request(method, params, undefined, signal);
  };

  const waitForDidOpen = (): Promise<void> => {
    if (pooled.disposed || pooled.openedUris.has(documentUri)) return Promise.resolve();
    return new Promise((resolve) => {
      let settled = false;
      const done = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        pooled.didOpenWaiters.get(documentUri)?.delete(done);
        resolve();
      };
      const timer = setTimeout(done, 1500);
      let set = pooled.didOpenWaiters.get(documentUri);
      if (!set) {
        set = new Set();
        pooled.didOpenWaiters.set(documentUri, set);
      }
      set.add(done);
    });
  };

  const onProgressIdle = (cb: () => void): (() => void) => {
    pooled.progressIdleListeners.add(cb);
    return () => { pooled.progressIdleListeners.delete(cb); };
  };

  const onSemanticRefresh = (cb: () => void): (() => void) => {
    pooled.semanticRefreshListeners.add(cb);
    return () => { pooled.semanticRefreshListeners.delete(cb); };
  };

  const completionExt = createIdeLspCompletionExtension({
    documentUri,
    languageId: opts.languageId,
    isReady: () => !pooled.disposed && Boolean(pooled.client.ready),
    requestCompletion: async (params, signal) => {
      const rpc = getPooledRpc(pooled.client) as {
        request: (m: string, p: unknown, timeout?: number, sig?: AbortSignal) => Promise<unknown>;
      } | null;
      if (rpc) {
        return (await rpc.request('textDocument/completion', params, undefined, signal)) as RawLspCompletionItem[] | { items?: RawLspCompletionItem[]; isIncomplete?: boolean } | null;
      }
      return (await pooled.client.textDocumentCompletion(params as never)) as unknown as { items?: RawLspCompletionItem[] } | null;
    },
    resolveItem: async (item) => {
      const rpc = getPooledRpc(pooled.client);
      if (!rpc) return item;
      return (await rpc.request('completionItem/resolve', item)) as RawLspCompletionItem | null;
    },
  });

  type SemCapProvider = {
    range?: boolean | Record<string, unknown>;
    full?: boolean | { delta?: boolean };
    legend?: { tokenTypes?: string[]; tokenModifiers?: string[] };
  };
  const getSemProvider = (): SemCapProvider | undefined =>
    (pooled.client as unknown as { capabilities?: { semanticTokensProvider?: SemCapProvider } }).capabilities?.semanticTokensProvider;

  const semanticExt = createLspSemanticTokensExtension({
    documentUri,
    waitForDidOpen,
    onProgressIdle,
    onServerRefresh: onSemanticRefresh,
    fetchRangeTokens: async (uri, range, signal) => {
      await pooled.client.initializePromise;
      if (pooled.disposed || !pooled.client.ready || signal?.aborted) return null;
      const semProvider = getSemProvider();
      if (!semProvider?.range) return null;
      const res = (await rpcRequest('textDocument/semanticTokens/range', {
        textDocument: { uri },
        range,
      }, signal)) as { data?: number[] } | null;
      if (!res?.data?.length) return null;
      return {
        data: res.data,
        tokenTypes: semProvider.legend?.tokenTypes,
        tokenModifiers: semProvider.legend?.tokenModifiers,
      };
    },
    fetchTokens: async (uri, reqOpts) => {
      await pooled.client.initializePromise;
      if (pooled.disposed || !pooled.client.ready || reqOpts?.signal?.aborted) return null;
      const semProvider = getSemProvider();
      if (!semProvider?.full && !semProvider?.legend) return null;
      const supportsDelta = typeof semProvider.full === 'object' && Boolean(semProvider.full?.delta);
      if (supportsDelta && reqOpts?.previousResultId) {
        try {
          const deltaRes = (await rpcRequest('textDocument/semanticTokens/full/delta', {
            textDocument: { uri },
            previousResultId: reqOpts.previousResultId,
          }, reqOpts.signal)) as { resultId?: string; data?: number[]; edits?: Array<{ start: number; deleteCount: number; data?: number[] }> } | null;
          if (deltaRes && (Array.isArray(deltaRes.data) || Array.isArray(deltaRes.edits))) {
            return {
              data: deltaRes.data,
              edits: deltaRes.edits,
              resultId: deltaRes.resultId,
              tokenTypes: semProvider.legend?.tokenTypes,
              tokenModifiers: semProvider.legend?.tokenModifiers,
            };
          }
        } catch {
          // Fall back to full tokens below if server rejects delta.
        }
      }
      const res = (await rpcRequest('textDocument/semanticTokens/full', {
        textDocument: { uri },
      }, reqOpts?.signal)) as { resultId?: string; data?: number[] } | null;
      if (!res?.data?.length) return null;
      return {
        data: res.data,
        resultId: res.resultId,
        tokenTypes: semProvider.legend?.tokenTypes,
        tokenModifiers: semProvider.legend?.tokenModifiers,
      };
    },
  });

  const inlayExt = createLspInlayExtension({
    documentUri,
    serverLang,
    client: pooled.client,
    isLive: () => !pooled.disposed,
    request: rpcRequest,
    // `notify` is protected in the typings; the pooled subclass above swallows its errors.
    notify: (method, params) => (pooled.client as unknown as { notify: (m: string, p: unknown) => Promise<void> }).notify(method, params),
    waitForDidOpen,
    onProgressIdle,
  });

  // Install the diagnostics field alongside the client. Otherwise the first
  // publishDiagnostics (even an empty list) appends it and rebuilds the view.
  return [linter(null), lspTooltipTheme, lifecycleCleanup, ...exts, syncGate, completionExt, semanticExt, inlayExt];
}

export interface PooledLspHoverResult {
  markdown: string;
  definedIn: { path: string; line: number; column?: number } | null;
}

/** Query ONLY `textDocument/hover` markdown without waiting on definition lookup (fast path for hover tooltip). */
export async function queryPooledLspHoverOnly(view: EditorView, pos: number): Promise<string | null> {
  if (!marimoCache) return null;
  const plugin = marimoCache.getLanguageServerPlugin(view);
  if (!plugin) return null;
  if (!plugin.client.ready) {
    try {
      await Promise.race([
        plugin.client.initializePromise,
        new Promise<void>((resolve) => setTimeout(resolve, 600)),
      ]);
    } catch {
      return null;
    }
  }
  if (!plugin.client.ready || !plugin.client.hasCapability('textDocument/hover')) return null;
  try {
    const res = await plugin.client.textDocumentHover({
      textDocument: { uri: plugin.documentUri },
      position: posToLsp(view.state.doc, pos),
    }).catch(() => null);
    if (!res?.contents) return null;
    const parts = Array.isArray(res.contents) ? res.contents : [res.contents];
    const text = parts
      .map((p) => (typeof p === 'string' ? p : 'value' in p && typeof p.value === 'string' ? p.value : ''))
      .filter(Boolean)
      .join('\n\n')
      .trim();
    return text || null;
  } catch {
    return null;
  }
}

/** Query ONLY the authoritative definition location for async hover footer hydration. */
export async function queryPooledLspDefinitionOnly(
  view: EditorView,
  pos: number,
): Promise<{ path: string; line: number; column?: number } | null> {
  if (!marimoCache) return null;
  const plugin = marimoCache.getLanguageServerPlugin(view);
  if (!plugin?.client.ready) return null;
  try {
    const locs = await queryPluginLocations(plugin, view, pos, 'definition').catch(() => []);
    return locs.length > 0 ? { path: locs[0].path, line: locs[0].line, column: locs[0].column } : null;
  } catch {
    return null;
  }
}

/** Query raw hover markdown + authoritative definition location from an active pooled LSP client. */
export async function queryPooledLspHover(view: EditorView, pos: number): Promise<PooledLspHoverResult | null> {
  if (!marimoCache) return null;
  const plugin = marimoCache.getLanguageServerPlugin(view);
  if (!plugin) return null;
  if (!plugin.client.ready) {
    try {
      await Promise.race([
        plugin.client.initializePromise,
        new Promise<void>((resolve) => setTimeout(resolve, 1200)),
      ]);
    } catch {
      return null;
    }
  }
  if (!plugin.client.ready) return null;
  try {
    const hoverPromise = plugin.client.hasCapability('textDocument/hover')
      ? plugin.client.textDocumentHover({
          textDocument: { uri: plugin.documentUri },
          position: posToLsp(view.state.doc, pos),
        }).catch(() => null)
      : Promise.resolve(null);
    const defPromise = queryPluginLocations(plugin, view, pos, 'definition').catch(() => []);
    const [res, locs] = await Promise.all([hoverPromise, defPromise]);
    const definedIn = locs.length > 0 ? { path: locs[0].path, line: locs[0].line, column: locs[0].column } : null;
    if (!res?.contents) {
      return definedIn ? { markdown: '', definedIn } : null;
    }
    const parts = Array.isArray(res.contents) ? res.contents : [res.contents];
    const text = parts
      .map((p) => (typeof p === 'string' ? p : 'value' in p && typeof p.value === 'string' ? p.value : ''))
      .filter(Boolean)
      .join('\n\n')
      .trim();
    if (!text && !definedIn) return null;
    return { markdown: text, definedIn };
  } catch {
    return null;
  }
}

/** Query raw hover markdown from an active pooled LSP client if available, for `cm-ide-hover.ts`. */
export async function queryPooledLspHoverMarkdown(view: EditorView, pos: number): Promise<string | null> {
  const res = await queryPooledLspHover(view, pos);
  return res?.markdown || null;
}

/** Notify the active LSP plugin on `view` that the buffer was saved (`willSave` / `didSave`). */
export function notifyLspDidSave(view: EditorView | null): void {
  if (!view || !marimoCache) return;
  const plugin = marimoCache.getLanguageServerPlugin(view);
  if (plugin) void plugin.documentDidSave().catch(() => {});
}

registerDiveLocationLookup((view, pos, mode, isCurrent, signal) =>
  lookupNavigation(marimoCache?.getLanguageServerPlugin(view), view, pos, mode, isCurrent, signal));

export type { DirectLspOptions };

export function createDirectLspExtension(opts: DirectLspOptions): Extension {
  return createDirectLspExtensionCore(opts, lspTooltipTheme);
}
