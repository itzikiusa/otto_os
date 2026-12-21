import { safeJsonParse } from './safeJson.ts';
// Command search shared by the ⌘K palette and the floating bar: fuzzy match
// over title + keywords + group, boosted by frecency (how often and how
// recently a command was run). Pure except for the guarded localStorage
// read/write helpers, so the ranking is unit-tested (unit/floatingBar.test.ts).

// The fuzzy matcher lives here so this module has
// no imports and runs under Node's type stripping in unit tests.

export interface FuzzyResult {
  score: number;
  /** indices of matched chars in the haystack (for highlighting) */
  indices: number[];
}

export function fuzzyMatch(needle: string, haystack: string): FuzzyResult | null {
  return fuzzyMatchLower(needle.toLowerCase(), haystack.toLowerCase());
}

function fuzzyMatchLower(n: string, h: string): FuzzyResult | null {
  const indices: number[] = [];
  const score = fuzzyScoreLower(n, h, indices);
  return score === null ? null : { score, indices };
}

// Rank without allocating an index array per candidate, then replay the
// identical match for the visible rows that need highlights.
export function fuzzyScoreLower(n: string, h: string, indices?: number[]): number | null {
  if (n.length === 0) return 0;
  // A subsequence's final character must be at or beyond its own index.
  // Reject long near-misses before walking a shared prefix.
  if (n.length > 1 && h.indexOf(n[n.length - 1], n.length - 1) < 0) return null;

  let score = 0;
  let hi = 0;
  let prev = -2;

  for (let ni = 0; ni < n.length; ni++) {
    const c = n[ni];
    const found = h.indexOf(c, hi);
    if (found === -1) return null;
    // boundary bonus
    if (found === 0 || h[found - 1] === ' ' || h[found - 1] === '-' || h[found - 1] === '/') {
      score += 8;
    }
    if (found === prev + 1) score += 5; // consecutive
    score -= (found - hi) * 0.5; // gap penalty
    indices?.push(found);
    prev = found;
    hi = found + 1;
  }
  // The greedy scan above takes the FIRST occurrence of each letter, so
  // "git" in "Go to Git" matched the G of "Go" and scored as a scattered hit
  // below "Open Git panel". A contiguous run starting on a word boundary is
  // what a person means: score that reading too and keep the better one.
  const word = wordStart(h, n);
  if (word >= 0) {
    const contiguous = 8 + 5 * (n.length - 1) - word * 0.1;
    if (contiguous > score) {
      score = contiguous;
      if (indices) {
        indices.length = 0;
        for (let i = 0; i < n.length; i++) indices.push(word + i);
      }
    }
  }
  // shorter targets rank higher on equal matches
  score += Math.max(0, 10 - h.length * 0.05);
  return score;
}

const BOUNDARY = ' -/:·';

/** Index of the first occurrence of `n` in `h` that starts a word, or -1. */
function wordStart(h: string, n: string): number {
  let i = h.indexOf(n);
  while (i !== -1) {
    if (i === 0 || BOUNDARY.includes(h[i - 1])) return i;
    i = h.indexOf(n, i + 1);
  }
  return -1;
}

/** The query names a whole word of the title ("git" in "Go to Git"). */
function titleWordHitLower(t: string, n: string): boolean {
  const i = wordStart(t, n);
  if (i < 0) return false;
  const end = i + n.length;
  return end === t.length || BOUNDARY.includes(t[end]);
}

/** The fields ranking needs — `Command` (lib/commands.svelte.ts) satisfies it. */
export interface Rankable {
  id: string;
  title: string;
  group?: string;
  keywords?: string;
}

export interface FrecencyEntry {
  count: number;
  lastUsed: number;
}
export type FrecencyMap = Record<string, FrecencyEntry>;

/** Persisted command-usage counts + last-used timestamps (shared by both surfaces). */
export const FRECENCY_KEY = 'otto_palette_frecency';
/** How many rows either surface shows. */
export const RESULT_LIMIT = 14;

const DAY_MS = 1000 * 60 * 60 * 24;

// Cache lowercased haystacks per Command object so keystrokes never re-concat
// or re-lowercase hundreds of static commands.
interface CachedHaystack {
  title: string;
  keywords: string | undefined;
  group: string | undefined;
  titleLower: string;
  haystackLower: string;
}
const haystackCache = new WeakMap<Rankable, CachedHaystack>();

function cachedHaystack(cmd: Rankable): CachedHaystack {
  const hit = haystackCache.get(cmd);
  if (hit && hit.title === cmd.title && hit.keywords === cmd.keywords && hit.group === cmd.group) {
    return hit;
  }
  const titleLower = cmd.title.toLowerCase();
  const haystackLower = `${cmd.title} ${cmd.keywords ?? ''} ${cmd.group ?? ''}`.toLowerCase();
  const entry: CachedHaystack = {
    title: cmd.title,
    keywords: cmd.keywords,
    group: cmd.group,
    titleLower,
    haystackLower,
  };
  haystackCache.set(cmd, entry);
  return entry;
}

// Keep frecency in memory when `window` supports cross-window `storage` events
// so browser keystrokes do zero synchronous `localStorage.getItem` reads. In
// non-window environments (unit tests without a `storage` event), fall back to
// string-equality memoization so external storage writes are still observed.
let activeKey = '';
let frecencyCache: FrecencyMap | null = null;
let frecencyMemo: { raw: string; map: FrecencyMap; ls: unknown } | null = null;
let frecencyStorageRef: unknown = null;
let storageSyncWired = false;

