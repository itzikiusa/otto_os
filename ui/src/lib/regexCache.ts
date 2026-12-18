// Safe, bounded cache for dynamic RegExp compilation.
//
// Avoids repeated `new RegExp(...)` compilation inside render/filter loops and
// guarantees malformed user patterns never throw `SyntaxError`.

const MAX_REGEX_CACHE = 128;

// Two-level map (flags -> pattern -> RegExp | null) avoids string-concat key
// allocations on every lookup while keeping total entries bounded.
const byFlags = new Map<string, Map<string, RegExp | null>>();
let totalEntries = 0;

// Zero-allocation single-slot fast path for repeated lookups of the same pattern.
let lastPattern = '';
let lastFlags = '';
let lastHit: RegExp | null | undefined = undefined;

/** Escape special regex metacharacters so `str` matches literally. */
export function escapeRegExp(str: string): string {
  return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function evictOldest(): void {
  for (const [f, bucket] of byFlags) {
    const oldest = bucket.keys().next().value;
    if (oldest !== undefined) {
      bucket.delete(oldest);
      totalEntries--;
      if (bucket.size === 0) byFlags.delete(f);
      return;
    }
  }
}

/**
 * Compile a dynamic `RegExp` safely with bounded caching.
 * Returns `null` when `pattern` or `flags` are invalid regex syntax.
 * Always resets `lastIndex = 0` on cached stateful (`g`/`y`) instances before returning.
 */
export function compileSafeRegExp(pattern: string, flags = ''): RegExp | null {
  if (lastHit !== undefined && pattern === lastPattern && flags === lastFlags) {
    if (lastHit && (lastHit.global || lastHit.sticky)) lastHit.lastIndex = 0;
    return lastHit;
  }
  let bucket = byFlags.get(flags);
  if (bucket) {
    const existing = bucket.get(pattern);
    if (existing !== undefined) {
      lastPattern = pattern;
      lastFlags = flags;
      lastHit = existing;
      if (existing && (existing.global || existing.sticky)) existing.lastIndex = 0;
      return existing;
    }
  }
  let compiled: RegExp | null;
  try {
    compiled = new RegExp(pattern, flags);
  } catch {
    compiled = null;
  }
  if (totalEntries >= MAX_REGEX_CACHE) evictOldest();
  if (!bucket) {
    bucket = new Map();
    byFlags.set(flags, bucket);
  }
  bucket.set(pattern, compiled);
  totalEntries++;
  lastPattern = pattern;
  lastFlags = flags;
  lastHit = compiled;
  return compiled;
}

/** Clear the regex cache (primarily for tests). */
export function clearRegExpCache(): void {
  byFlags.clear();
  totalEntries = 0;
  lastPattern = '';
  lastFlags = '';
  lastHit = undefined;
}

/** Current number of cached patterns (primarily for tests). */
export function regExpCacheSize(): number {
  return totalEntries;
}
