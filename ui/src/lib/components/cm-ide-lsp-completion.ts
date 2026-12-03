// Pure & CodeMirror 6 helpers for IDE LSP gating, multi-repo module-root scoping,
// language-specific `initializationOptions`, dot-triggered completion with atomic
// `additionalTextEdits` auto-imports, and `textDocument/semanticTokens/full` decoding.

import { autocompletion, startCompletion, type Completion, type CompletionContext, type CompletionResult } from '@codemirror/autocomplete';
import { syntaxTree } from '@codemirror/language';
import { filterLspCompletionItems, lspFirstCompletionSource } from './cm-ide-lsp-complete-source.ts';
import { EditorSelection, EditorState, type ChangeSpec, type Extension } from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import { isSecretIdePath } from './cm-ide-drafts.ts';
import { fileUriToPath } from '../fileUri.ts';
import { readIdePreferences } from './cm-ide-prefs.ts';

export const MAX_POOLED_LSP_CLIENTS = 3;
export const IDLE_CLOSE_MS = 180_000;

export interface LspPos {
  line: number;
  character: number;
}

export interface LspRange {
  start: LspPos;
  end: LspPos;
}

export interface RawLspTextEdit {
  range: LspRange;
  newText: string;
}

export interface RawLspCompletionItem {
  label: string;
  kind?: number;
  detail?: string;
  sortText?: string;
  filterText?: string;
  insertText?: string;
  insertTextFormat?: number;
  textEdit?: { range?: LspRange; insert?: LspRange; replace?: LspRange; newText: string };
  additionalTextEdits?: RawLspTextEdit[];
  data?: unknown;
}

export const LSP_CODE_LANGUAGES = new Set([
  'go',
  'rust',
  'zig',
  'cpp',
  'csharp',
  'fsharp',
  'java',
  'kotlin',
  'typescript',
  'javascript',
  'svelte',
  'vue',
  'angular',
  'python',
  'shell',
  'css',
  'html',
  'jenkinsfile',
]);

const NON_CODE_EXTENSIONS = new Set([
  'md', 'markdown', 'mdx', 'json', 'jsonc', 'jsonl', 'ndjson', 'yaml', 'yml',
  'toml', 'sql', 'csv', 'tsv', 'xml',
  'svg', 'txt', 'text', 'log', 'lock', 'env', 'ini', 'conf', 'cfg', 'properties',
  'dockerfile', 'fish', 'gitignore', 'dockerignore', 'proto',
]);

/** Server languages beyond the built-in set that the daemon reports (plugin servers: Kotlin, …). */
const pluginLspLanguages = new Set<string>();

export function registerIdeLspPluginLanguage(lang: string): void {
  if (!LSP_CODE_LANGUAGES.has(lang)) pluginLspLanguages.add(lang);
}

export function posToLsp(doc: EditorState['doc'], pos: number): LspPos {
  const clamped = Math.max(0, Math.min(doc.length, pos));
  const ln = doc.lineAt(clamped);
  return { line: ln.number - 1, character: clamped - ln.from };
}

export function lspToPos(doc: EditorState['doc'], p: LspPos): number {
  if (doc.lines === 0) return 0;
  const ln = doc.line(Math.max(1, Math.min(doc.lines, p.line + 1)));
  return Math.max(0, Math.min(doc.length, Math.min(ln.to, ln.from + Math.max(0, p.character))));
}

/** A file edit from an LSP `WorkspaceEdit`, 1-based (line, UTF-16 column), like the daemon's `IdeTextEdit`. */
export interface LspFileTextEdit {
  path: string;
  start_line: number;
  start_col: number;
  end_line: number;
  end_col: number;
  new_text: string;
}

type RawTextEdit = { range?: LspRange; newText?: string };

/**
 * Flatten a `textDocument/rename` `WorkspaceEdit` (`changes` or `documentChanges`)
 * into per-file text edits. File create/rename/delete operations are not text
 * edits and are skipped.
 */
