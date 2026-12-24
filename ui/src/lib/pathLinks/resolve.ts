// Path links: turn a path an agent PRINTED (terminal output, chat prose) into
// the file or folder it really names. The printed text is relative to wherever
// the agent was standing, which the UI does not know for sure — a session's
// start folder, a repo root, another registered repo, the workspace folder —
// so a relative path is joined to each candidate root IN ORDER and the first
// one the daemon says exists wins. Nothing is guessed: a path that exists
// nowhere is reported as not found instead of opening a broken viewer.
//
// Pure (no stores, no fetch): the caller hands in the roots and a `stat` /
// batch resolver. lib/pathLinks/open.ts wires it to `POST /fs/resolve`,
// `GET /fs/stat`, the stores and the UI.

export interface PathRef {
  path: string;
  line?: number;
  endLine?: number;
  col?: number;
  endCol?: number;
}

/** One `stat` answer: a definite kind, definitely missing, or no answer
 *  (forbidden / busy / offline — the path may well exist). */
export type StatAnswer = { kind: 'file' | 'dir'; path: string } | 'missing' | 'unknown';
export type StatFn = (path: string) => Promise<StatAnswer>;

export type PathResolution =
  | { found: true; path: string; dir: boolean; line?: number; endLine?: number; col?: number; endCol?: number; verified: boolean; /** Every file the name fits, when more than one. */ matches?: string[] }
  | { found: false; path: string; tried: string[] };

export interface BatchResolveResult {
  candidate: string;
  exists: boolean;
  path?: string;
  is_dir: boolean;
  matches?: string[];
}

export type BatchResolveFn = (req: {
  candidates: string[];
  cwd?: string;
  roots?: string[];
}) => Promise<BatchResolveResult[]>;

/** At most this many candidates are asked about per single-click fallback. */
export const MAX_CANDIDATES = 8;

/** Unified known source, config, doc, and media file extensions. */
export const KNOWN_FILE_EXTS = new Set(
  (
    'ts tsx js jsx mjs cjs mts cts svelte rs go py pyi java kt kts swift ' +
    'c cc cpp cxx h hh hpp hxx cs rb php sh bash zsh fish sql md mdx ' +
    'json jsonc yaml yml toml xml html htm css scss sass less txt log lock ' +
    'env ini cfg conf proto graphql gql vue astro zig lua r dart scala ' +
    'groovy gradle tf hcl dockerfile makefile csv tsv svg png jpg jpeg gif ' +
    'webp avif bmp ico pdf wasm d2 mmd pl pm ex exs erl hs ml mli clj cljs ' +
    'vim nix cmake mk properties plist xib storyboard pbxproj prisma sol ' +
    'tex rst adoc org diff patch map jsonl ndjson ipynb tfvars hbs ejs ' +
    'tmpl tpl jsp csproj sln cshtml razor ps1 bat mp4 mov webm mp3 wav ' +
    'ttf otf woff woff2 zip gz tgz dmg docx xlsx pptx rtf db sqlite http snap'
  ).split(' '),
);

/** Well-known extensionless or canonical filenames recognized even without a dir. */
export const KNOWN_EXTENSIONLESS_NAMES = new Set([
  'Makefile', 'GNUmakefile', 'Dockerfile', 'Containerfile', 'Justfile',
  'Rakefile', 'Gemfile', 'Procfile', 'Vagrantfile', 'Brewfile', 'Podfile',
  'Fastfile', 'Caddyfile', 'Cargo.lock', 'Cargo.toml', 'package.json',
  'go.mod', 'go.sum', 'go.work', 'LICENSE', 'LICENCE', 'README', 'CHANGELOG', 'CONTRIBUTING', 'AUTHORS',
  'NOTICE', 'AGENTS.md', 'CLAUDE.md', 'GEMINI.md', '.gitignore',
  '.gitattributes', '.gitmodules', '.dockerignore', '.editorconfig',
  '.npmrc', '.nvmrc', '.prettierrc', '.eslintrc', '.env', '.env.local',
  '.env.example', '.babelrc', '.zshrc', '.bashrc',
]);

