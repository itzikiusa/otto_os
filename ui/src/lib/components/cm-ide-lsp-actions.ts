// The language server's refactors and source actions for ⌥⏎ and Refactor ▸ (its quick
// fixes keep coming from queryPooledLspCodeActions). Each action yields concrete edits (its own, through `codeAction/resolve`,
// or jdtls's client-side `java.apply.workspaceEdit`) or, for a command-only action,
// runs `workspace/executeCommand`; the edit that command makes comes back as a
// server-sent `workspace/applyEdit`, answered through the sink the IDE registers.

import type { EditorView } from '@codemirror/view';
import {
  flattenWorkspaceEditTextEdits,
  parseLspWorkspaceEdit,
  posToLsp,
  workspaceEditToTextEdits,
  type LspFileTextEdit,
  type LspRange,
  type ParsedLspWorkspaceEdit,
} from './cm-ide-lsp-completion.ts';
import { pathToFileUri } from '../fileUri.ts';

export type LspActionGroup = 'fix' | 'refactor' | 'source';

export interface PooledLspAction {
  title: string;
  kind: string;
  group: LspActionGroup;
  isPreferred: boolean;
  /** The edits, asked of `codeAction/resolve` on first use; empty when there are none. */
  edits?: () => Promise<LspFileTextEdit[]>;
  /** Full ordered workspace edit (create / edit with revision / rename + unsupported checks). */
  workspaceEdit?: () => Promise<ParsedLspWorkspaceEdit>;
  /** A command-only action: the server makes the edit and sends it back (`workspace/applyEdit`). */
  execute?: () => Promise<void>;
}

type RawCommand = { title: string; command: string; arguments?: unknown[] };
export type RawAction = { title: string; kind?: string; isPreferred?: boolean; edit?: unknown; command?: RawCommand | string; arguments?: unknown[]; data?: unknown; disabled?: unknown };
export type Rpc = { request: (method: string, params: unknown, timeoutMs?: number) => Promise<unknown> };

/** A command's `workspace/applyEdit` preview waits for the person, longer than the client's 10 s default. */
const COMMAND_TIMEOUT_MS = 10 * 60_000;

/** Fixes, then Refactor, then Source; a kind-less or custom-kind assist (rust-analyzer's "Generate `new`") is a refactor. */
export function lspActionGroup(kind: string | undefined): LspActionGroup {
  if (kind?.startsWith('quickfix')) return 'fix';
  if (kind?.startsWith('source')) return 'source';
  return 'refactor';
}

// gopls actions that only open a page in its local web server (documentation,
// assembly, free symbols, split package): no edit, and nothing here shows the page.
const BROWSE_ONLY_KINDS = new Set(['source.doc', 'source.assembly', 'source.freesymbols', 'source.splitPackage', 'gopls.doc.features']);

/** Title of the command whose `workspace/applyEdit` is awaited (shown on its preview). */
let runningCommandTitle: string | null = null;
let applyEditSink: ((title: string, edits: LspFileTextEdit[], plan?: ParsedLspWorkspaceEdit) => Promise<boolean>) | null = null;

/** The IDE's apply path (preview, one undo step per file, Local History) for server-sent edits. */
export function setLspApplyEditSink(sink: typeof applyEditSink): void {
  applyEditSink = sink;
}

/** Answer a server's `workspace/applyEdit`: rejects incomplete/unsupported edits up front, and applies only when confirmed. */
export async function answerLspApplyEdit(params: unknown): Promise<{ applied: boolean; failureReason?: string }> {
  const p = params as { label?: string; edit?: unknown } | null;
  const plan = parseLspWorkspaceEdit(p?.edit);
  if (plan.error) return { applied: false, failureReason: plan.error };
  if (!applyEditSink || plan.operations.length === 0) return { applied: false, failureReason: 'Nothing to apply' };
  const edits = flattenWorkspaceEditTextEdits(plan);
  const applied = await applyEditSink(p?.label || runningCommandTitle || 'Language server edit', edits, plan);
  return applied ? { applied } : { applied, failureReason: 'Not applied' };
}