export function workspaceEditToTextEdits(raw: unknown): LspFileTextEdit[] {
  if (!raw || typeof raw !== 'object') return [];
  const ws = raw as { changes?: Record<string, RawTextEdit[]>; documentChanges?: Array<{ textDocument?: { uri?: string }; edits?: RawTextEdit[] }> };
  const groups: Array<[string, RawTextEdit[]]> = ws.documentChanges
    ? ws.documentChanges.filter((d) => d?.textDocument?.uri && Array.isArray(d.edits)).map((d) => [d.textDocument!.uri!, d.edits!])
    : Object.entries(ws.changes ?? {});
  const out: LspFileTextEdit[] = [];
  for (const [uri, edits] of groups) {
    const path = fileUriToPath(uri);
    for (const e of edits) {
      if (!e?.range || typeof e.newText !== 'string') continue;
      out.push({
        path,
        start_line: e.range.start.line + 1,
        start_col: e.range.start.character + 1,
        end_line: e.range.end.line + 1,
        end_col: e.range.end.character + 1,
        new_text: e.newText,
      });
    }
  }
  return out;
}

export function normalizeIdeLspLanguage(langOrExt?: string | null): string | null {
  const raw = (langOrExt ?? '').trim().replace(/^\.+/, '').toLowerCase();
  if (!raw) return null;
  if (raw === 'go' || raw === 'golang') return 'go';
  if (raw === 'rs' || raw === 'rust') return 'rust';
  if (raw === 'zig' || raw === 'zon') return 'zig';
  if (
    raw === 'c' || raw === 'cpp' || raw === 'c++' || raw === 'cxx' || raw === 'cc' ||
    raw === 'h' || raw === 'hh' || raw === 'hpp' || raw === 'hxx' || raw === 'h++' ||
    raw === 'inl' || raw === 'ipp' || raw === 'tpp' || raw === 'ixx' || raw === 'cppm' ||
    raw === 'm' || raw === 'mm' || raw === 'objc' || raw === 'objcpp'
  ) {
    return 'cpp';
  }
  if (raw === 'cs' || raw === 'csx' || raw === 'csharp') return 'csharp';
  if (raw === 'fs' || raw === 'fsx' || raw === 'fsi' || raw === 'fsharp') return 'fsharp';
  if (raw === 'java') return 'java';
  if (raw === 'kt' || raw === 'kts' || raw === 'kotlin') return 'kotlin';
  if (raw === 'ts' || raw === 'tsx' || raw === 'mts' || raw === 'cts' || raw === 'typescript' || raw === 'typescriptreact') {
    return 'typescript';
  }
  if (raw === 'js' || raw === 'jsx' || raw === 'mjs' || raw === 'cjs' || raw === 'javascript' || raw === 'javascriptreact') {
    return 'javascript';
  }
  if (raw === 'svelte') return 'svelte';
  if (raw === 'vue') return 'vue';
  if (raw === 'angular' || raw === 'ng-template') return 'angular';
  if (raw === 'py' || raw === 'pyi' || raw === 'python') return 'python';
  if (raw === 'sh' || raw === 'bash' || raw === 'zsh' || raw === 'bats' || raw === 'shell' || raw === 'shellscript') return 'shell';
  if (raw === 'css' || raw === 'scss' || raw === 'less') return 'css';
  if (raw === 'html' || raw === 'htm') return 'html';
  if (raw === 'jenkinsfile') return 'jenkinsfile';
  return pluginLspLanguages.has(raw) ? raw : null;
}

/** LSP `textDocument/didOpen` document languageId (distinct from server pooling key):
 *  Angular's `ngserver` only triggers companion `.ts` project lookup when an external
 *  `.component.html` template opens with `languageId: 'html'` (API2-2). */
export function lspDocumentLanguageIdFor(serverOrLangId: string, filePath?: string): string {
  const norm = normalizeIdeLspLanguage(serverOrLangId);
  if (norm === 'angular' || filePath?.split('?')[0].toLowerCase().endsWith('.component.html')) {
    return 'html';
  }
  return serverOrLangId;
}

/** `?query` only exists on URIs (`jdt:`, `jar:`, `file:`); a plain path may contain a literal `?`. */
function stripUriQuery(p: string): string {
  return /^[a-z][a-z0-9+.-]+:/i.test(p) ? p.split('?')[0] : p;
}

