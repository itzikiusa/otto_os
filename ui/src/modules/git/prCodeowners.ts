// CODEOWNERS parser, path normalization, glob pattern compiler/matcher, and
// repository CODEOWNERS loader (shared by prReviewerCoverage.ts, OT-14.02).
import type { RepoFileAtRevResp } from '../../lib/api/types';
import { lsGet, lsSet } from '../../lib/storage.ts';

export interface OwnershipRule {
  line: number;
  pattern: string;
  /** Canonical owner handles (e.g. `@alice`, `@acme/payments`, `bob@co.io`). Empty = explicitly unowned. */
  owners: string[];
}

export const CODEOWNERS_PATHS: readonly string[] = [
  '.github/CODEOWNERS',
  'CODEOWNERS',
  'docs/CODEOWNERS',
  '.gitlab/CODEOWNERS',
];

const CUSTOM_RULES_PREFIX = 'otto_pr_codeowners_v1:';
const MAX_CODEOWNERS_BYTES = 128 * 1024;

/** Normalize a file path to forward-slash repo-relative form with no leading slash. */
export function normalizeRepoPath(p: string): string {
  return p
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '')
    .replace(/^\/+/, '')
    .replace(/\/{2,}/g, '/');
}

/** Normalize an owner handle for case-insensitive comparison (`@Alice` -> `alice`, `@Org/Team` -> `org/team`). */
export function normalizeOwnerKey(handle: string): string {
  return handle.trim().replace(/^@+/, '').toLowerCase();
}

/** Format a handle canonically (`alice` -> `@alice`, preserving emails). */
export function canonicalOwnerHandle(raw: string): string {
  const t = raw.trim();
  if (!t) return '';
  if (t.startsWith('@') || t.includes('@')) return t;
  return `@${t}`;
}

/** Split one CODEOWNERS line into tokens while honoring `\ ` escaped spaces and `#` comments. */
function tokenizeCodeownersLine(line: string): string[] {
  const tokens: string[] = [];
  let cur = '';
  let escaped = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (escaped) {
      cur += ch;
      escaped = false;
      continue;
    }
    if (ch === '\\') {
      escaped = true;
      continue;
    }
    if (ch === '#') break;
    if (ch === ' ' || ch === '\t') {
      if (cur.length > 0) {
        tokens.push(cur);
        cur = '';
      }
      continue;
    }
    cur += ch;
  }
  if (escaped) cur += '\\';
  if (cur.length > 0) tokens.push(cur);
  return tokens;
}

/** Parse a GitHub/GitLab CODEOWNERS file into ordered ownership rules. */
export function parseCodeowners(text: string): OwnershipRule[] {
  const rules: OwnershipRule[] = [];
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    if (/^\^?\[[^\]]+\](?:\[\d+\])?/.test(trimmed)) continue;
    const tokens = tokenizeCodeownersLine(trimmed);
    if (tokens.length === 0) continue;
    const [pattern, ...rawOwners] = tokens;
    const owners: string[] = [];
    const seen = new Set<string>();
    for (const raw of rawOwners) {
      const canon = canonicalOwnerHandle(raw);
      const key = normalizeOwnerKey(canon);
      if (!key || seen.has(key)) continue;
      seen.add(key);
      owners.push(canon);
    }
    rules.push({ line: i + 1, pattern, owners });
  }
  return rules;
}

function escapeRegExpChar(ch: string): string {
  return /[.+^${}()|[\]\\]/.test(ch) ? `\\${ch}` : ch;
}

/** Convert a glob fragment (single or multi-segment) to regex source. */
function globToRegexSource(glob: string): string {
  let out = '';
  let i = 0;
  while (i < glob.length) {
    const ch = glob[i];
    if (ch === '*') {
      if (glob[i + 1] === '*') {
        while (glob[i] === '*') i++;
        if (glob[i] === '/') {
          out += '(?:.*/)?';
          i++;
        } else {
          out += '.*';
        }
        continue;
      }
      out += '[^/]*';
      i++;
      continue;
    }
    if (ch === '?') {
      out += '[^/]';
      i++;
      continue;
    }
    if (ch === '[') {
      const close = glob.indexOf(']', i + 1);
      if (close > i + 1) {
        let body = glob.slice(i + 1, close);
        if (body.startsWith('!')) body = `^${body.slice(1)}`;
        out += `[${body}]`;
        i = close + 1;
        continue;
      }
    }
    out += escapeRegExpChar(ch);
    i++;
  }
  return out;
}

