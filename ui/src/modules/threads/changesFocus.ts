// Which Changes row a turn's changes card asked for (threads.changesFocus).
// Resolves paths against the active repository root and thread working
// directory: exact normalized path matches across ALL rows always win over
// suffix matches (independent of row order), and multiple suffix-only hits
// return an explicit ambiguous result so the UI can ask the user instead of
// silently opening the first matching row.
// Pure (unit/threadsChangesFocus.test.ts, unit/threadChangesFocus.test.ts).

export interface FocusContext {
  /** Active repository root path (e.g. `repo.path`). */
  repoPath?: string | null;
  /** Active thread working directory (e.g. `sessionCwd`). */
  cwd?: string | null;
}

export type FocusResolution<R extends { path: string }> =
  | { kind: 'exact'; row: R; resolvedPath: string }
  | { kind: 'suffix'; row: R; resolvedPath: string }
  | { kind: 'ambiguous'; want: string; candidates: R[] }
  | { kind: 'none' };

interface IndexedRow<R extends { path: string }> {
  row: R;
  norm: string;
}

function normalizeSlashes(p: string): string {
  return p.trim().replace(/\\/g, '/');
}

/** On macOS, `/var`, `/tmp`, and `/etc` symlink into `/private/*`; normalize
 *  both forms identically so a `/var/...` cwd aligns with a daemon-canonical
 *  `/private/var/...` repo path. */
function canonicalizeMacPrivate(abs: string): string {
  for (const prefix of ['/private/var', '/private/tmp', '/private/etc']) {
    if (abs === prefix || abs.startsWith(`${prefix}/`)) {
      return abs.slice('/private'.length);
    }
  }
  return abs;
}

function normalizeAbsolutePath(p: string | null | undefined): string | null {
  const s = normalizeSlashes(p ?? '');
  if (!s.startsWith('/')) return null;
  const out: string[] = [];
  for (const seg of s.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') out.pop();
    else out.push(seg);
  }
  return canonicalizeMacPrivate(`/${out.join('/')}`);
}

function normalizeRelativePath(p: string | null | undefined): { path: string; escaped: boolean } {
  const s = normalizeSlashes(p ?? '');
  if (!s || s.startsWith('/')) return { path: '', escaped: false };
  const out: string[] = [];
  let escaped = false;
  for (const seg of s.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (out.length > 0 && out[out.length - 1] !== '..') out.pop();
      else {
        escaped = true;
        out.push('..');
      }
    } else {
      out.push(seg);
    }
  }
  return { path: out.join('/'), escaped };
}

function relativeFromBase(targetAbs: string, baseAbs: string): string | null {
  if (baseAbs === '/') return targetAbs === '/' ? '' : targetAbs.slice(1);
  if (targetAbs === baseAbs) return '';
  if (targetAbs.startsWith(`${baseAbs}/`)) return targetAbs.slice(baseAbs.length + 1);
  return null;
}

function indexRows<R extends { path: string }>(rows: readonly R[]): IndexedRow<R>[] {
  const out: IndexedRow<R>[] = [];
  for (const row of rows) {
    const raw = normalizeSlashes(row.path);
    const norm = raw.startsWith('/') ? raw.replace(/^\/+/, '') : normalizeRelativePath(raw).path;
    if (norm) out.push({ row, norm });
  }
  return out;
}

function findExact<R extends { path: string }>(indexed: readonly IndexedRow<R>[], target: string): IndexedRow<R> | null {
  if (!target) return null;
  for (const entry of indexed) {
    if (entry.norm === target) return entry;
  }
  return null;
}

function sortAndDedup<R extends { path: string }>(entries: readonly IndexedRow<R>[]): IndexedRow<R>[] {
  const sorted = [...entries].sort((a, b) => (a.norm < b.norm ? -1 : a.norm > b.norm ? 1 : 0));
  const seen = new Set<string>();
  const unique: IndexedRow<R>[] = [];
  for (const entry of sorted) {
    if (!seen.has(entry.norm)) {
      seen.add(entry.norm);
      unique.push(entry);
    }
  }
  return unique;
}

function suffixMatches<R extends { path: string }>(
  indexed: readonly IndexedRow<R>[],
  target: string,
  allowWantLonger: boolean,
): IndexedRow<R>[] {
  if (!target) return [];
  const hits: IndexedRow<R>[] = [];
  for (const entry of indexed) {
    if (entry.norm.endsWith(`/${target}`) || (allowWantLonger && target.endsWith(`/${entry.norm}`))) {
      hits.push(entry);
    }
  }
  return sortAndDedup(hits);
}

