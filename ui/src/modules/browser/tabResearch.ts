// Cross-tab visible-text research search (OT-23.23) and duplicate canonical
// document tab detection (OT-23.24).
//
// Every search match and duplicate group carries the exact tabId + URL so
// switching tabs or holding a stale selection never misattributes a result.

import type { BrowserTab } from '../../lib/api/types';

function readStringLookup(
  src: ReadonlyMap<string, string> | Record<string, string>,
  key: string,
): string | undefined {
  if (typeof (src as ReadonlyMap<string, string>).get === 'function') {
    return (src as ReadonlyMap<string, string>).get(key);
  }
  return (src as Record<string, string>)[key];
}

// ── OT-23.23: Search within visible text across selected research tabs ───────

/** Scoped key partitioning indexed tab text by `(scopeKey, tabId, documentUrl)`
 *  so navigating tab A from URL A to URL B or switching users/workspaces can
 *  never surface stale A-only text under B (OT-23.02 / OT-23.23). */
export function scopedTabTextKey(scopeKey: string, tabId: string, documentUrl: string): string {
  return `${scopeKey}\u001f${tabId}\u001f${documentUrl.trim()}`;
}

export interface IndexedTabDocument {
  scopeKey: string;
  tabId: string;
  url: string;
  text: string;
}

export interface TabSearchHit {
  tabId: string;
  url: string;
  title: string;
  matchCount: number;
  firstMatchOffset: number;
  snippet: string;
  matchedTerm: string;
}

export interface CrossTabSearchResult {
  query: string;
  searchedTabIds: string[];
  /** Selected tabs that had no indexed visible text for their current
   *  `(scopeKey, tabId, url)` — never miscounted as searched (OT-23.23). */
  unavailableTabIds: string[];
  totalMatches: number;
  hits: TabSearchHit[];
}

/** Convert reader markdown or HTML into clean visible text suitable for
 *  in-page / cross-tab search (strips tags, markdown links, fences, etc.). */
