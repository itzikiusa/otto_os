// Settings → Storage: the view state that must survive leaving the page, a
// reload and a restart (which category is open, the window chosen per
// category, the scroll position), plus the last measurement for this app
// session so coming back shows it at once instead of measuring again.
import type { StorageCategory, StorageReport } from '../../lib/api/types';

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
    const v: unknown = JSON.parse(raw ?? '{}');
    if (!v || typeof v !== 'object' || Array.isArray(v)) return view;
    const o = v as Record<string, unknown>;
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
const local = (): KeyValueStore | undefined => globalThis.localStorage;

export function loadStorageView(store: KeyValueStore | undefined = local()): StorageView {
  try {
    return parseStorageView(store?.getItem(STORAGE_VIEW_KEY));
  } catch {
    return parseStorageView(null);
  }
}

export function saveStorageView(view: StorageView, store: KeyValueStore | undefined = local()): void {
  try {
    store?.setItem(STORAGE_VIEW_KEY, JSON.stringify(view));
  } catch {
    // Still applies for this app session.
  }
}

export const daysFor = (view: StorageView, id: string): number => view.days[id] ?? DEFAULT_DAYS;

/** The last measurement, kept for this app session (the daemon caches too). */
export const storageCache: { report: StorageReport | null } = { report: null };

export const GROUPS = [
  { id: 'database', label: 'State database' },
  { id: 'usage', label: 'Usage data' },
  { id: 'files', label: 'Files' },
] as const;

/** A group's categories, largest first. */
export function groupCategories(report: StorageReport, group: string): StorageCategory[] {
  return report.categories.filter((c) => c.group === group).sort((a, b) => b.bytes - a.bytes);
}