function ensureStorageSync(): void {
  if (storageSyncWired || typeof window === 'undefined' || typeof window.addEventListener !== 'function') return;
  storageSyncWired = true;
  window.addEventListener('storage', (e: StorageEvent) => {
    if (!e.key || e.key === activeKey) {
      frecencyCache = null;
      frecencyMemo = null;
    }
  });
}

export function loadFrecency(user?: string): FrecencyMap {
  if (!user) return {};
  const key = FRECENCY_KEY + '.' + user;
  if (key !== activeKey) {
    activeKey = key;
    frecencyCache = frecencyMemo = null;
  }
  ensureStorageSync();
  const ls = typeof localStorage !== 'undefined' ? localStorage : null;
  if (!ls) return {};
  if (storageSyncWired && frecencyCache !== null && frecencyStorageRef === ls) return frecencyCache;
  try {
    const raw = ls.getItem(activeKey) ?? '{}';
    if (frecencyMemo?.ls === ls && frecencyMemo.raw === raw) return frecencyMemo.map;
    const parsed = safeJsonParse<unknown>(raw, null);
    const map = parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? (parsed as FrecencyMap) : {};
    frecencyMemo = { raw, map, ls };
    if (storageSyncWired) {
      frecencyCache = map;
      frecencyStorageRef = ls;
    }
    return map;
  } catch {
    frecencyCache = null;
    frecencyMemo = null;
    frecencyStorageRef = null;
    return {};
  }
}

export function recordUsage(id: string, now = Date.now(), user?: string): void {
  if (!user) return;
  const ls = typeof localStorage !== 'undefined' ? localStorage : null;
  // Copy: the cached map is shared with every caller of loadFrecency().
  const m = { ...loadFrecency(user) };
  const prev = m[id] ?? { count: 0, lastUsed: 0 };
  m[id] = { count: prev.count + 1, lastUsed: now };
  const raw = JSON.stringify(m);
  if (storageSyncWired) {
    frecencyCache = m;
    frecencyStorageRef = ls;
    frecencyMemo = { raw, map: m, ls };
  }
  try {
    ls?.setItem(activeKey, raw);
  } catch {
    /* quota / blocked storage — ranking is a convenience */
  }
}

/** Blend frecency into a base fuzzy score. Returns a boost in [0, 20]. */
export function frecencyBoost(id: string, frecency: FrecencyMap, now = Date.now()): number {
  const e = frecency[id];
  if (!e) return 0;
  const countBoost = Math.min(e.count * 1.5, 12); // up to 12
  const recencyBoost = Math.max(0, 8 - (now - e.lastUsed) / DAY_MS); // decays over 8 days
  return countBoost + recencyBoost;
}

export interface Ranked<T> {
  cmd: T;
  score: number;
  /** Title-relative indices of matched characters (for highlighting). */
  indices: number[];
}

/** Rank commands for `query`. An empty query lists the most-used first.
 *  A scoped search can observe all fuzzy matches, rejecting with null or
 *  giving aliases one identity. Only the top page needs highlighting. */
export function rankCommands<T extends Rankable>(
  cmds: readonly T[],
  query: string,
  frecency: FrecencyMap,
  now = Date.now(),
  limit = RESULT_LIMIT,
  matchKey?: (cmd: T) => string | null,
): Ranked<T>[] {
  const q = query.trim().toLowerCase();
  // Keep slice(0, limit) semantics for bulk requests and negative limits.
  const take = limit < 0 ? cmds.length : Math.trunc(limit);
  if (!take) return [];
  const out: Ranked<T>[] = [];
  const unique = matchKey && new Map<string, Ranked<T>>();
  const byScore = (a: Ranked<T>, b: Ranked<T>) => b.score - a.score;
  let cutoff: number | undefined;
  for (const cmd of cmds) {
    let score = 0;
    if (q) {
      const entry = cachedHaystack(cmd);
      const match = fuzzyScoreLower(q, entry.haystackLower);
      if (match === null) continue;
      // A whole-word title hit ranks up, and a Navigate one a little more.
      const hit = titleWordHitLower(entry.titleLower, q) ? 3 + (cmd.group === 'Navigate' ? 4 : 0) : 0;
      score = match + hit;
    }
    const key = matchKey?.(cmd);
    if (key === null) continue;
    score += frecencyBoost(cmd.id, frecency, now);
    // Stable sort keeps earlier commands ahead on ties. Once we know K
    // winners, a later tie cannot displace one. Re-select in batches to
    // bound memory by 2K without shifting K entries on each better score.
    if (cutoff !== undefined && score <= cutoff) continue;
    if (unique && key !== undefined) {
      const prior = unique.get(key);
      if (prior && prior.score >= score) continue;
      // Move a better alias to its own position in the stable tie order.
      if (prior) unique.delete(key);
      unique.set(key, { cmd, score, indices: [] });
      if (unique.size === 2 * take) {
        const best = [...unique].sort((a, b) => byScore(a[1], b[1]));
        for (let i = take; i < best.length; i++) unique.delete(best[i][0]);
        cutoff = best[take - 1][1].score;
      }
      continue;
    }
    out.push({ cmd, score, indices: [] });
    if (out.length === 2 * take) {
      out.sort(byScore);
      out.length = take;
      cutoff = out[take - 1].score;
    }
  }
  const rows = (unique ? [...unique.values()] : out).sort(byScore).slice(0, limit);
  if (q) for (const row of rows) {
    const entry = cachedHaystack(row.cmd);
    fuzzyScoreLower(q, entry.haystackLower, row.indices);
    // Prefer a complete title match if the winning full match used keywords.
    if (row.indices.some(i => i >= row.cmd.title.length)) {
      row.indices = fuzzyMatchLower(q, entry.titleLower)?.indices ?? row.indices.filter(i => i < row.cmd.title.length);
    }
  }
  return rows;
}