/**
 * A `textDocument/codeAction` answer as actions to offer: no disabled, quick-fix or
 * browse-only ones (but the Jenkinsfile server's digest pin, a quick fix whose edit needs the daemon); a plain edit where there is one (`codeAction/resolve` asked on first
 * use when `canResolve`); a command-only action only when `commands`.
 */
export function lspActionsFrom(raw: RawAction[], rpc: Rpc, opts: { canResolve: boolean; commands: boolean }): PooledLspAction[] {
  const { canResolve, commands } = opts;
  const out: PooledLspAction[] = [];
  for (const item of raw) {
    const kind = typeof item.kind === 'string' ? item.kind : '';
    if (typeof item.command === 'object' && item.command?.command === JENKINS_PIN_IMAGE) {
      // The Jenkinsfile server's JX005 fix: the daemon looks the digest up when the row is shown.
      const arg = item.command.arguments?.[0];
      let pinned: Promise<LspFileTextEdit[]> | null = null;
      out.push({ title: item.title, kind, group: 'fix', isPreferred: Boolean(item.isPreferred), edits: () => (pinned ??= pinImageDigestEdits(arg)) });
      continue;
    }
    if (item.disabled || BROWSE_ONLY_KINDS.has(kind) || lspActionGroup(kind) === 'fix') continue;
    const base = { title: item.title, kind, group: lspActionGroup(kind), isPreferred: Boolean(item.isPreferred) };
    const cmd: RawCommand | null = typeof item.command === 'string' ? (item as RawCommand) : (item.command ?? null);
    if (item.edit) {
      const plan = parseLspWorkspaceEdit(item.edit);
      const edits = plan.error ? [] : flattenWorkspaceEditTextEdits(plan);
      out.push({ ...base, edits: () => Promise.resolve(edits), workspaceEdit: () => Promise.resolve(plan) });
    } else if (cmd?.command === 'java.apply.workspaceEdit') {
      // jdtls: a command the client runs itself, carrying the edit.
      const plan = parseLspWorkspaceEdit(cmd.arguments?.[0]);
      const edits = plan.error ? [] : flattenWorkspaceEditTextEdits(plan);
      out.push({ ...base, edits: () => Promise.resolve(edits), workspaceEdit: () => Promise.resolve(plan) });
    } else if (canResolve && (item.data !== undefined || !cmd)) {
      let resolvedPlan: Promise<ParsedLspWorkspaceEdit> | null = null;
      let resolvedEdits: Promise<LspFileTextEdit[]> | null = null;
      const loadPlan = () => (resolvedPlan ??= rpc.request('codeAction/resolve', item).then((r) => parseLspWorkspaceEdit((r as RawAction | null)?.edit)));
      out.push({
        ...base,
        workspaceEdit: loadPlan,
        edits: () => (resolvedEdits ??= loadPlan().then((plan) => (plan.error ? [] : flattenWorkspaceEditTextEdits(plan)))),
      });
    } else if (cmd && commands) {
      out.push({
        ...base,
        execute: async () => {
          runningCommandTitle = item.title;
          try {
            await rpc.request('workspace/executeCommand', { command: cmd.command, arguments: cmd.arguments }, COMMAND_TIMEOUT_MS);
          } finally {
            runningCommandTitle = null;
          }
        },
      });
    }
  }
  return out;
}

/** ⌥⌘V / ⌥⌘C / ⌥⌘M / ⌥⌘N: Extract variable, Extract constant, Extract function / method, Inline. */
export type RefactorChord = 'variable' | 'constant' | 'function' | 'inline';

const CHORD_KINDS: Record<RefactorChord, string[]> = {
  variable: ['refactor.extract.variable'],
  constant: ['refactor.extract.constant'],
  function: ['refactor.extract.function', 'refactor.extract.method'],
  inline: ['refactor.inline'],
};
// rust-analyzer files every extraction under plain `refactor.extract`; its title says which.
const CHORD_TITLES: Record<RefactorChord, RegExp> = {
  variable: /^Extract into variable/, constant: /^Extract into constant/, function: /^Extract into function/, inline: /^Inline /,
};