/** Compile a CODEOWNERS pattern into a RegExp matching normalized repo-relative file paths. */
function compileOwnershipPattern(rawPattern: string): RegExp {
  let pat = rawPattern.trim().replace(/\\/g, '/');
  if (pat === '' || pat === '*' || pat === '**' || pat === '/**' || pat === '/') {
    return /^.+$/;
  }

  const trailingSlash = pat.endsWith('/');
  if (trailingSlash) pat = pat.replace(/\/+$/, '');

  const leadingSlash = pat.startsWith('/');
  if (leadingSlash) pat = pat.replace(/^\/+/, '');

  const anchored = leadingSlash || pat.includes('/');
  const body = globToRegexSource(pat);

  if (trailingSlash) {
    return anchored ? new RegExp(`^${body}/.+$`) : new RegExp(`^(?:.*/)?${body}/.+$`);
  }
  if (anchored) {
    return new RegExp(`^${body}(?:/.*)?$`);
  }
  return new RegExp(`^(?:.*/)?${body}(?:/.*)?$`);
}

const patternCache = new Map<string, RegExp>();

/** Test whether a CODEOWNERS pattern matches a repo-relative file path. */
export function matchOwnershipPattern(pattern: string, filePath: string): boolean {
  const norm = normalizeRepoPath(filePath);
  if (!norm) return false;
  let re = patternCache.get(pattern);
  if (!re) {
    re = compileOwnershipPattern(pattern);
    if (patternCache.size > 512) patternCache.clear();
    patternCache.set(pattern, re);
  }
  return re.test(norm);
}

/** Find the last matching CODEOWNERS rule for `filePath` (CODEOWNERS last-match-wins semantics). */
export function matchLastRule(rules: readonly OwnershipRule[], filePath: string): OwnershipRule | null {
  let winner: OwnershipRule | null = null;
  for (let i = 0; i < rules.length; i++) {
    if (matchOwnershipPattern(rules[i].pattern, filePath)) {
      winner = rules[i];
    }
  }
  return winner;
}

export interface CodeownersBranchHint {
  name: string;
  is_remote?: boolean;
  commit_sha?: string | null;
}

export type CodeownersLoadOutcome =
  | { status: 'found'; path: string; content: string; rev: string }
  | { status: 'missing'; rev: string }
  | { status: 'rev_unavailable'; requestedRev: string; reason: string };

/**
 * Resolve the authoritative local revision for reading CODEOWNERS on a PR's target
 * branch. Prefers an explicit forge `baseSha`, then the remote-tracking ref
 * (`origin/<target>`) ahead of a potentially stale local `<target>` branch.
 */
