import { compileSafeRegExp } from '../../../lib/regexCache.ts';
// Pure rules of the IDE quick-open (⌘P / ⇧⇧ / ⌘G / ⌘E): query parsing, the empty
// query's recent-files list, and the "All" merge that drops a text hit already
// shown as a symbol. Type-only imports, so Node runs it directly in unit tests.

/** The fields the merge reads; both the wire type and the store's own row satisfy it. */
interface SearchHitLike {
  kind: string;
  path: string;
  line?: number | null;
}

export type QuickOpenTab = 'all' | 'files' | 'symbols' | 'text' | 'actions';

export interface QuickOpenQuery {
  /** The text sent to the search endpoint ('' = nothing to search). */
  cleanQuery: string;
  line: number | null;
  col: number | null;
  /** `:42` / `:42:7` / `:` — a line in the ACTIVE file, no search at all. */
  lineOnly: boolean;
}

const LINE_ONLY_RE = /^:(\d*)(?::(\d*))?$/;
const FILE_LINE_RE = /^(.+?):(\d+)(?::(\d+))?$/;

function positive(raw: string | undefined): number | null {
  const n = raw ? Number.parseInt(raw, 10) : NaN;
  return Number.isFinite(n) && n > 0 ? n : null;
}

/** `:42` → line 42 of the active file; `main.go:42:7` → that file, line 42, col 7
 *  (All / Files only — Symbols and Find in path search the text as typed). */
export function parseQuickOpenQuery(tab: QuickOpenTab, query: string): QuickOpenQuery {
  if (tab !== 'all' && tab !== 'files') return { cleanQuery: query, line: null, col: null, lineOnly: false };
  const q = query.trim();
  const lineOnly = LINE_ONLY_RE.exec(q);
  if (lineOnly) return { cleanQuery: '', line: positive(lineOnly[1]), col: positive(lineOnly[2]), lineOnly: true };
  const fileLine = FILE_LINE_RE.exec(q);
  if (fileLine) return { cleanQuery: fileLine[1].trim(), line: positive(fileLine[2]), col: positive(fileLine[3]), lineOnly: false };
  return { cleanQuery: q, line: null, col: null, lineOnly: false };
}

/** In "All", a declaration line comes back twice — as the symbol and as a text hit
 *  on the same path:line. Keep the symbol (it says what the thing is). */
export function dropTextHitsShownAsSymbols<T extends SearchHitLike>(items: readonly T[]): T[] {
  const symbolLines = new Set<string>();
  for (const it of items) if (it.kind === 'symbol' && it.line) symbolLines.add(`${it.path}:${it.line}`);
  if (symbolLines.size === 0) return [...items];
  return items.filter((it) => it.kind !== 'text' || !it.line || !symbolLines.has(`${it.path}:${it.line}`));
}

export interface RecentFileRow {
  path: string;
  source: 'recent' | 'open';
}

/** The empty query: recently opened files (newest first), then the other open tabs,
 *  each path once, without the file you are already in. */
export function recentFileRows(
  recentPaths: readonly string[],
  openTabPaths: readonly string[],
  activePath: string | null,
  limit = 30,
): RecentFileRow[] {
  const seen = new Set<string>(activePath ? [activePath] : []);
  const out: RecentFileRow[] = [];
  const push = (path: string, source: RecentFileRow['source']): void => {
    if (!path || seen.has(path) || out.length >= limit) return;
    seen.add(path);
    out.push({ path, source });
  };
  for (const p of recentPaths) push(p, 'recent');
  for (const p of openTabPaths) push(p, 'open');
  return out;
}

/** `notes/2026/a.md` → `notes/2026/`; a root file → '' (the row shows just its name). */
export function parentFolderOf(relPath: string): string {
  const clean = relPath.replace(/\/+$/, '');
  const i = clean.lastIndexOf('/');
  return i > 0 ? clean.slice(0, i + 1) : '';
}

export type CompiledFileMask = (baseName: string, relPath: string) => boolean;

const FILE_MASK_CACHE = new Map<string, CompiledFileMask | null>();
const MAX_FILE_MASK_CACHE = 32;

