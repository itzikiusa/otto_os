import { safeJsonParseResult } from '../safeJson.ts';
// ESLint beside the file's own language server: one `/ws/lsp?lang=eslint` socket per editor
// view (the daemon pools one vscode-eslint-language-server per package). The server pulls
// diagnostics (`textDocument/diagnostic`), so the client asks after each edit; problems go
// to the gutter (marked as ESLint's own, other sources kept) and to Problems (source
// `eslint`). Its fixes are command-only (`eslint.applySingleFix`, …): running one makes
// the server send `workspace/applyEdit`, which is caught here and turned into concrete
// edits, so ⌥⏎ previews and applies them like any other fix. Loaded on demand from
// cm-editor-ondemand.ts.

import { forEachDiagnostic, setDiagnostics, type Diagnostic } from '@codemirror/lint';
import type { Extension } from '@codemirror/state';
import { ViewPlugin, type EditorView, type ViewUpdate } from '@codemirror/view';
import { pathToFileUri } from '../fileUri.ts';
import { flattenWorkspaceEditTextEdits, lspToPos, parseLspWorkspaceEdit, posToLsp, type LspFileTextEdit } from './cm-ide-lsp-completion.ts';
import { IDE_LSP_DIAGNOSTICS_EVENT, noteLspStatus } from './cm-ide-lsp-reconnect.ts';
import { ESLINT_LANG, eslintLanguageId, eslintProblems, type RawEslintDiagnostic } from './cm-ide-eslint-model.ts';

export interface EslintAttachOptions {
  wsUri: string;
  protocols?: string[];
  /** The opened project's root (the trust gate's root; the daemon picks the package). */
  projectRoot: string;
  filePath: string;
}

export interface EslintQuickFix { title: string; kind: string; isPreferred: boolean; edits: LspFileTextEdit[] }

const MARK = 'cm-eslint';
const CHANGE_DEBOUNCE_MS = 250;
const REQUEST_TIMEOUT_MS = 8000;

/** `workspace/applyEdit` is sent to any one socket of a server: a fix being previewed on
 *  that server (keyed by the package root the daemon reports) waits for it here. */
const captures = new Map<string, (edit: unknown) => void>();
const clients = new WeakMap<EditorView, EslintClient>();
const byPath = new Map<string, EslintClient>();

type Rpc = { id?: number | string; method?: string; params?: Record<string, unknown>; result?: unknown; error?: unknown };

class EslintClient {
  private socket: WebSocket | null = null;
  private nextId = 1;
  private version = 1;
  private ready = false;
  private closed = false;
  private serverRoot = '';
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>();
  private changeTimer: ReturnType<typeof setTimeout> | null = null;
  private dirty = false;
  private pullSeq = 0;
  private shownSeq = 0;
  private items: RawEslintDiagnostic[] = [];
  private readonly uri: string;
  private readonly view: EditorView;
  private readonly opts: EslintAttachOptions;

  constructor(view: EditorView, opts: EslintAttachOptions) {
    this.view = view;
    this.opts = opts;
    this.uri = pathToFileUri(opts.filePath);
    noteLspStatus(opts.projectRoot, 'starting', ESLINT_LANG);
    try {
      this.socket = new WebSocket(opts.wsUri, opts.protocols);
    } catch {
      return;
    }
    this.socket.onopen = () => void this.initialize();
    this.socket.onmessage = (ev) => { if (typeof ev.data === 'string') this.onMessage(ev.data); };
    this.socket.onclose = () => {
      // Closed before any session: no server for this package, or the project isn't
      // trusted (a browser can't read the 403; the notice checks the saved environment).
      if (!this.ready && !this.closed) noteLspStatus(opts.projectRoot, 'unavailable', ESLINT_LANG, 'trust_or_unavailable');
      this.ready = false;
      for (const p of this.pending.values()) { clearTimeout(p.timer); p.reject(new Error('ESLint disconnected')); }
      this.pending.clear();
    };
  }

  private send(msg: Rpc): void {
    if (!this.closed && this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify({ jsonrpc: '2.0', ...msg }));
  }