export function resolveCodeownersTargetRevs(opts: {
  targetBranch?: string | null;
  baseSha?: string | null;
  headSha?: string | null;
  branches?: readonly CodeownersBranchHint[] | null;
}): { candidates: string[]; preferredRev: string; revAvailable: boolean | null } {
  const target = (opts.targetBranch ?? '').trim();
  const baseSha = (opts.baseSha ?? '').trim();
  const headSha = (opts.headSha ?? '').trim();
  const branches = opts.branches ?? null;
  const candidates: string[] = [];
  const push = (r: string) => {
    const t = r.trim();
    if (t && !candidates.includes(t)) candidates.push(t);
  };

  if (baseSha) push(baseSha);

  let revAvailable: boolean | null = null;
  if (target) {
    const cleanTarget = target.replace(/^refs\/heads\//, '').replace(/^refs\/remotes\//, '');
    const isAlreadyRemote = /^[^/]+\//.test(cleanTarget) &&
      (branches?.some((b) => b.is_remote && b.name === cleanTarget) ?? false);

    if (branches) {
      // Prefer remote-tracking `origin/<target>` (or any matching `<remote>/<target>`)
      // over a local `<target>` branch, which may be absent or behind the forge.
      const remoteExact = branches.find(
        (b) => b.is_remote && (b.name === `origin/${cleanTarget}` || b.name === cleanTarget),
      ) ?? branches.find(
        (b) => b.is_remote && b.name.endsWith(`/${cleanTarget}`),
      );
      const localExact = branches.find(
        (b) => !b.is_remote && b.name === cleanTarget,
      );
      if (remoteExact) {
        if (remoteExact.commit_sha) push(remoteExact.commit_sha);
        push(remoteExact.name);
        revAvailable = true;
      } else if (localExact) {
        if (localExact.commit_sha) push(localExact.commit_sha);
        push(localExact.name);
        revAvailable = true;
      } else if (!baseSha) {
        revAvailable = false;
      }
    } else {
      if (!isAlreadyRemote) {
        push(`origin/${cleanTarget}`);
      }
      push(cleanTarget);
    }
  } else if (headSha) {
    push(headSha);
  } else {
    push('HEAD');
  }

  return {
    candidates,
    preferredRev: candidates[0] ?? (target || headSha || 'HEAD'),
    revAvailable,
  };
}

/**
 * Load CODEOWNERS text from the repository at the resolved target revision,
 * distinguishing an unavailable local target revision from a genuinely missing
 * CODEOWNERS file at an available revision.
 */
export async function loadRepoCodeownersDetailed(
  get: <T = unknown>(url: string) => Promise<T>,
  repoId: string,
  opts: {
    targetBranch?: string | null;
    baseSha?: string | null;
    headSha?: string | null;
    branches?: readonly CodeownersBranchHint[] | null;
  },
): Promise<CodeownersLoadOutcome> {
  let branches = opts.branches ?? null;
  if (branches === null && opts.targetBranch) {
    const fetched = await get<CodeownersBranchHint[]>(
      `/repos/${encodeURIComponent(repoId)}/branches`,
    ).catch(() => null);
    if (Array.isArray(fetched)) branches = fetched;
  }

  const resolved = resolveCodeownersTargetRevs({ ...opts, branches });
  if (resolved.revAvailable === false || resolved.candidates.length === 0) {
    return {
      status: 'rev_unavailable',
      requestedRev: opts.targetBranch?.trim() || resolved.preferredRev,
      reason: `Target revision "${opts.targetBranch?.trim() || resolved.preferredRev}" is not available locally. Fetch the target branch to evaluate CODEOWNERS.`,
    };
  }

  let anyTransportError = false;
  let anyRevisionResolved = resolved.revAvailable === true;

  for (const rev of resolved.candidates) {
    let revHadNonErrorReply = false;
    for (const p of CODEOWNERS_PATHS) {
      const url = `/repos/${encodeURIComponent(repoId)}/file?path=${encodeURIComponent(p)}&rev=${encodeURIComponent(rev)}`;
      try {
        const res = await get<RepoFileAtRevResp>(url);
        if (res && typeof res.exists === 'boolean') {
          revHadNonErrorReply = true;
          if (res.exists && !res.binary && !res.truncated && typeof res.content === 'string') {
            if (new Blob([res.content]).size <= MAX_CODEOWNERS_BYTES) {
              return { status: 'found', path: p, content: res.content, rev };
            }
          }
        }
      } catch {
        anyTransportError = true;
      }
    }
    if (revHadNonErrorReply) {
      anyRevisionResolved = true;
      // This resolved revision has no CODEOWNERS at any standard path; do not
      // silently fall back to an older/stale local branch with different owners.
      return { status: 'missing', rev };
    }
  }

  if (!anyRevisionResolved && anyTransportError) {
    return {
      status: 'rev_unavailable',
      requestedRev: resolved.preferredRev,
      reason: `Couldn’t read target revision "${resolved.preferredRev}" locally.`,
    };
  }
  return { status: 'missing', rev: resolved.preferredRev };
}

/** Load CODEOWNERS text from the repository at `rev` using standard provider lookup order. */
export async function loadRepoCodeowners(
  get: (url: string) => Promise<RepoFileAtRevResp>,
  repoId: string,
  rev: string,
): Promise<{ path: string; content: string } | null> {
  const out = await loadRepoCodeownersDetailed(
    get as <T = unknown>(url: string) => Promise<T>,
    repoId,
    { targetBranch: rev },
  );
  return out.status === 'found' ? { path: out.path, content: out.content } : null;
}

export function loadCustomCodeowners(repoId: string): string {
  return lsGet(`${CUSTOM_RULES_PREFIX}${repoId}`) ?? '';
}

export function saveCustomCodeowners(repoId: string, text: string): void {
  lsSet(`${CUSTOM_RULES_PREFIX}${repoId}`, text);
}