function resolveFromHits<R extends { path: string }>(wantLabel: string, hits: readonly IndexedRow<R>[]): FocusResolution<R> {
  if (hits.length === 0) return { kind: 'none' };
  if (hits.length === 1) return { kind: 'suffix', row: hits[0].row, resolvedPath: hits[0].norm };
  return { kind: 'ambiguous', want: wantLabel, candidates: hits.map((h) => h.row) };
}

function resolveRelativeUnscoped<R extends { path: string }>(
  indexed: readonly IndexedRow<R>[],
  wantLabel: string,
  target: string,
  allowWantLonger: boolean,
): FocusResolution<R> {
  const exact = findExact(indexed, target);
  if (exact) return { kind: 'exact', row: exact.row, resolvedPath: exact.norm };
  return resolveFromHits(wantLabel, suffixMatches(indexed, target, allowWantLonger));
}

/** Whether the ask is done: shown, or the list for THIS thread's repo has
 *  loaded and the file is not in it. Rows still loading, or left over from
 *  another repo, never consume it. */
export function focusSettled(o: { hit: boolean; loading: boolean; loadedFor: string | null; repoId: string | null }): boolean {
  return o.hit || (!o.loading && o.repoId !== null && o.loadedFor === o.repoId);
}

/** Deterministically resolve `want` against `rows` using repository root and
 *  thread `cwd` when known. Exact path matches across all rows always take
 *  precedence over suffix matches regardless of row order; multiple
 *  suffix-only hits return `{ kind: 'ambiguous', candidates }`. */
export function resolveFocusRow<R extends { path: string }>(
  rows: readonly R[],
  want: string | null,
  ctx?: FocusContext,
): FocusResolution<R> {
  const raw = normalizeSlashes(want ?? '');
  if (!raw || rows.length === 0) return { kind: 'none' };

  const indexed = indexRows(rows);
  if (indexed.length === 0) return { kind: 'none' };

  const repoAbs = normalizeAbsolutePath(ctx?.repoPath);
  const cwdAbs = normalizeAbsolutePath(ctx?.cwd);

  // 1. Absolute `want` path
  if (raw.startsWith('/')) {
    const wantAbs = normalizeAbsolutePath(raw);
    if (!wantAbs) return { kind: 'none' };

    if (repoAbs) {
      const relToRepo = relativeFromBase(wantAbs, repoAbs);
      if (relToRepo !== null) {
        if (!relToRepo) return { kind: 'none' };
        const exact = findExact(indexed, relToRepo);
        return exact ? { kind: 'exact', row: exact.row, resolvedPath: exact.norm } : { kind: 'none' };
      }

      // If `cwd` is on a disjoint path (e.g. symlinked mount) and contains
      // `want`, fall back to `cwd`-relative matching; if `cwd` shares a tree
      // with `repoPath` (or is absent), `want` is strictly outside this repo.
      const sameTree =
        cwdAbs !== null &&
        (relativeFromBase(cwdAbs, repoAbs) !== null || relativeFromBase(repoAbs, cwdAbs) !== null);
      if (cwdAbs && !sameTree) {
        const relToCwd = relativeFromBase(wantAbs, cwdAbs);
        if (relToCwd) return resolveRelativeUnscoped(indexed, raw, relToCwd, true);
      }
      return { kind: 'none' };
    }

    // No `repoPath`: try `cwd` if known, else suffix-match the absolute path.
    if (cwdAbs) {
      const relToCwd = relativeFromBase(wantAbs, cwdAbs);
      if (relToCwd) return resolveRelativeUnscoped(indexed, raw, relToCwd, true);
    }
    const hits = sortAndDedup(indexed.filter((entry) => wantAbs.endsWith(`/${entry.norm}`)));
    return resolveFromHits(raw, hits);
  }

  // 2. Relative `want` path
  const directRel = normalizeRelativePath(raw);

  if (repoAbs && cwdAbs) {
    const cwdInRepo = relativeFromBase(cwdAbs, repoAbs);
    const repoInCwd = cwdInRepo === null ? relativeFromBase(repoAbs, cwdAbs) : null;

    if (cwdInRepo !== null || repoInCwd !== null) {
      const resolvedAbs = normalizeAbsolutePath(`${cwdAbs}/${raw}`);
      const relFromCwdToRepo = resolvedAbs ? relativeFromBase(resolvedAbs, repoAbs) : null;

      // Path resolved via `cwd` lies outside the active repository (e.g.
      // `../../other` or a sibling nested checkout).
      if (relFromCwdToRepo === null) return { kind: 'none' };
      if (!relFromCwdToRepo) return { kind: 'none' };

      // Exact match 1: path resolved from `cwd` relative to `repoPath`.
      const exactCwd = findExact(indexed, relFromCwdToRepo);
      if (exactCwd) return { kind: 'exact', row: exactCwd.row, resolvedPath: exactCwd.norm };

      // Exact match 2: when `cwd` is a strict subfolder of `repoPath`, also
      // check whether the caller already supplied a repo-relative path.
      if (cwdInRepo && !directRel.escaped && directRel.path && directRel.path !== relFromCwdToRepo) {
        const exactRepo = findExact(indexed, directRel.path);
        if (exactRepo) return { kind: 'exact', row: exactRepo.row, resolvedPath: exactRepo.norm };
      }

      // Suffix fallback (only after all exact checks failed): never strip a
      // directory prefix off `want` to match a shallower repo path.
      if (cwdInRepo && !directRel.escaped && directRel.path) {
        const scopedRows = indexed.filter((entry) => entry.norm.startsWith(`${cwdInRepo}/`));
        const scopedHits = suffixMatches(scopedRows, directRel.path, false);
        if (scopedHits.length > 0) return resolveFromHits(raw, scopedHits);
        return resolveFromHits(raw, suffixMatches(indexed, directRel.path, false));
      }

      return resolveFromHits(raw, suffixMatches(indexed, relFromCwdToRepo, false));
    }

    // `cwd` and `repoPath` are disjoint (e.g. symlinked checkout).
    if (!directRel.path || directRel.escaped) return { kind: 'none' };
    return resolveRelativeUnscoped(indexed, raw, directRel.path, true);
  }

  if (!directRel.path || directRel.escaped) return { kind: 'none' };

  if (repoAbs) {
    return resolveRelativeUnscoped(indexed, raw, directRel.path, false);
  }

  // Neither `repoPath` nor `cwd` (or only `cwd` with a relative path):
  // exact match across all rows first, then bidirectional suffix fallback.
  return resolveRelativeUnscoped(indexed, raw, directRel.path, true);
}