  private request<T = unknown>(method: string, params: Record<string, unknown>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      if (this.socket?.readyState !== WebSocket.OPEN) return reject(new Error('ESLint unavailable'));
      const id = this.nextId++;
      const timer = setTimeout(() => { if (this.pending.delete(id)) reject(new Error('ESLint timed out')); }, REQUEST_TIMEOUT_MS);
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject, timer });
      this.send({ id, method, params });
    });
  }

  private async initialize(): Promise<void> {
    try {
      await this.request('initialize', {
        processId: null,
        rootUri: pathToFileUri(this.opts.projectRoot),
        capabilities: {
          workspace: { configuration: true, applyEdit: true, workspaceEdit: { documentChanges: true } },
          textDocument: {
            synchronization: { didSave: false },
            diagnostic: { dynamicRegistration: false },
            codeAction: { codeActionLiteralSupport: { codeActionKind: { valueSet: ['quickfix', 'source', 'source.fixAll', 'source.fixAll.eslint'] } } },
          },
        },
      });
    } catch {
      return;
    }
    if (this.closed) return;
    this.ready = true;
    noteLspStatus(this.opts.projectRoot, 'ready', ESLINT_LANG);
    this.send({ method: 'initialized', params: {} });
    this.send({
      method: 'textDocument/didOpen',
      params: { textDocument: { uri: this.uri, languageId: eslintLanguageId(this.opts.filePath) ?? 'javascript', version: this.version, text: this.view.state.doc.toString() } },
    });
    void this.pull();
  }

  private onMessage(text: string): void {
    let msg: Rpc;
    const parsed = safeJsonParseResult<Rpc>(text); if (!parsed.ok || !parsed.value || typeof parsed.value !== 'object') return; msg = parsed.value;
    if (msg.method === 'otto/lspAttached' && typeof msg.params?.root === 'string') {
      this.serverRoot = msg.params.root;
      return;
    }
    if (msg.method && msg.id != null) return this.onServerRequest(msg);
    if (typeof msg.id !== 'number') return;
    const p = this.pending.get(msg.id);
    if (!p) return;
    this.pending.delete(msg.id);
    clearTimeout(p.timer);
    if (msg.error) p.reject(new Error('ESLint request failed'));
    else p.resolve(msg.result);
  }

  private onServerRequest(msg: Rpc): void {
    let result: unknown = null;
    if (msg.method === 'workspace/applyEdit') {
      const take = captures.get(this.serverRoot);
      take?.(msg.params?.edit);
      // Previewed, not applied: the person applies it from ⌥⏎.
      result = { applied: false };
    } else if (msg.method === 'workspace/diagnostic/refresh') {
      void this.pull();
    } else if (msg.method?.startsWith('eslint/')) {
      result = {};
    }
    this.send({ id: msg.id, result });
  }

  /** Send the edit not yet sent now (before a code-action request reads the server's copy). */
  private flush(): void {
    if (this.changeTimer) clearTimeout(this.changeTimer);
    this.changeTimer = null;
    if (!this.dirty) return;
    this.dirty = false;
    this.version += 1;
    this.send({ method: 'textDocument/didChange', params: { textDocument: { uri: this.uri, version: this.version }, contentChanges: [{ text: this.view.state.doc.toString() }] } });
  }

  onChange(): void {
    if (!this.ready) return;
    this.dirty = true;
    if (this.changeTimer) clearTimeout(this.changeTimer);
    this.changeTimer = setTimeout(() => {
      this.flush();
      void this.pull();
    }, CHANGE_DEBOUNCE_MS);
  }

  private async pull(): Promise<void> {
    if (!this.ready) return;
    const seq = ++this.pullSeq;
    const doc = this.view.state.doc;
    let report: { kind?: string; items?: RawEslintDiagnostic[] } | null;
    try {
      report = await this.request<{ kind?: string; items?: RawEslintDiagnostic[] } | null>('textDocument/diagnostic', { textDocument: { uri: this.uri } });
    } catch {
      return;
    }
    // A newer pull, an edit since, or a closed editor: this report no longer matches.
    if (seq !== this.pullSeq || this.closed || this.view.state.doc !== doc || report?.kind !== 'full') return;
    this.shownSeq = seq;
    this.items = report.items ?? [];
    const mine: Diagnostic[] = this.items.map((d) => {
      const from = lspToPos(doc, d.range.start);
      return {
        from,
        to: Math.max(from, lspToPos(doc, d.range.end)),
        severity: d.severity === 1 ? 'error' : d.severity === 2 ? 'warning' : 'info',
        message: d.message,
        source: d.code != null ? `eslint(${d.code})` : 'eslint',
        markClass: MARK,
      };
    });
    const others: Diagnostic[] = [];
    forEachDiagnostic(this.view.state, (d, from, to) => { if (!d.markClass?.split(' ').includes(MARK)) others.push({ ...d, from, to }); });
    this.view.dispatch(setDiagnostics(this.view.state, [...others, ...mine]));
    this.publish(this.items);
  }

  private publish(items: RawEslintDiagnostic[]): void {
    window.dispatchEvent(new CustomEvent(IDE_LSP_DIAGNOSTICS_EVENT, { detail: { path: this.opts.filePath, diagnostics: eslintProblems(this.opts.filePath, items), source: ESLINT_LANG } }));
  }

  /** Run a command-only fix and catch the edit the server would apply. */
  private async previewCommand(command: { command: string; arguments?: unknown[] }): Promise<LspFileTextEdit[]> {
    const root = this.serverRoot;
    while (captures.has(root)) await new Promise((r) => setTimeout(r, 20));
    let edit: unknown = null;
    captures.set(root, (e) => { edit = e; });
    try {
      await this.request('workspace/executeCommand', command);
    } catch {
      /* the edit, if any, came first */
    } finally {
      captures.delete(root);
    }
    const plan = parseLspWorkspaceEdit(edit);
    if (plan.error || plan.operations.some((op) => op.kind !== 'edit')) return [];
    return flattenWorkspaceEditTextEdits(plan);
  }

  /** ESLint's fixes for 1-based `line`: each rule's fix and suggestions, "disable" comments
   *  and the server's own "Fix all auto-fixable problems". */
  async quickFixes(line: number): Promise<EslintQuickFix[]> {
    if (!this.ready) return [];
    this.flush();
    const doc = this.view.state.doc;
    if (line < 1 || line > doc.lines) return [];
    const onLine = this.items.filter((d) => d.range.start.line <= line - 1 && d.range.end.line >= line - 1);
    if (!onLine.length) return [];
    const ln = doc.line(line);
    const range = { start: posToLsp(doc, ln.from), end: posToLsp(doc, ln.to) };
    let actions: Array<{ title: string; kind?: string; isPreferred?: boolean; command?: { command: string; arguments?: unknown[] } }>;
    try {
      actions = (await this.request<typeof actions | null>('textDocument/codeAction', { textDocument: { uri: this.uri }, range, context: { diagnostics: onLine, only: ['quickfix'] } })) ?? [];
    } catch {
      return [];
    }
    const out: EslintQuickFix[] = [];
    for (const a of actions) {
      if (!a.command || a.command.command === 'eslint.openRuleDoc') continue;
      const edits = await this.previewCommand(a.command);
      if (edits.length) out.push({ title: `ESLint: ${a.title}`, kind: 'quickfix', isPreferred: Boolean(a.isPreferred), edits });
    }
    return out;
  }

  /** The edits of `source.fixAll.eslint` for the whole file (null when nothing is fixable). */
  async fixAll(): Promise<LspFileTextEdit[] | null> {
    if (!this.ready) return null;
    this.flush();
    const doc = this.view.state.doc;
    try {
      const actions = (await this.request<Array<{ edit?: unknown }> | null>('textDocument/codeAction', {
        textDocument: { uri: this.uri },
        range: { start: { line: 0, character: 0 }, end: posToLsp(doc, doc.length) },
        context: { diagnostics: [], only: ['source.fixAll.eslint'] },
      })) ?? [];
      const edits: LspFileTextEdit[] = [];
      for (const a of actions) {
        const plan = parseLspWorkspaceEdit(a.edit);
        if (plan.error || plan.operations.some((op) => op.kind !== 'edit')) return null;
        edits.push(...flattenWorkspaceEditTextEdits(plan));
      }
      return edits.length ? edits : null;
    } catch {
      return null;
    }
  }

  destroy(): void {
    // Closed with an edit ESLint never answered: its problems no longer match the file.
    if (this.ready && (this.dirty || this.shownSeq !== this.pullSeq)) this.publish([]);
    if (this.changeTimer) clearTimeout(this.changeTimer);
    if (this.ready) this.send({ method: 'textDocument/didClose', params: { textDocument: { uri: this.uri } } });
    this.closed = true;
    this.ready = false;
    try { this.socket?.close(1000, 'idle'); } catch { /* ignore */ }
    this.socket = null;
  }
}

export function createEslintExtension(opts: EslintAttachOptions): Extension {
  return ViewPlugin.fromClass(class {
    private readonly client: EslintClient;
    constructor(view: EditorView) {
      this.client = new EslintClient(view, opts);
      clients.set(view, this.client);
      byPath.set(opts.filePath, this.client);
    }
    update(u: ViewUpdate) {
      if (u.docChanged) this.client.onChange();
    }
    destroy() {
      this.client.destroy();
      if (byPath.get(opts.filePath) === this.client) byPath.delete(opts.filePath);
    }
  });
}

/** ESLint's fixes at 1-based `line` of `view` (none when no ESLint server serves it). */
export function eslintQuickFixes(view: EditorView, line: number): Promise<EslintQuickFix[]> {
  return clients.get(view)?.quickFixes(line) ?? Promise.resolve([]);
}

/** "Fix ESLint problems on save": the fix-all edits of the open editor of `path`, or null. */
export function eslintFixAllEdits(path: string): Promise<LspFileTextEdit[] | null> {
  return byPath.get(path)?.fixAll() ?? Promise.resolve(null);
}