export function extractVisibleText(markdownOrHtml: string): string {
  if (!markdownOrHtml) return '';
  return markdownOrHtml
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/[`*_~#>]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/** Search within visible text strictly across the selected research tabs
 *  (OT-23.23). Unselected tabs are excluded; indexed text is matched strictly
 *  against the tab's CURRENT `(scopeKey, tabId, url)` when scoped entries are
 *  provided, and tabs without indexed text are reported in `unavailableTabIds`. */
export function searchVisibleTextAcrossTabs(opts: {
  query: string;
  tabs: readonly Pick<BrowserTab, 'id' | 'url' | 'title'>[];
  selectedTabIds: readonly string[];
  visibleTextByTabId?: ReadonlyMap<string, string> | Record<string, string>;
  /** Preferred scoped index keyed by `scopedTabTextKey(scopeKey, tabId, url)`. */
  indexedTextByKey?: ReadonlyMap<string, string> | Record<string, string>;
  scopeKey?: string;
  contextChars?: number;
}): CrossTabSearchResult {
  const query = opts.query.trim();
  const selectedSet = new Set(opts.selectedTabIds);
  const candidateTabs = opts.tabs.filter((t) => selectedSet.has(t.id));

  const getTextForTab = (tab: Pick<BrowserTab, 'id' | 'url'>): string => {
    if (opts.indexedTextByKey && opts.scopeKey !== undefined) {
      const scoped = readStringLookup(
        opts.indexedTextByKey,
        scopedTabTextKey(opts.scopeKey, tab.id, tab.url),
      );
      return scoped ?? '';
    }
    if (opts.visibleTextByTabId) {
      return readStringLookup(opts.visibleTextByTabId, tab.id) ?? '';
    }
    return '';
  };

  const searchedTabIds: string[] = [];
  const unavailableTabIds: string[] = [];
  const searchable: Array<{ tab: Pick<BrowserTab, 'id' | 'url' | 'title'>; visible: string }> = [];

  for (const tab of candidateTabs) {
    const visible = extractVisibleText(getTextForTab(tab));
    if (!visible) {
      unavailableTabIds.push(tab.id);
      continue;
    }
    searchedTabIds.push(tab.id);
    searchable.push({ tab, visible });
  }

  if (!query) {
    return { query: '', searchedTabIds, unavailableTabIds, totalMatches: 0, hits: [] };
  }

  const needle = query.toLowerCase();
  const ctx = opts.contextChars ?? 56;
  const hits: TabSearchHit[] = [];
  let totalMatches = 0;

  for (const { tab, visible } of searchable) {
    const lower = visible.toLowerCase();
    let idx = lower.indexOf(needle);
    if (idx < 0) continue;

    const firstMatchOffset = idx;
    let count = 0;
    while (idx >= 0) {
      count += 1;
      idx = lower.indexOf(needle, idx + needle.length);
    }
    totalMatches += count;

    const start = Math.max(0, firstMatchOffset - ctx);
    const end = Math.min(visible.length, firstMatchOffset + needle.length + ctx);
    const prefix = start > 0 ? '…' : '';
    const suffix = end < visible.length ? '…' : '';
    const snippet = `${prefix}${visible.slice(start, end)}${suffix}`;

    hits.push({
      tabId: tab.id,
      url: tab.url,
      title: tab.title || tab.url,
      matchCount: count,
      firstMatchOffset,
      snippet,
      matchedTerm: visible.slice(firstMatchOffset, firstMatchOffset + needle.length),
    });
  }

  return { query, searchedTabIds, unavailableTabIds, totalMatches, hits };
}

// ── OT-23.24: Duplicate tabs pointing to the same canonical document ─────────

const TRACKING_PARAMS = new Set([
  'utm_source',
  'utm_medium',
  'utm_campaign',
  'utm_term',
  'utm_content',
  'utm_id',
  'fbclid',
  'gclid',
  'dclid',
  'mc_cid',
  'mc_eid',
  'ref_src',
  'igshid',
]);

/** Normalize a URL to a canonical document key: strip fragment, remove
 *  tracking params, sort remaining params, normalize trailing slash (OT-23.24). */
export function normalizeCanonicalUrl(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  try {
    const u = new URL(trimmed);
    u.hash = '';
    const kept: Array<[string, string]> = [];
    u.searchParams.forEach((value, key) => {
      if (!TRACKING_PARAMS.has(key.toLowerCase())) {
        kept.push([key, value]);
      }
    });
    kept.sort(([a, av], [b, bv]) => (a === b ? av.localeCompare(bv) : a.localeCompare(b)));
    u.search = '';
    for (const [k, v] of kept) u.searchParams.append(k, v);
    if (u.pathname.length > 1 && u.pathname.endsWith('/')) {
      u.pathname = u.pathname.replace(/\/+$/, '');
    }
    return u.toString();
  } catch {
    return trimmed;
  }
}

export interface CanonicalDuplicateGroup {
  canonicalUrl: string;
  primaryTabId: string;
  tabs: Array<{ id: string; url: string; title: string }>;
}

export interface DuplicateTabsReport {
  groups: CanonicalDuplicateGroup[];
  /** Map of tabId -> duplicate count in its canonical group (only for duplicated tabs). */
  duplicateCountByTabId: Record<string, number>;
  /** Map of tabId -> canonicalUrl for duplicated tabs. */
  canonicalByTabId: Record<string, string>;
  duplicateTabCount: number;
}

/** Detect open tabs pointing to the same canonical document (via explicit
 *  `<link rel="canonical">` map or normalized URL) (OT-23.24). */
export function detectDuplicateCanonicalTabs(
  tabs: readonly Pick<BrowserTab, 'id' | 'url' | 'title'>[],
  canonicalOverrideByUrl?: ReadonlyMap<string, string> | Record<string, string>,
): DuplicateTabsReport {
  const buckets = new Map<string, Array<{ id: string; url: string; title: string }>>();

  const readOverride = (url: string): string | undefined =>
    canonicalOverrideByUrl ? readStringLookup(canonicalOverrideByUrl, url) : undefined;

  for (const tab of tabs) {
    const rawCanon = readOverride(tab.url) || tab.url;
    const key = normalizeCanonicalUrl(rawCanon);
    if (!key) continue;
    const list = buckets.get(key) ?? [];
    list.push({ id: tab.id, url: tab.url, title: tab.title || tab.url });
    buckets.set(key, list);
  }

  const groups: CanonicalDuplicateGroup[] = [];
  const duplicateCountByTabId: Record<string, number> = {};
  const canonicalByTabId: Record<string, string> = {};
  let duplicateTabCount = 0;

  for (const [canonicalUrl, list] of buckets.entries()) {
    if (list.length < 2) continue;
    groups.push({
      canonicalUrl,
      primaryTabId: list[0].id,
      tabs: list,
    });
    duplicateTabCount += list.length - 1;
    for (const t of list) {
      duplicateCountByTabId[t.id] = list.length;
      canonicalByTabId[t.id] = canonicalUrl;
    }
  }

  return {
    groups,
    duplicateCountByTabId,
    canonicalByTabId,
    duplicateTabCount,
  };
}