export type FocusAction<R extends { path: string }> =
  | { kind: 'select'; row: R }
  | { kind: 'ask'; want: string; candidates: R[] }
  | { kind: 'drop' }
  | { kind: 'wait' };

/** Decide how the Changes tab should handle `threads.changesFocus`:
 *  - Wait while rows belong to another repo or haven't loaded for this repo.
 *  - Select an exact match immediately once this repo's rows are present.
 *  - Wait until loading settles before accepting a suffix match, asking the
 *    user on ambiguous suffix hits, or dropping an unmatched request. */
export function planFocusAction<R extends { path: string }>(o: {
  rows: readonly R[];
  want: string | null;
  repoPath?: string | null;
  cwd?: string | null;
  repoId: string | null;
  loadedFor: string | null;
  loading: boolean;
}): FocusAction<R> {
  if (!o.want) return { kind: 'wait' };
  const rowsFromThisRepo = o.repoId !== null && o.loadedFor === o.repoId;
  const listReady = !o.loading && rowsFromThisRepo;

  if (rowsFromThisRepo) {
    const res = resolveFocusRow(o.rows, o.want, { repoPath: o.repoPath, cwd: o.cwd });
    if (res.kind === 'exact') return { kind: 'select', row: res.row };
    if (listReady) {
      if (res.kind === 'suffix') return { kind: 'select', row: res.row };
      if (res.kind === 'ambiguous') return { kind: 'ask', want: res.want, candidates: res.candidates };
    }
  }
  return focusSettled({ hit: false, loading: o.loading, loadedFor: o.loadedFor, repoId: o.repoId })
    ? { kind: 'drop' }
    : { kind: 'wait' };
}

/** Match saved ambiguous candidate paths against the latest row snapshot. */
export function liveCandidates<R extends { path: string }>(
  rows: readonly R[],
  ambiguous: { want: string; paths: readonly string[] } | null,
): { want: string; candidates: R[] } | null {
  if (!ambiguous) return null;
  const byPath = new Map(rows.map((r) => [r.path, r]));
  const candidates = ambiguous.paths.map((p) => byPath.get(p)).filter((c): c is R => c !== undefined);
  return candidates.length > 0 ? { want: ambiguous.want, candidates } : null;
}

/** Convenience wrapper returning the single resolved row, or `null` when
 *  unmatched or ambiguous. */
export function focusRow<R extends { path: string }>(
  rows: readonly R[],
  want: string | null,
  ctx?: FocusContext,
): R | null {
  const res = resolveFocusRow(rows, want, ctx);
  return res.kind === 'exact' || res.kind === 'suffix' ? res.row : null;
}