/** Precompile a Find-in-Path file mask (`*.go, *.ts, !*_test.go`) once per mask edit. */
export function compileFileMask(rawMask: string): CompiledFileMask | null {
  if (FILE_MASK_CACHE.has(rawMask)) return FILE_MASK_CACHE.get(rawMask) ?? null;
  const patterns = rawMask.split(/[,;]/).map((p) => p.trim()).filter(Boolean);
  if (patterns.length === 0) {
    if (FILE_MASK_CACHE.size >= MAX_FILE_MASK_CACHE) FILE_MASK_CACHE.clear();
    FILE_MASK_CACHE.set(rawMask, null);
    return null;
  }
  const rules: Array<{ neg: boolean; matchPath: boolean; re: RegExp }> = [];
  let hasPositive = false;
  for (const pat of patterns) {
    const neg = pat.startsWith('!');
    const clean = neg ? pat.slice(1).trim() : pat;
    if (!clean) continue;
    if (!neg) hasPositive = true;
    // Both the picker and dock recheck daemon hits. Mirror otto-ide's CompiledMask:
    // **/ can span zero directories, whereas * never crosses a path separator.
    const escaped = clean.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*\*\/?|\*|\?/g,
      (token) => token === '*' ? '[^/]*' : token === '?' ? '.' : '.*');
    const re = compileSafeRegExp(`^${escaped}$`, 'iu');
    if (re) rules.push({ neg, matchPath: clean.includes('/'), re });
  }
  const compiled: CompiledFileMask | null = rules.length === 0 ? null : (baseName: string, relPath: string): boolean => {
    let included = false;
    for (let i = 0; i < rules.length; i++) {
      const r = rules[i];
      const ok = r.re.test(r.matchPath ? relPath : baseName);
      if (r.neg && ok) return false;
      if (!r.neg && ok) included = true;
    }
    return !hasPositive || included;
  };
  if (FILE_MASK_CACHE.size >= MAX_FILE_MASK_CACHE) FILE_MASK_CACHE.clear();
  FILE_MASK_CACHE.set(rawMask, compiled);
  return compiled;
}

/** Find in path's file mask: `*.go, *.ts, !*_test.go`. A pattern with a `/` matches
 *  the project-relative path, otherwise the file name. */
export function matchesFileMask(baseName: string, relPath: string, rawMask: string): boolean {
  const matcher = compileFileMask(rawMask);
  return matcher ? matcher(baseName, relPath) : true;
}

export const QUICK_OPEN_TABS: readonly { id: QuickOpenTab; label: string; testid: string }[] = [
  { id: 'all', label: 'All', testid: 'ide-se-tab-all' },
  { id: 'files', label: 'Files', testid: 'ide-se-tab-files' },
  { id: 'symbols', label: 'Symbols', testid: 'ide-se-tab-symbols' },
  { id: 'text', label: 'Find in path', testid: 'ide-se-tab-text' },
  { id: 'actions', label: 'Actions', testid: 'ide-se-tab-actions' },
];

export function quickOpenPlaceholder(t: QuickOpenTab): string {
  if (t === 'files') return 'File name, file.go:42, or :42 for a line…';
  if (t === 'symbols') return 'Functions, structs, classes, types…';
  if (t === 'text') return 'Find in path across the project…';
  if (t === 'actions') return 'Type an IDE command…';
  return 'Files (file:line), symbols, text, or actions…';
}

export function buildQuickOpenSearchKey(opts: {
  target: { kind: string; connection_id?: string | null; root: string };
  tab: QuickOpenTab;
  query: string;
  cleanQuery: string;
  caseSensitive: boolean;
  wholeWord: boolean;
  regex: boolean;
  fileGlob: string;
  scopePath?: string;
}): string {
  const targetKey = `${opts.target.kind}:${opts.target.connection_id ?? ''}:${opts.target.root}`;
  const effectiveQ = opts.tab === 'text' ? opts.query : opts.cleanQuery.trim();
  return `${targetKey}|${opts.tab}:${effectiveQ}:${opts.caseSensitive}:${opts.wholeWord}:${opts.regex}:${opts.fileGlob}:${opts.scopePath ?? ''}`;
}

export interface QuickOpenFreshness {
  /** True when verified warm-index hits match the current query & target and can be activated immediately. */
  warmHitsReady: boolean;
  /** True when displayed hits are stale (not yet settled or warm-verified for the current query & target). */
  resultsStale: boolean;
  /** True when warm hits are active while a server refresh is still in flight. */
  refreshingWarm: boolean;
}

export function computeQuickOpenFreshness(opts: {
  tab: QuickOpenTab;
  lineOnly: boolean;
  hasActiveQuery: boolean;
  pendingSearch: boolean;
  debouncing: boolean;
  currentSearchKey: string;
  settledQueryKey: string;
  warmReadyKey: string;
  resultCount: number;
}): QuickOpenFreshness {
  const warmEligible = opts.tab === 'all' || opts.tab === 'files' || opts.tab === 'symbols';
  const warmHitsReady =
    warmEligible
    && !opts.lineOnly
    && opts.hasActiveQuery
    && !opts.debouncing
    && opts.warmReadyKey === opts.currentSearchKey
    && opts.resultCount > 0;
  const resultsStale =
    opts.tab !== 'actions'
    && !opts.lineOnly
    && opts.hasActiveQuery
    && !warmHitsReady
    && (opts.pendingSearch || opts.debouncing || opts.settledQueryKey !== opts.currentSearchKey);
  return { warmHitsReady, resultsStale, refreshingWarm: warmHitsReady && opts.pendingSearch };
}
