// The sidebar's "used lately" list and what folds because of it
// (lib/sidebarMore.ts). The used list is read ONCE per app load (root only —
// the telemetry routes are) and cached per device, so the first paint already
// has it; which sections show all their pages is remembered per device.
import { api } from '../api/client';
import { safeJsonParse } from '../safeJson';
import type { NavigationCount } from '../api/types';
import { navBadge } from '../navBadge';
import { BUILTIN_PAGES, SIDEBAR_GROUPS, navIdForModule, type SidebarModule, type SidebarSection } from '../sidebar';
import { foldSections, shownModules, splitMore, usedModules } from '../sidebarMore';
import { lsGet, lsSet } from '../storage';
import { ui } from './ui.svelte';

const USED_KEY = 'otto_sidebar_used';
/** Sections showing the pages not used lately; the first form of this was ONE
 *  More row for all of them ('1' = open), read while there is no newer value. */
const MORE_KEY = 'otto_sidebar_more_groups';
const OLD_MORE_KEY = 'otto_sidebar_more_open';
const OPENED_KEY = 'otto_sidebar_groups_opened';
/** The only modules that carry a badge today (lib/navBadge.ts). */
const BADGED = ['agents', 'threads', 'workflows'];

function savedIds(key: string): string[] | null {
  const v: unknown = safeJsonParse<unknown>(lsGet(key), null);
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : null;
}

function savedMore(): string[] {
  return savedIds(MORE_KEY) ?? (lsGet(OLD_MORE_KEY) === '1' ? SIDEBAR_GROUPS.map((g) => g.id) : []);
}

class NavUsage {
  used = $state<string[] | null>(savedIds(USED_KEY));
  more = $state.raw<string[]>(savedMore());
  #loading = false;

  /** Refresh the used list (once per load; a failure keeps the cache). */
  async load(): Promise<void> {
    if (this.#loading) return;
    this.#loading = true;
    try {
      const ids = usedModules(await api.get<NavigationCount[]>('/telemetry/navigation?days=30'), navIdForModule);
      if (ids.length === 0) return;
      this.used = ids;
      lsSet(USED_KEY, JSON.stringify(ids));
    } catch {
      /* no telemetry here: the cache or the defaults stand */
    }
  }

  /** Show or fold a section's pages that were not used lately. */
  setMore(group: string, open: boolean): void {
    if (open === this.more.includes(group)) return;
    this.more = open ? [...this.more, group] : this.more.filter((x) => x !== group);
    lsSet(MORE_KEY, JSON.stringify(this.more));
  }

  /** Open or fold a whole section by hand. Both lists are kept, so the choice
   *  holds with and without favorites (sidebarMore.ts sectionStartsOpen). */
  setSection(id: string, open: boolean): void {
    ui.setSidebarGroupCollapsed(id, !open);
    if (open === ui.sidebarOpenedGroups.includes(id)) return;
    ui.sidebarOpenedGroups = open ? [...ui.sidebarOpenedGroups, id] : ui.sidebarOpenedGroups.filter((x) => x !== id);
    lsSet(OPENED_KEY, JSON.stringify(ui.sidebarOpenedGroups));
  }

  /** Add a favorite. The first one starts the Favorites section, which folds
   *  the others: the ones open now stay open, so nothing moves away from the
   *  person who is pinning a second page. */
  addFavorite(id: string, beforeId?: string | null): void {
    if (ui.sidebarFavorites.length === 0) {
      const shown = this.shown();
      for (const g of SIDEBAR_GROUPS) {
        const used = [...shown].some((m) => (BUILTIN_PAGES.get(m)?.owner?.group ?? 'plugins') === g.id);
        if (used && !ui.sidebarCollapsedGroups.includes(g.id)) this.setSection(g.id, true);
      }
    }
    ui.addSidebarFavorite(id, beforeId);
  }

  toggleFavorite(id: string): void {
    if (ui.sidebarFavorites.includes(id)) ui.removeSidebarFavorite(id);
    else this.addFavorite(id);
  }

  /** What the Navigator draws: every section with its unused pages apart.
   *  Reads reactive state — call it from a `$derived`. */
  fold(sections: readonly SidebarSection[]): (SidebarSection & { rest: SidebarModule[] })[] {
    return foldSections(sections, this.shown());
  }

  private shown(): Set<string> {
    const badged = BADGED.filter((id) => navBadge(id) !== null);
    return shownModules({ favorites: ui.sidebarFavorites, used: this.used, badged });
  }

  /** `sections` without the modules that fold under More, and those modules.
   *  Reads reactive state — call it from a `$derived`. */
  split(sections: readonly SidebarSection[]): { sections: SidebarSection[]; more: SidebarModule[] } {
    return splitMore(sections, this.shown());
  }
}

export const navUsage = new NavUsage();
