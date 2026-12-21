// The sidebar's "used lately" list and its More row (lib/sidebarMore.ts).
// The signed-in user's device history works offline. Admin telemetry can
// refine it, but never seeds another account's local history.
import { api } from '../api/client';
import { safeJsonParse } from '../safeJson';
import type { NavigationCount } from '../api/types';
import { navBadge } from '../navBadge';
import { navIdForModule, type SidebarModule, type SidebarSection } from '../sidebar';
import { DEFAULT_SHOWN, shownModules, splitMore, usedModules } from '../sidebarMore';
import { lsGet, lsSet } from '../storage';
import { ui } from './ui.svelte';

const USED_KEY = 'otto_sidebar_used';
const MORE_KEY = 'otto_sidebar_more_open';
/** The only modules that carry a badge today (lib/navBadge.ts). */
const BADGED = ['agents', 'threads', 'workflows'];

class NavUsage {
  used = $state<string[] | null>(null);
  moreOpen = $state(lsGet(MORE_KEY) === '1');
  private owner = '';
  private loaded = '';
  private remote: string[] = [];
  private previous = '';

  // Do not move a clicked item out of More under the pointer. Learn the
  // current visit now and apply it at the next navigation.
  visit(user: string | undefined, id: string): void {
    if (this.owner !== user) {
      this.owner = user ?? '';
      this.loaded = '';
      this.remote = [];
      this.previous = '';
      this.used = null;
    }
    if (!user || !id || id === this.previous) return;
    this.previous = id;
    const key = USED_KEY + '.' + user;
    const now = Date.now();
    const raw = safeJsonParse<unknown>(lsGet(key), null);
    const recent = Array.isArray(raw) ? raw.filter((row): row is [string, number] =>
      Array.isArray(row) && typeof row[0] === 'string' && typeof row[1] === 'number' &&
      row[1] > now - 30 * 86400000 && row[1] <= now).slice(0, 24) : [];
    this.used = [...new Set([...recent.map(([item]) => item), ...(this.remote.length ? this.remote : DEFAULT_SHOWN)])];
    lsSet(key, JSON.stringify([[id, now], ...recent.filter(([item]) => item !== id)].slice(0, 24)));
  }

  async load(): Promise<void> {
    const user = this.owner;
    if (!user || this.loaded === user) return;
    this.loaded = user;
    try {
      const ids = usedModules(await api.get<NavigationCount[]>('/telemetry/navigation?days=30'), navIdForModule);
      if (!ids.length || this.owner !== user) return;
      this.remote = ids;
      this.used = [...new Set([...ids, ...(this.used ?? [])])];
    } catch {
      /* Keep the local ranking. */
    }
  }

  /** Landing on a module that lives under More (a click, a deep link, ⌘K
   *  "Go to") opens More, so the page's row shows selected where it is. */
  revealMore(): void {
    if (!this.moreOpen) this.toggleMore();
  }

  toggleMore(): void {
    this.moreOpen = !this.moreOpen;
    lsSet(MORE_KEY, this.moreOpen ? '1' : '0');
  }

  /** `sections` without the modules that fold under More, and those modules.
   *  Reads reactive state — call it from a `$derived`. */
  split(sections: readonly SidebarSection[]): { sections: SidebarSection[]; more: SidebarModule[] } {
    const badged = BADGED.filter((id) => navBadge(id) !== null);
    return splitMore(sections, shownModules({ favorites: ui.sidebarFavorites, used: this.used, badged }));
  }
}

export const navUsage = new NavUsage();