/** Common repo top-level directories for extensionless relative `dir/sub` paths. */
export const KNOWN_TOP_LEVEL_DIRS = new Set([
  'src', 'crates', 'ui', 'apps', 'docs', 'scripts', 'packages', 'libs',
  'cmd', 'internal', 'pkg', 'test', 'tests', 'e2e', 'vendor', 'examples',
  'marketing', 'packaging', '.github', '.claude', '.gemini', '.vscode',
  '.config', 'bin', 'lib', 'include', 'config', 'migrations', 'public',
  'static', 'assets', 'components', 'modules', 'routes', 'pages', 'api',
  'server', 'client', 'web', 'mobile', 'ios', 'android', 'infra', 'deploy',
  'k8s', 'helm', 'terraform', 'docker', 'tools', 'bench', 'benches',
  'fixtures', 'unit',
]);

/** Directory extensions that legitimately appear as parent segments in paths. */
export const DOT_DIR_EXTS = new Set([
  'd', 'app', 'xcodeproj', 'xcworkspace', 'framework', 'bundle', 'kext',
  'plugin', 'prefpane', 'pkg', 'lproj', 'git', 'github', 'vscode', 'claude',
  'gemini', 'cargo', 'config', 'next', 'nuxt', 'svelte-kit', 'cache',
  'venv', 'idea', 'gradle', 'mvn', 'ssh', 'aws', 'gnupg', 'kube', 'docker',
  'otto', 'agents', 'grok', 'local', 'yarn', 'pnpm', 'npm', 'storybook',
  'turbo', 'vercel', 'changeset', 'husky',
]);

// Supports: :12, :12:34, :12-34, :12:3-14:8, #L12, #L12-L34, #L12C4, #L12:4, (12), (12,34), (12, 34)
const LOC_COLON_RANGE = /:([1-9]\d*)(?::([1-9]\d*))?-([1-9]\d*)(?::([1-9]\d*))?$/;
const LOC_COLON = /:([1-9]\d*)(?::([1-9]\d*))?$/;
const LOC_HASH = /#L([1-9]\d*)(?:(?:-L([1-9]\d*))|(?:[C:]([1-9]\d*)))?$/i;
const LOC_PARENS = /\(([1-9]\d*)(?:,\s*([1-9]\d*))?\)$/;

const WRAPPERS: Record<string, string> = {
  '"': '"', "'": "'", '`': '`', '(': ')', '[': ']', '<': '>', '{': '}', '“': '”', '‘': '’',
};

/** Parse trailing line/col/range location suffix from a printed path. */
export function splitLocation(raw: string): PathRef {
  let m = LOC_COLON_RANGE.exec(raw);
  if (m) {
    const path = raw.slice(0, m.index);
    const line = Number(m[1]);
    const col = m[2] ? Number(m[2]) : undefined;
    const endLine = Number(m[3]);
    const endCol = m[4] ? Number(m[4]) : undefined;
    if (path && Number.isSafeInteger(line) && Number.isSafeInteger(endLine)) {
      return { path, line, endLine, col, endCol };
    }
  }
  m = LOC_COLON.exec(raw);
  if (m) {
    const path = raw.slice(0, m.index);
    const line = Number(m[1]);
    const col = m[2] ? Number(m[2]) : undefined;
    if (path && Number.isSafeInteger(line) && (col === undefined || Number.isSafeInteger(col))) {
      return { path, line, col };
    }
  }
  m = LOC_HASH.exec(raw);
  if (m) {
    const path = raw.slice(0, m.index);
    const line = Number(m[1]);
    const endLine = m[2] ? Number(m[2]) : undefined;
    const col = m[3] ? Number(m[3]) : undefined;
    if (path && Number.isSafeInteger(line)) {
      return { path, line, endLine, col };
    }
  }
  m = LOC_PARENS.exec(raw);
  if (m) {
    const path = raw.slice(0, m.index);
    const line = Number(m[1]);
    const col = m[2] ? Number(m[2]) : undefined;
    if (path && Number.isSafeInteger(line)) {
      return { path, line, col };
    }
  }
  return { path: raw };
}

/** True when any NON-FINAL path segment ends in a known file extension
 *  (e.g. `Icon.svelte/VirtualList/.../keys.ts` or `foo.ts/bar.ts`), excluding
 *  known directory extensions like `.app`, `.d`, `.xcodeproj`, `.github`. */
