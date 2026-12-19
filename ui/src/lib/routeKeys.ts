import { safeJsonParseObject } from './safeJson.ts';
import { BUILTIN_PAGES, LEGACY_ROUTES, ROUTE_GATE } from '../plugins/builtins.ts';
export { renamedRoute } from '../plugins/builtins.ts';

// Every page contributed by a plugin or the shell has a known route. A
// disabled plugin's deep links must stay recognizable across device resets.
export const PAGE_ROUTES: readonly string[] = [...BUILTIN_PAGES.keys()].filter((id) => id !== ROUTE_GATE);

/** Routes handled outside the page map: the default route, the root App's
 *  own views (share, bar, tray, rooms, pairing), aliases and redirects. */
const OTHER_ROUTES: readonly string[] = ['', 's', 'bar', 'tray', 'clipboard', 'room', 'room-host', 'pair', 'projects'];

const KNOWN = new Set([...PAGE_ROUTES, ...OTHER_ROUTES, ...LEGACY_ROUTES.map(([from]) => from.split('/')[0])]);

/** Whether a route's first segment is one the app answers. */
export function knownRoute(module: string): boolean {
  return KNOWN.has(module);
}

/** {@link knownRoute} for a full hash (`#/git/…`). */
export function knownHash(hash: string): boolean {
  const first = hash.replace(/^#\/?/, '').split(/[/?]/)[0] ?? '';
  let mod = first;
  try {
    mod = decodeURIComponent(first);
  } catch {
    /* malformed escape: compare as typed */
  }
  return knownRoute(mod);
}

/** One-time share / pairing / room views: never a window's last route nor a
 *  module's resume point. */
export function ephemeralHash(hash: string): boolean {
  return (
    hash.startsWith('#/s/') ||
    hash.startsWith('#/pair') ||
    hash.startsWith('#/room/') ||
    hash.startsWith('#/room-host/') ||
    (hash.startsWith('#/ide?') && hash.includes('token='))
  );
}

/** The module resume points saved for workspace `scope` ('' = none selected)
 *  in the per-window `{scope: {navId: hash}}` record — only routes a page
 *  still answers, never an ephemeral one. Corrupt storage = none. */
export function parseResumePoints(raw: string | null, scope: string): Map<string, string> {
  const m = new Map<string, string>();
  try {
    const all = safeJsonParseObject<Record<string, unknown>>(raw, {});
    const obj = all && typeof all === 'object' ? (all as Record<string, unknown>)[scope] : null;
    if (obj && typeof obj === 'object') {
      for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
        if (typeof v !== 'string' || !v.startsWith('#/') || ephemeralHash(v) || !knownHash(v)) continue;
        // The old shared sidebar entry saved Design Hall's last route under
        // Product. Preserve the destination without overwriting a newer one.
        if (k === 'product' && /^#\/(?:design|canvas|product\/design)(?:[/?]|$)/.test(v)) {
          if (!m.has('design')) m.set('design', v);
        } else m.set(k, v);
      }
    }
  } catch {
    /* corrupt entry — start fresh */
  }
  return m;
}