export function shouldAttachIdeLsp(
  filePath?: string | null,
  languageId?: string | null,
  rootPath?: string | null,
): boolean {
  if (rootPath !== undefined && (!rootPath || !rootPath.trim())) return false;
  if (!filePath || !filePath.trim()) return false;
  const clean = stripUriQuery(filePath).replace(/^file:\/\//, '').trim();
  if (!clean || clean.startsWith('untitled:') || clean.startsWith('jdt://')) return false;
  if (isSecretIdePath(clean)) return false;

  const base = clean.slice(Math.max(clean.lastIndexOf('/'), clean.lastIndexOf('\\')) + 1).toLowerCase();
  if (base === 'dockerfile' || base.startsWith('dockerfile.') || base === 'makefile' || base === 'gnumakefile') {
    return false;
  }
  const dot = base.lastIndexOf('.');
  const ext = dot >= 0 ? base.slice(dot + 1) : '';
  const resolved = base.endsWith('.component.html')
    ? 'angular'
    : (languageId ? normalizeIdeLspLanguage(languageId) : normalizeIdeLspLanguage(ext));
  if (resolved !== null && pluginLspLanguages.has(resolved)) return true;
  if (ext && NON_CODE_EXTENSIONS.has(ext)) return false;
  return resolved !== null && LSP_CODE_LANGUAGES.has(resolved);
}

export function toAbsoluteIdeFilePath(rootPath: string, filePath: string): string {
  const cleanFile = stripUriQuery(filePath).replace(/^file:\/\//, '').replace(/\\/g, '/').trim();
  if (!cleanFile) return '';
  if (cleanFile.startsWith('/') || /^[A-Za-z]:\//.test(cleanFile)) return cleanFile;
  const normRoot = rootPath.replace(/\\/g, '/').replace(/\/+$/, '');
  const rel = cleanFile.replace(/^\.\//, '').replace(/^\/+/, '');
  return normRoot ? `${normRoot}/${rel}` : `/${rel}`;
}

export function resolveIdeLspModuleRoot(
  rootPath: string,
  filePath: string,
  projectFolders?: readonly string[] | null,
): string {
  const normRoot = rootPath.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  if (!filePath || !filePath.trim()) return normRoot;
  const absFile = toAbsoluteIdeFilePath(normRoot, filePath);
  if (!absFile) return normRoot;

  let best = '';
  if (projectFolders && projectFolders.length > 0) {
    for (let i = 0; i < projectFolders.length; i++) {
      const rawFolder = (projectFolders[i] ?? '').replace(/\\/g, '/').replace(/\/+$/, '').trim();
      if (!rawFolder) continue;
      const absFolder = rawFolder.startsWith('/') || /^[A-Za-z]:\//.test(rawFolder)
        ? rawFolder
        : `${normRoot}/${rawFolder.replace(/^\.\//, '')}`;
      if (absFile === absFolder || absFile.startsWith(`${absFolder}/`)) {
        if (absFolder.length > best.length) best = absFolder;
      }
    }
  }
  if (best) return best;
  if (normRoot !== '/' && absFile !== normRoot && !absFile.startsWith(`${normRoot}/`)) {
    const slash = absFile.lastIndexOf('/');
    return slash > 0 ? absFile.slice(0, slash) : '/';
  }
  return normRoot;
}

import { extractGoBuildTagsFromSource, GO_BUILD_TAG_DIAG_RE, rewriteGoBuildTagDiagnostic } from '../goBuildTags.ts';

export { extractGoBuildTagsFromSource, rewriteGoBuildTagDiagnostic };

export interface RawLspDiagnosticLike {
  range: LspRange;
  severity?: number;
  code?: string | number | { value?: string | number } | null;
  source?: string | null;
  message: string | { value?: string };
}

export function lspDiagnosticDedupeKey(d: RawLspDiagnosticLike): string {
  const codeVal =
    d.code != null && typeof d.code === 'object' && 'value' in d.code
      ? String(d.code.value ?? '')
      : String(d.code ?? '');
  const msgText =
    typeof d.message === 'string'
      ? d.message
      : d.message && typeof d.message === 'object' && 'value' in d.message
        ? String(d.message.value ?? '')
        : String(d.message ?? '');
  return `${d.range.start.line}:${d.range.start.character}-${d.range.end.line}:${d.range.end.character}|${d.severity ?? ''}|${codeVal}|${d.source ?? ''}|${msgText}`;
}

export function dedupeLspDiagnostics<T extends RawLspDiagnosticLike>(diagnostics: readonly T[] | undefined | null): T[] {
  if (!diagnostics || diagnostics.length <= 1) return diagnostics ? [...diagnostics] : [];
  const seen = new Set<string>();
  const out: T[] = [];
  for (let i = 0; i < diagnostics.length; i++) {
    const d = diagnostics[i];
    if (!d?.range?.start || !d.range.end) {
      out.push(d);
      continue;
    }
    const key = lspDiagnosticDedupeKey(d);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(d);
  }
  return out;
}

export function dedupeLspJsonRpcMessage<T>(
  message: T,
  getDocTextForUri?: ((uri: string) => string | null | undefined) | null,
): T {
  if (!message || typeof message !== 'object') return message;
  const msg = message as {
    method?: unknown;
    params?: { uri?: string; diagnostics?: RawLspDiagnosticLike[] } | null;
  };
  if (msg.method !== 'textDocument/publishDiagnostics' || !Array.isArray(msg.params?.diagnostics)) {
    return message;
  }
  const raw = msg.params.diagnostics;
  const uri = typeof msg.params.uri === 'string' ? msg.params.uri : '';
  let docTextFetched = false;
  let cachedDocText: string | null | undefined = undefined;
  let rewrittenAny = false;

  const rewritten = raw.map((d) => {
    const rawMsg =
      typeof d.message === 'string'
        ? d.message
        : d.message && typeof d.message === 'object' && 'value' in d.message
          ? String(d.message.value ?? '')
          : String(d.message ?? '');
    const codeStr =
      d.code != null && typeof d.code === 'object' && 'value' in d.code
        ? String(d.code.value ?? '')
        : d.code != null
          ? String(d.code)
          : '';
    if (codeStr !== 'otto_go_build_tag' && !GO_BUILD_TAG_DIAG_RE.test(rawMsg)) return d;
    if (!docTextFetched) {
      docTextFetched = true;
      cachedDocText = uri && getDocTextForUri ? getDocTextForUri(uri) : null;
    }
    const rw = rewriteGoBuildTagDiagnostic(rawMsg, d.code, cachedDocText);
    if (!rw.isBuildTagDiag) return d;
    rewrittenAny = true;
    return {
      ...d,
      severity: d.severity === 1 ? 2 : (d.severity ?? 2),
      code: 'otto_go_build_tag',
      source: d.source === 'go list' ? 'gopls (build tags)' : (d.source ?? 'gopls'),
      message: rw.message,
    };
  });

  const deduped = dedupeLspDiagnostics(rewritten);
  if (!rewrittenAny && deduped.length === raw.length) return message;
  return {
    ...(message as Record<string, unknown>),
    params: {
      ...(msg.params as Record<string, unknown>),
      diagnostics: deduped,
    },
  } as unknown as T;
}

/** rust-analyzer's settings: its initialization options, and what a settings change
 *  sends (Clippy on save is the one the person chooses). */
export function rustAnalyzerSettings(clippy: boolean): Record<string, unknown> {
  return {
    cargo: { buildScripts: { enable: false } },
    checkOnSave: true,
    check: { command: clippy ? 'clippy' : 'check' },
    // Usage lenses ("N references", "N implementations") replace Otto's in-file count;
    // Run / Debug stay in the gutter.
    lens: { references: { adt: { enable: true }, method: { enable: true }, trait: { enable: true } }, run: { enable: false }, debug: { enable: false } },
    files: { excludeDirs: ['.git', 'node_modules', 'target'] },
  };
}

export function buildLspInitializationOptions(languageId: string): Record<string, unknown> | undefined {
  const lang = normalizeIdeLspLanguage(languageId) ?? languageId.toLowerCase();
  if (lang === 'svelte') {
    return { isTrusted: false };
  }
  if (lang === 'vue') {
    return { vue: { hybridMode: false } };
  }
  if (lang === 'go') {
    return {
      buildFlags: ['-mod=mod'],
      completeUnimported: true,
      usePlaceholders: false,
      deepCompletion: true,
      matcher: 'Fuzzy',
      staticcheck: false,
      directoryFilters: ['-**/vendor', '-**/node_modules', '-**/testdata', '-**/.git'],
    };
  }
  if (lang === 'rust') return rustAnalyzerSettings(readIdePreferences().rustClippyCheck);
  if (lang === 'typescript' || lang === 'javascript') {
    return {
      preferences: {
        includeCompletionsForModuleExports: true,
        includeCompletionsWithInsertText: true,
      },
    };
  }
  if (lang === 'python') {
    return {
      python: {
        analysis: {
          autoImportCompletions: true,
          indexing: true,
        },
      },
    };
  }
  return undefined;
}

export function isPosInCommentOrString(docText: string, pos: number): boolean {
  const target = Math.max(0, Math.min(docText.length, pos));
  const start = target > 262_144 ? Math.max(0, docText.lastIndexOf('\n', target - 16_384) + 1) : 0;
  let i = start;
  while (i < target) {
    const ch = docText[i];
    if (ch === '"' || ch === "'" || ch === '`') {
      const q = ch;
      i++;
      while (i < target) {
        if (docText[i] === '\\' && q !== '`') {
          i += 2;
          continue;
        }
        if (docText[i] === q) break;
        i++;
      }
      if (i >= target) return true;
      i++;
      continue;
    }
    if (ch === '/' && docText[i + 1] === '/') {
      const nl = docText.indexOf('\n', i + 2);
      if (nl < 0 || nl >= target) return true;
      i = nl + 1;
      continue;
    }
    if (ch === '/' && docText[i + 1] === '*') {
      const cl = docText.indexOf('*/', i + 2);
      if (cl < 0 || cl + 2 > target) return true;
      i = cl + 2;
      continue;
    }
    if (ch === '#') {
      const nl = docText.indexOf('\n', i + 1);
      if (nl < 0 || nl >= target) return true;
      i = nl + 1;
      continue;
    }
    i++;
  }
  return false;
}

export function detectLspCompletionTrigger(
  doc: EditorState['doc'],
  pos: number,
  explicit: boolean,
  languageId?: string,
): { from: number; context: { triggerKind: 1 | 2; triggerCharacter?: string } } | null {
  const p = Math.max(0, Math.min(doc.length, pos));
  const line = doc.lineAt(p);
  const before = line.text.slice(0, p - line.from);
  const mWord = /[\w$]+$/.exec(before);
  if (mWord) {
    return { from: p - mWord[0].length, context: { triggerKind: 1 } };
  }
  if (before.endsWith('.') && !before.endsWith('..')) {
    return { from: p, context: { triggerKind: 2, triggerCharacter: '.' } };
  }
  const lang = normalizeIdeLspLanguage(languageId) ?? languageId ?? '';
  if (before.endsWith('::') && (lang === 'rust' || lang === 'cpp' || lang === 'kotlin' || !lang)) {
    return { from: p, context: { triggerKind: 2, triggerCharacter: ':' } };
  }
  if (before.endsWith('->') && (lang === 'cpp' || !lang)) {
    return { from: p, context: { triggerKind: 2, triggerCharacter: '>' } };
  }
  if (before.endsWith('@') && (lang === 'java' || lang === 'kotlin' || lang === 'typescript' || lang === 'javascript' || lang === 'python')) {
    return { from: p, context: { triggerKind: 2, triggerCharacter: '@' } };
  }
  // ⌃Space on an empty spot; never after `(`, `,`, `;`… (an explicit session started by
  // `.` stays explicit, and Enter would then insert the global list's first item).
  if (explicit && (before === '' || /\s$/.test(before))) {
    return { from: p, context: { triggerKind: 1 } };
  }
  return null;
}

function stripLspSnippetPlaceholders(raw: string): string {
  return raw
    .replace(/\$\{(\d+):([^}]*)\}/g, '$2')
    .replace(/\$\{\d+\}/g, '')
    .replace(/\$\d+/g, '');
}

function mapLspCompletionKind(kind?: number): string | undefined {
  switch (kind) {
    case 2: return 'method';
    case 3: return 'function';
    case 4: return 'function';
    case 5: return 'property';
    case 6: return 'variable';
    case 7: return 'class';
    case 8: return 'interface';
    case 9: return 'namespace';
    case 10: return 'property';
    case 13: return 'enum';
    case 14: return 'keyword';
    case 20: return 'enum';
    case 21: return 'constant';
    case 22: return 'type';
    default: return undefined;
  }
}

export function buildLspCompletionChangeSpec(
  doc: EditorState['doc'],
  primaryFrom: number,
  primaryTo: number,
  insertText: string,
  mainEditRange?: LspRange | null,
  additionalEdits?: readonly RawLspTextEdit[] | null,
): { changes: ChangeSpec[]; cursorPos: number } {
  const mainFrom = mainEditRange
    ? lspToPos(doc, mainEditRange.start)
    : Math.max(0, Math.min(doc.length, primaryFrom));
  const mainTo = mainEditRange
    ? Math.max(mainFrom, lspToPos(doc, mainEditRange.end))
    : Math.max(mainFrom, Math.min(doc.length, primaryTo));

  const mapped: Array<{ from: number; to: number; insert: string; isMain: boolean }> = [
    { from: mainFrom, to: mainTo, insert: insertText, isMain: true },
  ];

  let deltaBeforeMain = 0;
  if (additionalEdits && additionalEdits.length > 0) {
    for (let i = 0; i < additionalEdits.length; i++) {
      const ed = additionalEdits[i];
      const f = lspToPos(doc, ed.range.start);
      const t = Math.max(f, lspToPos(doc, ed.range.end));
      if (t > mainFrom && f < mainTo) continue;
      if (f === mainFrom && t === mainTo && ed.newText === insertText) continue;
      mapped.push({ from: f, to: t, insert: ed.newText, isMain: false });
      if (t <= mainFrom) {
        deltaBeforeMain += ed.newText.length - (t - f);
      }
    }
  }

  mapped.sort((a, b) => (a.from !== b.from ? a.from - b.from : a.to - b.to));
  const changes: ChangeSpec[] = mapped.map((m) => ({ from: m.from, to: m.to, insert: m.insert }));
  return {
    changes,
    cursorPos: Math.max(0, mainFrom + deltaBeforeMain + insertText.length),
  };
}

const COMMENT_OR_STRING_NODE_RE = /comment|string|template|regexp|char|rawstring/i;

function isStatePosInCommentOrString(state: EditorState, pos: number): boolean {
  const target = Math.max(0, Math.min(state.doc.length, pos));
  if (target === 0) return false;
  const tree = syntaxTree(state);
  if (tree.length > 0) {
    let node: ReturnType<typeof tree.resolveInner> | null = tree.resolveInner(target, -1);
    let depth = 0;
    while (node && depth < 6) {
      if (COMMENT_OR_STRING_NODE_RE.test(node.name)) {
        // Cursor right after closing quote/delimiter is outside the literal.
        if (target < node.to || /comment/i.test(node.name)) return true;
      }
      node = node.parent;
      depth++;
    }
    return false;
  }
  const ln = state.doc.lineAt(target);
  return isPosInCommentOrString(ln.text.slice(0, target - ln.from), target - ln.from);
}

export function createIdeLspCompletionExtension(opts: {
  documentUri: string;
  languageId: string;
  isReady: () => boolean;
  requestCompletion: (params: {
    textDocument: { uri: string };
    position: LspPos;
    context: { triggerKind: 1 | 2; triggerCharacter?: string };
  }, signal?: AbortSignal) => Promise<RawLspCompletionItem[] | { items?: RawLspCompletionItem[]; isIncomplete?: boolean } | null>;
  resolveItem?: (item: RawLspCompletionItem) => Promise<RawLspCompletionItem | null>;
}): Extension {
  const source = async (ctx: CompletionContext): Promise<CompletionResult | null> => {
    if (!opts.isReady()) return null;
    const trig = detectLspCompletionTrigger(ctx.state.doc, ctx.pos, ctx.explicit, opts.languageId);
    if (!trig) return null;
    if (!ctx.explicit && isStatePosInCommentOrString(ctx.state, ctx.pos)) return null;

    const ac = new AbortController();
    ctx.addEventListener?.('abort', () => ac.abort());

    try {
      const res = await opts.requestCompletion({
        textDocument: { uri: opts.documentUri },
        position: posToLsp(ctx.state.doc, ctx.pos),
        context: trig.context,
      }, ac.signal);
      if (ctx.aborted || ac.signal.aborted) return null;
      const all = Array.isArray(res) ? res : (res?.items ?? []);
      const { items, truncated } = filterLspCompletionItems(all, ctx.state.sliceDoc(trig.from, ctx.pos));
      if (items.length === 0) return null;
      const incomplete = truncated || (!Array.isArray(res) && Boolean(res?.isIncomplete));

      const options: Completion[] = items.map((it, idx) => {
        const rawInsert = it.textEdit?.newText ?? it.insertText ?? it.label;
        const cleanInsert = it.insertTextFormat === 2 ? stripLspSnippetPlaceholders(rawInsert) : rawInsert;
        const editRange = it.textEdit?.replace ?? it.textEdit?.range ?? it.textEdit?.insert ?? null;
        return {
          label: it.label,
          detail: it.detail,
          type: mapLspCompletionKind(it.kind),
          boost: it.sortText ? Math.max(-90, 50 - idx) : undefined,
          apply: (view, _comp, from, to) => {
            if (view.dom?.isConnected === false) return;
            const docBefore = view.state.doc;
            // Insert completion text SYNCHRONOUSLY in 0ms for zero-lag typing feel.
            const primarySpec = buildLspCompletionChangeSpec(
              docBefore,
              from,
              to,
              cleanInsert,
              editRange,
              it.additionalTextEdits,
            );
            const mainFrom = editRange ? lspToPos(docBefore, editRange.start) : Math.max(0, Math.min(docBefore.length, from));
            const mainTo = editRange ? Math.max(mainFrom, lspToPos(docBefore, editRange.end)) : Math.max(mainFrom, Math.min(docBefore.length, to));
            const mainDelta = cleanInsert.length - (mainTo - mainFrom);

            view.dispatch({
              changes: primarySpec.changes,
              selection: EditorSelection.cursor(primarySpec.cursorPos),
              userEvent: 'input.complete',
            });
            const docAfterPrimary = view.state.doc;

            // If `additionalTextEdits` (e.g. auto-imports) require `completionItem/resolve`,
            // resolve in the background and apply ONLY the additional edits without blocking accept.
            if (!it.additionalTextEdits?.length && it.data !== undefined && opts.resolveItem) {
              void opts.resolveItem(it).then((resolved) => {
                const addEdits = resolved?.additionalTextEdits;
                if (!addEdits?.length || view.dom?.isConnected === false) return;
                if (view.state.doc !== docAfterPrimary || view.state.selection.main.head !== primarySpec.cursorPos) return;
                const mapped: Array<{ from: number; to: number; insert: string }> = [];
                for (let i = 0; i < addEdits.length; i++) {
                  const ed = addEdits[i];
                  const origF = lspToPos(docBefore, ed.range.start);
                  const origT = Math.max(origF, lspToPos(docBefore, ed.range.end));
                  if (origT > mainFrom && origF < mainTo) continue;
                  const shift = origF >= mainTo ? mainDelta : 0;
                  const f = Math.max(0, Math.min(docAfterPrimary.length, origF + shift));
                  const t = Math.max(f, Math.min(docAfterPrimary.length, origT + shift));
                  mapped.push({ from: f, to: t, insert: ed.newText });
                }
                if (!mapped.length) return;
                mapped.sort((a, b) => (a.from !== b.from ? a.from - b.from : a.to - b.to));
                view.dispatch({
                  changes: mapped,
                  userEvent: 'input.complete',
                });
              }).catch(() => {});
            }
          },
        };
      });
      // An incomplete list (the server said so, or the cap cut it) is asked again per keystroke.
      return { from: trig.from, options, ...(incomplete ? {} : { validFor: /^[\w$]*$/ }) };
    } catch {
      return null;
    }
  };

  const dotTriggerListener = EditorView.updateListener.of((u) => {
    if (!u.docChanged || !u.view.hasFocus || !opts.isReady()) return;
    let shouldOpen = false;
    for (const tr of u.transactions) {
      if (!tr.isUserEvent('input.type')) continue;
      tr.changes.iterChanges((_fa, _ta, _fb, tb, ins) => {
        if (ins.length !== 1) return;
        const ch = ins.toString();
        if (ch === '.') {
          shouldOpen = true;
        } else if (ch === ':' && tb >= 2 && u.state.sliceDoc(tb - 2, tb) === '::') {
          shouldOpen = true;
        } else if (ch === '>' && tb >= 2 && u.state.sliceDoc(tb - 2, tb) === '->') {
          shouldOpen = true;
        } else if (ch === '@') {
          shouldOpen = true;
        }
      });
    }
    if (!shouldOpen) return;
    const head = u.state.selection.main.head;
    if (isStatePosInCommentOrString(u.state, head)) return;
    const targetView = u.view;
    queueMicrotask(() => {
      if (targetView.dom.isConnected && targetView.hasFocus) startCompletion(targetView);
    });
  });

  return [autocompletion({ override: [lspFirstCompletionSource(opts.isReady, source)] }), dotTriggerListener];
}

export {
  DEFAULT_LSP_TOKEN_MODIFIERS,
  DEFAULT_LSP_TOKEN_TYPES,
  createLspSemanticTokensExtension,
  decodeLspSemanticTokens,
} from './cm-ide-lsp-semantic-tokens.ts';