export function hasFileExtParentSegment(candidate: string): boolean {
  const trimmed = candidate.replace(/\/+$/, '');
  // A list in prose never starts at a root: `~/go/src/bitbucket.org/x.go`.
  if (!trimmed.includes('/') || /^(?:~?\/|\.{1,2}\/)/.test(trimmed)) return false;
  const parts = trimmed.split('/');
  for (let i = 0; i < parts.length - 1; i++) {
    const seg = parts[i];
    if (!seg || seg === '.' || seg === '..' || seg === '~') continue;
    const dot = seg.lastIndexOf('.');
    // Leading-dot hidden dirs (`.github`, `.config`, `.git`) have dot === 0.
    if (dot <= 0 || dot === seg.length - 1) continue;
    const ext = seg.slice(dot + 1).toLowerCase();
    if (DOT_DIR_EXTS.has(ext)) continue;
    if (KNOWN_FILE_EXTS.has(ext)) return true;
  }
  return false;
}

/** Strip git-diff `a/` or `b/` prefix when present. */
export function stripGitDiffPrefix(path: string): string | null {
  if ((path.startsWith('a/') || path.startsWith('b/')) && path.length > 2) {
    return path.slice(2);
  }
  return null;
}

function hasKnownFileExtension(name: string): boolean {
  if (KNOWN_EXTENSIONLESS_NAMES.has(name)) return true;
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || dot === name.length - 1) return false;
  return KNOWN_FILE_EXTS.has(name.slice(dot + 1).toLowerCase());
}

/** Version tags, numbers, fractions, prose slash-alternatives, shell ops and
 *  intermediate file-ext paths read like paths but never are. */
