// What the browser remembers per site on this Mac: the zoom the person chose
// and the page icon. Local to this app's window storage; a private tab reads
// neither and writes neither.
import { safeJsonParse } from '../../../lib/safeJson.ts';

const ZOOM_KEY = 'otto_browser_zoom';
const ICON_KEY = 'otto_browser_icons';
const MAX_SITES = 200;
const MAX_ICONS = 60;
/** Larger icons are shown but not kept. */
const MAX_ICON_CHARS = 24_000;

export const ZOOM_STEPS = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4, 5];

/** The next step up or down from `at`, staying at the ends. */
export function nextZoom(at: number, dir: 1 | -1): number {
  const steps = dir > 0 ? ZOOM_STEPS : [...ZOOM_STEPS].reverse();
  return steps.find((s) => (dir > 0 ? s > at + 0.005 : s < at - 0.005)) ?? at;
}

export function siteOf(url: string): string {
  try {
    const u = new URL(url);
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.host : '';
  } catch {
    return '';
  }
}

/** A small map in localStorage, newest last, oldest dropped first. */
function kept<T>(key: string, max: number, valid: (v: unknown) => v is T) {
  let map: Map<string, T> | null = null;
  const read = (): Map<string, T> => {
    if (map) return map;
    let raw: unknown = null;
    try { raw = safeJsonParse<unknown>(localStorage.getItem(key) ?? 'null', null); } catch { /* blocked storage */ }
    map = new Map(Array.isArray(raw) ? raw.filter((e): e is [string, T] => Array.isArray(e) && typeof e[0] === 'string' && valid(e[1])) : []);
    return map;
  };
  const save = (): void => {
    try { localStorage.setItem(key, JSON.stringify([...read()])); } catch { /* quota or blocked: kept for this session */ }
  };
  return {
    get: (site: string): T | undefined => read().get(site),
    set(site: string, value: T | null): void {
      const m = read();
      if (value !== null && m.get(site) === value) return;
      m.delete(site);
      if (value !== null) m.set(site, value);
      while (m.size > max) m.delete(m.keys().next().value!);
      save();
    },
    clear(): void { read().clear(); save(); },
  };
}

const zooms = kept<number>(ZOOM_KEY, MAX_SITES, (v): v is number => typeof v === 'number' && v >= 0.25 && v <= 5);
const icons = kept<string>(ICON_KEY, MAX_ICONS, (v): v is string => typeof v === 'string' && isIcon(v));

/** Only what the shell sends: bytes in the address itself, never a link. */
export function isIcon(v: string): boolean {
  return /^data:image\/[a-z0-9.+-]+;base64,[A-Za-z0-9+/=]+$/.test(v);
}

export const siteMemory = {
  zoom: (url: string): number => zooms.get(siteOf(url)) ?? 1,
  setZoom(url: string, factor: number): void {
    const site = siteOf(url);
    if (site) zooms.set(site, Math.abs(factor - 1) < 0.005 ? null : factor);
  },
  icon: (url: string): string | undefined => icons.get(siteOf(url)),
  setIcon(url: string, icon: string): void {
    const site = siteOf(url);
    if (site && isIcon(icon) && icon.length <= MAX_ICON_CHARS) icons.set(site, icon);
  },
  /** With "Clear browsing data": icons name the sites a person visited. */
  clear(): void { zooms.clear(); icons.clear(); },
};
