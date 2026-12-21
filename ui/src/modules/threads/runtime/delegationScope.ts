// OT-03.06: Show the exact files each delegated task may change, evaluate
// touched files against each task's declared allowlist, and isolate scopes
// strictly per delegated thread/task.

import { plural } from '../../../lib/plural.ts';

export interface DelegatedFileScope {
  taskId: string;
  threadId: string;
  label: string;
  /** Exact normalized repo-relative paths this delegated task may modify. */
  writableFiles: string[];
  /** Optional read-only reference files that must not be modified. */
  readOnlyFiles: string[];
  /** Whether the scope was explicitly constrained vs unrestricted. */
  restricted: boolean;
}

export interface DelegatedScopeAudit {
  taskId: string;
  threadId: string;
  writableFiles: string[];
  readOnlyFiles: string[];
  touchedFiles: string[];
  inScopeFiles: string[];
  outOfScopeFiles: string[];
  readOnlyViolations: string[];
  compliant: boolean;
  badgeText: string;
}

function normalizePath(raw: string, cwd?: string | null, repoPath?: string | null): string | null {
  let clean = raw.trim().replace(/^['"`(\[]+|['"`)\],;:]+$/g, '').replace(/\\/g, '/');
  if (!clean || clean.includes('\0')) return null;
  if (clean.startsWith('./')) clean = clean.slice(2);
  const cleanRepo = repoPath?.trim().replace(/\\/g, '/').replace(/\/+$/, '') ?? '';
  const cleanCwd = cwd?.trim().replace(/\\/g, '/').replace(/\/+$/, '') ?? '';
  if (clean.startsWith('/') && cleanRepo && clean.startsWith(`${cleanRepo}/`)) {
    clean = clean.slice(cleanRepo.length + 1);
  } else if (!clean.startsWith('/') && cleanCwd && cleanRepo && cleanCwd.startsWith(`${cleanRepo}/`)) {
    const sub = cleanCwd.slice(cleanRepo.length + 1);
    if (sub && !clean.startsWith(`${sub}/`)) {
      clean = `${sub}/${clean}`;
    }
  }
  const parts: string[] = [];
  for (const seg of clean.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') return null; // Never allow parent traversal escapes
    parts.push(seg);
  }
  return parts.length > 0 ? parts.join('/') : null;
}

function uniqueNormalized(paths: readonly string[], cwd?: string | null, repoPath?: string | null): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const p of paths) {
    const norm = normalizePath(p, cwd, repoPath);
    if (!norm || seen.has(norm)) continue;
    seen.add(norm);
    out.push(norm);
  }
  return out;
}