export function looksLikeNonPath(path: string, opts: { verified?: boolean } = {}): boolean {
  const trailingSlash = path.length > 1 && path.endsWith('/');
  const p = path.replace(/\/+$/, '');
  if (!p) return true;
  // Shell / code operators or illegal punctuation inside a path token.
  if (/(?:&&|\|\||->|=>|::|[│|<>=;"])/.test(p)) return true;
  if (/^v?\d+(?:\.\d+)+(?:[-+][\w.-]+)?$/i.test(p)) return true; // v0.2.2, 1.2.3, 1.0.0-rc.1
  // Fractions, ratios, ranges, HTTP codes, dates: 1/2, 0/10, 4-5/10, 200/404, 2026/12/03
  if (/^\d+(?:-\d+)?(?:\/\d+(?:-\d+)?)+$/.test(p)) return true;
  if (/^[a-z][a-z\d+.-]*:/i.test(p)) return true; // any scheme (mailto:, javascript:, http:)
  // A host without a scheme (example.com/a, www.x.io, docs.rs/x): not a local path.
  // Keep bare local Rust files (`foo.rs`) and macOS `.app` bundles (`My.app/Contents/...`).
  if (!/^[~./]/.test(p) && /^(?:www\.)?[a-z\d-]+(?:\.[a-z\d-]+)*\.(?:com|org|net|io|dev|app|ai|co|gov|edu|rs)(?:\/|:\d|$)/i.test(p)) {
    const isRustFile = /\.rs$/i.test(p) && !p.includes('/') && !/^www\./i.test(p);
    const isMacAppBundle = /^[^/]+\.app(?:\/Contents(?:\/|$)|$)/.test(p) && !/^www\./i.test(p);
    if (!isRustFile && !isMacAppBundle) return true;
  }
  if (hasFileExtParentSegment(path)) return true;

  if (!opts.verified && p.includes('/')) {
    const rooted = p.startsWith('/') || p.startsWith('./') || p.startsWith('../') || p.startsWith('~/');
    if (!rooted && !trailingSlash) {
      const segs = p.split('/').filter(Boolean);
      const last = segs[segs.length - 1] ?? '';
      const hasExt = hasKnownFileExtension(last) || /\.[a-z][a-z\d]{0,9}$/i.test(last);
      const hasKnownRoot =
        KNOWN_TOP_LEVEL_DIRS.has(segs[0]) ||
        ((segs[0] === 'a' || segs[0] === 'b') && segs.length >= 3 && KNOWN_TOP_LEVEL_DIRS.has(segs[1]));
      // Reject pure UPPERCASE/acronym slash lists (PRAGMA/WAL/statement-cache, GET/POST, UI/UX, CPU/RAM/GPU, I/O, N/A, A/B, OS/arch).
      const upperCount = segs.filter((s) => /^[A-Z][A-Z0-9_-]*$/.test(s)).length;
      if (!hasExt && !hasKnownRoot && upperCount >= 1) {
        if (upperCount >= 2 || segs.every((s) => s.length <= 12 && /^[A-Za-z0-9_-]+$/.test(s))) {
          return true;
        }
      }
      // Reject unrooted `foo/bar` with no file extension unless it starts with a known top-level dir.
      if (!hasExt && !hasKnownRoot) {
        return true;
      }
    }
  }
  return false;
}

/** Split a slash-separated prose alternative token like
 *  `Icon.svelte/VirtualList/.../keys.ts` or `foo.rs/bar.rs` into plausible
 *  individual file candidates, or `[]` for non-path prose like
 *  `PRAGMA/WAL/statement-cache`, `EventBus/ws_events`, `router/pages`. */
export function splitSlashCandidates(token: string): string[] {
  const trimmed = token.trim();
  if (!trimmed) return [];
  if (hasFileExtParentSegment(trimmed)) {
    const segs = trimmed.split('/').filter(Boolean);
    const out: string[] = [];
    for (const seg of segs) {
      const ref = splitLocation(seg);
      if (hasKnownFileExtension(ref.path) && !looksLikeNonPath(ref.path)) {
        out.push(seg);
      }
    }
    return out;
  }
  if (looksLikeNonPath(trimmed)) return [];
  return [trimmed];
}

/** The path a piece of printed text names: wrappers (quotes, backticks,
 *  brackets) and trailing sentence punctuation dropped, `:line:col` /
 *  `:line-endLine` / `#L12-L34` / `(12,34)` split off. A trailing `/` is kept. */
export function cleanPathRef(raw: string): PathRef | null {
  let text = raw.trim();
  for (let i = 0; i < 3 && text.length >= 2; i++) {
    const close = WRAPPERS[text[0]];
    if (close && text.endsWith(close)) text = text.slice(1, -1).trim();
    else break;
  }
  text = text.replace(/^[("'`[<“‘]+/, '');
  for (let prev = ''; prev !== text; ) {
    prev = text;
    // Strip trailing sentence punctuation first, then unmatched closers —
    // preserving a trailing `(\d+(?:,\s*\d+)?)` location suffix!
    text = text.replace(/[.,;:!?]+$/, '');
    if (!LOC_PARENS.test(text)) {
      text = text.replace(/[)"'`\]>”’]+$/, '');
    } else {
      text = text.replace(/["'`\]>”’]+$/, '');
    }
  }
  if (!text || text.length > 4096 || /[\n\r\0]/.test(text)) return null;
  const loc = splitLocation(text);
  const path = loc.path;
  if (!path || looksLikeNonPath(path)) return null;
  return { path, line: loc.line, endLine: loc.endLine, col: loc.col, endCol: loc.endCol };
}

/** Join a relative path onto a root WITHOUT folding `..` — the daemon
 *  canonicalizes through the real filesystem, and a lexical `a/../b` is wrong
 *  when `a` is a symlink. `./` is dropped (it means the root itself). */
export function joinRoot(root: string, path: string): string {
  const rel = path.replace(/^(?:\.\/)+/, '');
  const base = root.replace(/\/+$/, '');
  if (!rel || rel === '.') return base || '/';
  return `${base}/${rel}`;
}

/** The absolute paths to ask about, in order: an absolute or `~` path is
 *  itself (still verified); a relative one is tried under each root. */
export function candidatePaths(path: string, roots: readonly (string | null | undefined)[]): string[] {
  const trimmed = path.length > 1 ? path.replace(/\/+$/, '') : path;
  if (trimmed.startsWith('/') || trimmed === '~' || trimmed.startsWith('~/')) return [trimmed];
  const out: string[] = [];
  for (const root of roots) {
    if (!root || !(root.startsWith('/') || root.startsWith('~'))) continue;
    const candidate = joinRoot(root, trimmed);
    if (!out.includes(candidate)) out.push(candidate);
    if (out.length >= MAX_CANDIDATES) break;
  }
  return out;
}

/** Root folders, deduped in order, without the empty ones. */
export function orderRoots(...groups: readonly (readonly (string | null | undefined)[])[]): string[] {
  const out: string[] = [];
  for (const group of groups) for (const r of group) {
    const root = r ? (r.length > 1 ? r.replace(/\/+$/, '') : r) : '';
    if (root && !out.includes(root)) out.push(root);
  }
  return out;
}

/** The first candidate that exists. All candidates of a batch are asked at
 *  once (a click must not wait N round trips), but ORDER decides the winner.
 *  Also tries git-diff `a/`/`b/` stripped fallback for relative paths. */
export async function resolvePathRef(
  ref: PathRef,
  roots: readonly string[],
  stat: StatFn,
  more?: () => Promise<readonly string[]>,
): Promise<PathResolution> {
  const tried: string[] = [];
  let unknown: string | null = null;
  const dirHint = ref.path.length > 1 && ref.path.endsWith('/');
  const diffFallback = stripGitDiffPrefix(ref.path);
  const check = async (batch: string[]): Promise<PathResolution | null> => {
    const fresh = batch.filter((p) => !tried.includes(p)).slice(0, MAX_CANDIDATES - tried.length);
    if (fresh.length === 0) return null;
    tried.push(...fresh);
    const answers = await Promise.all(fresh.map((p) => stat(p).catch((): StatAnswer => 'unknown')));
    for (let i = 0; i < fresh.length; i++) {
      const a = answers[i];
      if (a === 'unknown') unknown ??= fresh[i];
      else if (a !== 'missing') {
        if (dirHint && a.kind !== 'dir') continue;
        return {
          found: true,
          path: a.path || fresh[i],
          dir: a.kind === 'dir',
          line: ref.line,
          endLine: ref.endLine,
          col: ref.col,
          endCol: ref.endCol,
          verified: true,
        };
      }
    }
    return null;
  };
  const candidatesFor = (rs: readonly string[]) => {
    const primary = candidatePaths(ref.path, rs);
    if (!diffFallback || primary.length >= MAX_CANDIDATES) return primary;
    return [...primary, ...candidatePaths(diffFallback, rs).filter((p) => !primary.includes(p))].slice(0, MAX_CANDIDATES);
  };
  const first = await check(candidatesFor(roots));
  if (first) return first;
  const absolute = candidatePaths(ref.path, []).length > 0;
  if (more && !absolute && tried.length < MAX_CANDIDATES) {
    const extra = await more().catch(() => [] as string[]);
    const hit = await check(candidatesFor(extra));
    if (hit) return hit;
  }
  if (unknown) {
    return {
      found: true,
      path: unknown,
      dir: dirHint,
      line: ref.line,
      endLine: ref.endLine,
      col: ref.col,
      endCol: ref.endCol,
      verified: false,
    };
  }
  return { found: false, path: ref.path, tried };
}

/** 512-entry LRU cache + in-flight request deduplication for batched
 *  `POST /api/v1/fs/resolve` verification. */
export const RESOLVE_CACHE_MAX = 512;
export const RESOLVE_HIT_TTL_MS = 15_000;
/** Short: a miss is not marked as a link, and agents name files they are
 *  about to write. */
export const RESOLVE_MISS_TTL_MS = 10_000;

interface CacheEntry {
  at: number;
  result: BatchResolveResult;
}

export class PathResolveCache {
  private entries = new Map<string, CacheEntry>();
  private inflight = new Map<string, Promise<BatchResolveResult>>();
  private readonly maxEntries: number;
  private readonly now: () => number;

  constructor(maxEntries = RESOLVE_CACHE_MAX, now: () => number = () => Date.now()) {
    this.maxEntries = maxEntries;
    this.now = now;
  }

  /** `scope`: what else the answer depends on (the session that asked). */
  private key(cwd: string, roots: readonly string[], candidate: string, scope: string): string {
    return `${scope}\0${cwd}\0${roots.join('\x1f')}\0${candidate}`;
  }

  getCached(cwd: string, roots: readonly string[], candidate: string, scope = ''): BatchResolveResult | null {
    const k = this.key(cwd, roots, candidate, scope);
    const hit = this.entries.get(k);
    if (!hit) return null;
    const ttl = hit.result.exists ? RESOLVE_HIT_TTL_MS : RESOLVE_MISS_TTL_MS;
    if (this.now() - hit.at >= ttl) {
      this.entries.delete(k);
      return null;
    }
    // LRU touch
    this.entries.delete(k);
    this.entries.set(k, hit);
    return hit.result;
  }

  private put(k: string, result: BatchResolveResult): void {
    this.entries.delete(k);
    this.entries.set(k, { at: this.now(), result });
    while (this.entries.size > this.maxEntries) {
      const oldest = this.entries.keys().next().value;
      if (oldest === undefined) break;
      this.entries.delete(oldest);
    }
  }

  clear(): void {
    this.entries.clear();
    this.inflight.clear();
  }

  /** Verify a batch of candidates with LRU caching and in-flight deduplication. */
  async resolveBatch(
    candidates: readonly string[],
    opts: { cwd?: string; roots?: readonly string[]; batchResolve: BatchResolveFn; retryMiss?: boolean; scope?: string },
  ): Promise<Map<string, BatchResolveResult>> {
    const cwd = (opts.cwd ?? '').replace(/\/+$/, '');
    const roots = orderRoots(opts.roots ?? []);
    const scope = opts.scope ?? '';
    const out = new Map<string, BatchResolveResult>();
    const unique = Array.from(new Set(candidates.filter(Boolean)));
    const waitPromises: [string, Promise<BatchResolveResult>][] = [];
    const toFetch: string[] = [];

    for (const cand of unique) {
      const cached = this.getCached(cwd, roots, cand, scope);
      if (cached && (cached.exists || !opts.retryMiss)) {
        out.set(cand, cached);
        continue;
      }
      const k = this.key(cwd, roots, cand, scope);
      const pending = this.inflight.get(k);
      if (pending) {
        waitPromises.push([cand, pending]);
      } else {
        toFetch.push(cand);
      }
    }

    if (toFetch.length > 0) {
      // Split into chunks of 128 (backend cap) and execute with bounded parallelism (concurrency = 3).
      const resolvers = new Map<string, (r: BatchResolveResult) => void>();
      for (const cand of toFetch) {
        const k = this.key(cwd, roots, cand, scope);
        const p = new Promise<BatchResolveResult>((resolve) => {
          resolvers.set(cand, resolve);
        });
        this.inflight.set(k, p);
        waitPromises.push([cand, p]);
      }
      const chunks: string[][] = [];
      for (let i = 0; i < toFetch.length; i += 128) {
        chunks.push(toFetch.slice(i, i + 128));
      }
      const MAX_PARALLEL_CHUNKS = 3;
      let cursor = 0;
      const runWorker = async (): Promise<void> => {
        while (cursor < chunks.length) {
          const chunk = chunks[cursor++];
          try {
            const results = await opts.batchResolve({
              candidates: chunk,
              cwd: cwd || undefined,
              roots,
            });
            const byCand = new Map(results.map((r) => [r.candidate, r]));
            for (const cand of chunk) {
              const res = byCand.get(cand) ?? { candidate: cand, exists: false, is_dir: false };
              const k = this.key(cwd, roots, cand, scope);
              this.put(k, res);
              this.inflight.delete(k);
              resolvers.get(cand)?.(res);
            }
          } catch {
            for (const cand of chunk) {
              const res: BatchResolveResult = { candidate: cand, exists: false, is_dir: false };
              const k = this.key(cwd, roots, cand, scope);
              this.inflight.delete(k);
              resolvers.get(cand)?.(res);
            }
          }
        }
      };
      const workerCount = Math.min(MAX_PARALLEL_CHUNKS, chunks.length);
      await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
    }

    if (waitPromises.length > 0) {
      const settled = await Promise.all(waitPromises.map(([, p]) => p));
      for (let i = 0; i < waitPromises.length; i++) {
        out.set(waitPromises[i][0], settled[i]);
      }
    }
    return out;
  }
}

/** "Looked in 3 folders" — the not-found toast's detail (a count, not a wall). */
export function notFoundDetail(res: { path: string; tried: string[] }): string {
  const n = res.tried.length;
  if (n === 0) return 'No folder is known for this session to look in.';
  if (n === 1) return `Looked for it at ${res.tried[0]}.`;
  return `Looked in ${n} places (the session’s folders, its repositories, the workspace folder).`;
}
