import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { getNumberFormat } from '../../lib/intlCache.ts';
// Settings → Storage: the view state that must survive leaving the page, a
// reload and a restart (which category is open, the window chosen per
// category, the scroll position), plus the last measurement for this app
// session so coming back shows it at once instead of measuring again.
import type { StorageCategory, StorageGone, StorageReport } from '../../lib/api/types';
import { formatBytes } from '../../lib/metric-format.ts';
import { pluralNoun } from '../../lib/plural.ts';

const STORAGE_INT_FMT = getNumberFormat();

export const STORAGE_VIEW_KEY = 'otto.settings.storage.view';
/** "Older than" choices, in days. */
export const CLEAN_DAYS = [7, 14, 30, 60, 90, 180, 365] as const;
/** Automatic clean-up choices (0 = off). */
export const RETENTION_DAYS = [0, 7, 14, 30, 60, 90, 180, 365] as const;
export const DEFAULT_DAYS = 30;

export interface StorageView {
  /** The expanded category (one at a time), or null. */
  open: string | null;
  /** The "older than" window chosen per category. */
  days: Record<string, number>;
  /** The page body's scroll position. */
  scroll: number;
}

export function parseStorageView(raw: string | null | undefined): StorageView {
  const view: StorageView = { open: null, days: {}, scroll: 0 };
  try {
    const o = safeJsonParseObject<Record<string, unknown>>(raw, {});
    if (typeof o.open === 'string') view.open = o.open;
    if (typeof o.scroll === 'number' && Number.isFinite(o.scroll) && o.scroll > 0) view.scroll = o.scroll;
    if (o.days && typeof o.days === 'object') {
      for (const [id, d] of Object.entries(o.days as Record<string, unknown>)) {
        if (typeof d === 'number' && (CLEAN_DAYS as readonly number[]).includes(d)) view.days[id] = d;
      }
    }
  } catch {
    // A corrupt entry starts from the defaults.
  }
  return view;
}

type KeyValueStore = Pick<Storage, 'getItem' | 'setItem'>;

export function loadStorageView(store?: KeyValueStore): StorageView {
  try {
    return parseStorageView((store ?? globalThis.localStorage)?.getItem(STORAGE_VIEW_KEY));
  } catch {
    return parseStorageView(null);
  }
}

export function saveStorageView(view: StorageView, store?: KeyValueStore): void {
  try {
    (store ?? globalThis.localStorage)?.setItem(STORAGE_VIEW_KEY, JSON.stringify(view));
  } catch {
    // Still applies for this app session.
  }
}

export const daysFor = (view: StorageView, id: string): number => view.days[id] ?? DEFAULT_DAYS;

/** The last measurement, kept for this app session (the daemon caches too). */
export const storageCache: { report: StorageReport | null; previous?: StorageReport | null } = { report: null };

export const GROUPS = [
  { id: 'database', label: 'State database' },
  { id: 'usage', label: 'Usage data' },
  { id: 'files', label: 'Files' },
] as const;

/** A group's categories, largest first. */
export function groupCategories(report: StorageReport, group: string): StorageCategory[] {
  return report.categories.filter((c) => c.group === group).sort((a, b) => b.bytes - a.bytes);
}

/** With ClickHouse asleep, the daemon puts its whole measured folder in
 * usage-other. Only the per-table categories lack complete sizes. */
export function incompleteCategory(category: StorageCategory, usageNote: string | null): boolean {
  return !!category.measurement_note || (!!usageNote && category.group === 'usage' && category.id !== 'usage-other');
}

export function groupSummary(report: StorageReport, group: string): string {
  if (group === 'database') {
    const free = report.db_free_bytes > 0 ? ` · ${formatBytes(report.db_free_bytes)} reusable pages` : '';
    return `${formatBytes(report.db_file_bytes)}${free}`;
  }
  const categories = groupCategories(report, group);
  if (group === 'usage' && report.usage_store_note && !categories.some((c) => c.id === 'usage-other')) {
    return 'Breakdown unavailable';
  }
  // The group includes separately measured files outside the store folder.
  return formatBytes(categories.reduce((n, c) => n + c.bytes, 0));
}

/** Category sizes include every part, even when only the largest 12 are listed. */
export function unlistedBytes(category: Pick<StorageCategory, 'bytes' | 'parts'>): number {
  return Math.max(0, category.bytes - category.parts.reduce((sum, part) => sum + part.bytes, 0));
}

/** One clean-up entry can stand for a whole table, partition or folder. */
export function cleanSummary(items: StorageGone[]): string {
  let rows = 0, files = 0, folders = 0, inside = 0;
  for (const item of items) {
    if (item.kind === 'folder') {
      folders++;
      inside += item.count;
    } else if (item.kind === 'file') files += item.count;
    else rows += item.count;
  }
  const count = (n: number, noun: string) => `${STORAGE_INT_FMT.format(n)} ${pluralNoun(n, noun)}`;
  const parts = [];
  if (rows) parts.push(count(rows, 'row'));
  if (files) parts.push(count(files, 'file'));
  if (folders) parts.push(`${count(folders, 'folder')} (${count(inside, 'file')} inside)`);
  return parts.join(', ') || count(items.length, 'item');
}

/** Compare only usable measurements from this session. */
export function growth(report: StorageReport, previous: StorageReport | null | undefined, c: StorageCategory) {
  if (!previous || report.computed_at === previous.computed_at) return null;
  const prior = previous.categories.find(row => row.id === c.id);
  if (!prior || prior.measurement_note || c.measurement_note || (prior.group === 'usage' && (previous.usage_store_note || report.usage_store_note))) return null;
  return c.bytes - prior.bytes;
}

/** File and partition deletion can release disk. SQLite keeps freed pages
 * until maintenance. The byte counts are estimates, never additive savings. */
export function cleanupSpace(items: StorageGone[]) {
  const result = { disk: 0, pages: 0 };
  for (const item of items) result[item.kind === 'rows' ? 'pages' : 'disk'] += item.bytes;
  return result;
}

export function sanitizedAudit(entries: { action:string; ts:string; target:string|null; detail:unknown }[], categories: string[]) {
  const count = (n: unknown) => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0 ? n : null;
  return entries.flatMap(entry => {
    if (entry.action !== 'storage.clean' || !entry.target || !categories.includes(entry.target)
        || !Number.isFinite(Date.parse(entry.ts))) return [];
    const detail = (entry.detail ?? {}) as Record<string,unknown>;
    return [{ date: new Date(entry.ts).toISOString(), category: entry.target, automatic: detail.automatic === true,
      retention_days: count(detail.older_than_days), groups: count(detail.items),
      count: count(detail.count), bytes: count(detail.total_bytes) }];
  });
}

export function compactionBudget(size: number, free: number) {
  const live = Math.max(0, size - free);
  return { restart: Math.ceil(live * 1.2), now: 2 * size };
}

/** Include both generations of vault FTS tables and their SQLite shadow tables. */
export function isSearchIndex(label: string): boolean {
  return /^(?:vault_fts2?|code_(?:symbols|nodes|edges))(?:_|$)/.test(label);
}