const ALLOWED_SECTION_RE = /(?:allowed\s+files?|may\s+(?:only\s+)?(?:change|edit|modify)|file\s+scope|editable\s+files?)\s*:\s*([^\n]+)/gi;
const READONLY_SECTION_RE = /(?:read[-\s]?only\s+files?|do\s+not\s+(?:change|edit|modify)|reference\s+only)\s*:\s*([^\n]+)/gi;
const PATH_TOKEN_RE = /(?:^|[\s,`'(])((?:[A-Za-z0-9._-]+\/)+[A-Za-z0-9._-]+(?:\.[A-Za-z0-9]+)?)(?=$|[\s,`'),;:])/g;

function extractPathsFromClause(clause: string): string[] {
  const out: string[] = [];
  for (const piece of clause.split(/[\s,]+/)) {
    const candidate = piece.replace(/^['"`(\[]+|['"`)\],;:.]+$/g, '');
    if (candidate.includes('/') || /\.[a-z0-9]{1,8}$/i.test(candidate)) {
      if (candidate.length >= 3) out.push(candidate);
    }
  }
  let m: RegExpExecArray | null;
  PATH_TOKEN_RE.lastIndex = 0;
  while ((m = PATH_TOKEN_RE.exec(clause)) !== null) {
    out.push(m[1]);
  }
  return out;
}

/** Derive the exact allowed files for a delegated task from explicit metadata
 *  or structured prompt clauses. */
export function resolveDelegatedFileScope(params: {
  taskId: string;
  threadId: string;
  label: string;
  explicitWritableFiles?: readonly string[] | null;
  explicitReadOnlyFiles?: readonly string[] | null;
  prompt?: string | null;
  cwd?: string | null;
  repoPath?: string | null;
}): DelegatedFileScope {
  const writableRaw: string[] = [...(params.explicitWritableFiles ?? [])];
  const readOnlyRaw: string[] = [...(params.explicitReadOnlyFiles ?? [])];

  if (params.prompt) {
    ALLOWED_SECTION_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = ALLOWED_SECTION_RE.exec(params.prompt)) !== null) {
      writableRaw.push(...extractPathsFromClause(m[1]));
    }
    READONLY_SECTION_RE.lastIndex = 0;
    while ((m = READONLY_SECTION_RE.exec(params.prompt)) !== null) {
      readOnlyRaw.push(...extractPathsFromClause(m[1]));
    }
  }

  const writableFiles = uniqueNormalized(writableRaw, params.cwd, params.repoPath);
  const writableSet = new Set(writableFiles);
  const readOnlyFiles = uniqueNormalized(readOnlyRaw, params.cwd, params.repoPath).filter(
    (p) => !writableSet.has(p),
  );

  return {
    taskId: params.taskId,
    threadId: params.threadId,
    label: params.label,
    writableFiles,
    readOnlyFiles,
    restricted: writableFiles.length > 0 || readOnlyFiles.length > 0,
  };
}

/** Audit a delegated task's actual touched files against its declared scope.
 *  Entries tagged with a different `threadId` are ignored. */
export function evaluateDelegatedFileScope(
  scope: DelegatedFileScope,
  touchedEvents: readonly { threadId: string; path: string }[],
  opts?: { cwd?: string | null; repoPath?: string | null },
): DelegatedScopeAudit {
  const ownTouched = uniqueNormalized(
    touchedEvents.filter((e) => e.threadId === scope.threadId).map((e) => e.path),
    opts?.cwd,
    opts?.repoPath,
  );
  const writableSet = new Set(scope.writableFiles);
  const readOnlySet = new Set(scope.readOnlyFiles);

  const inScopeFiles: string[] = [];
  const outOfScopeFiles: string[] = [];
  const readOnlyViolations: string[] = [];

  for (const path of ownTouched) {
    if (readOnlySet.has(path)) {
      readOnlyViolations.push(path);
      outOfScopeFiles.push(path);
    } else if (!scope.restricted || writableSet.has(path)) {
      inScopeFiles.push(path);
    } else {
      outOfScopeFiles.push(path);
    }
  }

  const compliant = outOfScopeFiles.length === 0 && readOnlyViolations.length === 0;
  const badgeText = !scope.restricted
    ? 'Unrestricted workspace scope'
    : compliant
      ? scope.writableFiles.length === 1
        ? `May change 1 file: ${scope.writableFiles[0]}`
        : `May change ${scope.writableFiles.length} exact files`
      : `${plural(outOfScopeFiles.length, 'out-of-scope file change')}`;

  return {
    taskId: scope.taskId,
    threadId: scope.threadId,
    writableFiles: scope.writableFiles,
    readOnlyFiles: scope.readOnlyFiles,
    touchedFiles: ownTouched,
    inScopeFiles,
    outOfScopeFiles,
    readOnlyViolations,
    compliant,
    badgeText,
  };
}

/** Build a per-thread lookup of delegated task scopes so UI strips and cards
 *  render each child task's exact editable files without sibling bleed. */
export function indexDelegatedScopesByThread(
  scopes: readonly DelegatedFileScope[],
): Map<string, DelegatedFileScope[]> {
  const map = new Map<string, DelegatedFileScope[]>();
  for (const s of scopes) {
    const list = map.get(s.threadId);
    if (list) list.push(s);
    else map.set(s.threadId, [s]);
  }
  return map;
}