/** The server's actions a refactoring chord stands for. */
export function refactorChordMatches(chord: RefactorChord, actions: PooledLspAction[]): PooledLspAction[] {
  return actions.filter((a) => CHORD_KINDS[chord].some((k) => a.kind === k || a.kind.startsWith(`${k}.`)) || (a.kind === 'refactor.extract' && CHORD_TITLES[chord].test(a.title)));
}

/**
 * A refactoring chord on the actions fetched at the caret: `run` the one server action it
 * stands for; with several, or none of that kind, `list` (⌥⏎ on its Refactor rows); with
 * no server action at all (no server answers), nothing.
 */
export function runRefactorChord<T extends { lsp?: PooledLspAction }>(chord: RefactorChord, actions: T[], run: (action: T) => void, list: () => void): void {
  const server = actions.filter((a) => a.lsp);
  const hits = server.filter((a) => refactorChordMatches(chord, [a.lsp!]).length > 0);
  if (hits.length === 1) run(hits[0]);
  else if (server.length) list();
}

const JENKINS_PIN_IMAGE = 'otto.jenkins.pinImageDigest';

/** JX005's edit: the image at `range` pinned to the digest its registry reports now (`GET /jenkins/image-digest`). */
async function pinImageDigestEdits(arg: unknown): Promise<LspFileTextEdit[]> {
  const { uri, range, image, registry } = arg as { uri: string; range: LspRange; image: string; registry?: string | null };
  const { pinned } = await (await import('../api/jenkins.ts')).jenkinsApi.imageDigest(image, registry ?? undefined);
  return workspaceEditToTextEdits({ changes: { [uri]: [{ range, newText: pinned }] } });
}

/** `queryPooledLspActions` for the editor showing `path` (its first view). */
export async function queryPooledLspActionsAt(path: string, line: number, column = 1, commands = false): Promise<PooledLspAction[] | null> {
  const view = (await import('./cm-ide-lsp.ts')).pooledLspViewFor(path.includes('://') ? path : pathToFileUri(path));
  return view ? queryPooledLspActions(view, line, column, commands) : null;
}

/**
 * The refactors and source actions the server attached to `view` offers for the
 * selection when it touches 1-based `line`, else for the caret at `column`.
 * Command-only actions only when `commands` (a root caller: the daemon refuses
 * `workspace/executeCommand` to anyone else). `null` when no ready server with
 * code actions owns the file.
 */
export async function queryPooledLspActions(view: EditorView, line: number, column = 1, commands = false): Promise<PooledLspAction[] | null> {
  const plugin = (await import('@marimo-team/codemirror-languageserver')).getLanguageServerPlugin(view);
  const doc = view.state.doc;
  if (!plugin?.client.ready || !plugin.client.hasCapability('textDocument/codeAction') || line < 1 || line > doc.lines) return null;
  const rpc = (plugin.client as unknown as { client?: Rpc }).client;
  if (!rpc) return null;
  const ln = doc.line(line);
  const sel = view.state.selection.main;
  const caret = Math.min(ln.to, ln.from + Math.max(0, column - 1));
  const [from, to] = !sel.empty && sel.from <= ln.to && sel.to >= ln.from ? [sel.from, sel.to] : [caret, caret];
  const range: LspRange = { start: posToLsp(doc, from), end: posToLsp(doc, to) };
  const caps = (plugin.client as unknown as { capabilities?: { codeActionProvider?: boolean | { resolveProvider?: boolean } } }).capabilities;
  const canResolve = typeof caps?.codeActionProvider === 'object' && Boolean(caps.codeActionProvider.resolveProvider);
  try {
    // Straight to the server: the pooled client narrows an `only`-less request to quick fixes (for the lint tooltip).
    const raw = (await rpc.request('textDocument/codeAction', { textDocument: { uri: plugin.documentUri }, range, context: { diagnostics: [] } })) as RawAction[] | null;
    return lspActionsFrom(raw ?? [], rpc, { canResolve, commands });
  } catch {
    return null;
  }
}
