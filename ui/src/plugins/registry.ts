// Trusted, bundled page plugins only. External plugin processes never supply
// a loader; their UI stays in the shell's separately governed PluginRoute.
import type { Component } from 'svelte';
import type { IconName } from '../lib/components/Icon.svelte';
import type { Feature } from '../lib/api/types';

export type SidebarGroupId = 'work' | 'automate' | 'build' | 'infra' | 'insight' | 'plugins';

/** A built-in module entry in the canonical registry. */
export interface SidebarModuleDef {
  /** Route id (`router.go(id)`) and the key used for ordering/hiding. */
  id: string;
  /** Icon name (see Icon.svelte). Unique across modules — the collapsed Rail
   *  shows icons only, so a shared glyph makes two entries indistinguishable. */
  icon: IconName;
  /** Display label. */
  label: string;
  /** Sidebar section (see {@link SIDEBAR_GROUPS}). */
  group: SidebarGroupId;
  /** Extra ⌘K fuzzy-match terms for the derived "Go to …" command. */
  keywords?: string;
  /** RBAC feature gate (checked at 'view'). Omitted = ungated: always visible
   *  to any authenticated member (e.g. Goal Loops, Canvas). */
  feature?: Feature;
  /** Alternative gates: visible when ANY of these features is viewable (used by
   *  Connections, which fronts both the connections and database features). */
  featureAny?: Feature[];
  /** Agents/Connections render a nested live-session list in the Navigator and
   *  so need bespoke markup; every other module is a plain nav row. */
  special?: boolean;
  /** Route a click lands on when it differs from {@link id} (the entry keeps
   *  its id so saved order/hidden/favorite prefs survive). Personal Agents
   *  keeps the historical `scheduled-tasks` id but opens on its Agents tab. */
  home?: string;
}

export interface BuiltinPage {
  label: string;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  load: () => Promise<{ default: Component<any> }>;
  /** Independent opt-ins. No new page or nested route is automatically
   *  exposed as a telemetry name, an agent navigation target or a valid
   *  command catalog module. None of these flags grants user permissions. */
  telemetry?: true;
  commandOpen?: true;
  commandPane?: true;
  /** Preserve the mounted page in the shell's bounded LRU. */
  keepAlive?: boolean;
  /** A route that needs a slug or a specific document can't be warmed by id. */
  noPrefetch?: boolean;
}

export interface BuiltinPlugin extends SidebarModuleDef, BuiltinPage {
  /** Old route prefixes still found in links, pane state and bookmarks. */
  renamedFrom?: string[];
  /** Device-local activation. Omitting this makes the page always installed. */
  optional?: { defaultEnabled: boolean; description: string };
  /** Other first segments belonging to this plugin. They share its activation
   *  and navigation. Some legacy pages check permissions inside the page. */
  routes?: Record<string, BuiltinPage & { ownPane?: boolean; ownAccess?: boolean }>;
}

export interface RegisteredPage extends BuiltinPage {
  owner?: BuiltinPlugin;
  pane: string;
  ownAccess?: boolean;
}

/** The caller supplies visible, authorized module ids. A child route also
 *  needs its own opt-in, even when it shares its parent's pane. */
export function commandPageIds(
  pages: ReadonlyMap<string, RegisteredPage>,
  available: ReadonlySet<string>,
): Set<string> {
  const result = new Set<string>();
  for (const [id, page] of pages) {
    if (page.commandOpen && (!page.owner || available.has(page.owner.id))) result.add(id);
  }
  return result;
}

/** Fail at registration instead of silently shadowing a route or granting a
 *  plugin someone else's landing page. Indexing must never invoke a loader. */
export function indexBuiltinPages(
  plugins: readonly BuiltinPlugin[],
  shell: Readonly<Record<string, BuiltinPage>>,
): ReadonlyMap<string, RegisteredPage> {
  const pages = new Map<string, RegisteredPage>();
  const icons = new Set<string>();
  const redirects = new Set<string>();
  function add(id: string, page: RegisteredPage): void {
    if (!/^[a-z][a-z0-9-]*$/.test(id) || !page.label.trim() || typeof page.load !== 'function') {
      throw new Error(`Invalid built-in page: ${id}`);
    }
    if (pages.has(id)) throw new Error(`Duplicate built-in route: ${id}`);
    pages.set(id, page);
  }
  for (const [id, page] of Object.entries(shell)) add(id, { ...page, pane: id });
  for (const plugin of plugins) {
    const { id, icon, feature, featureAny } = plugin;
    if (icons.has(icon)) throw new Error(`Duplicate built-in icon: ${icon}`);
    icons.add(icon);
    if ((feature && featureAny) || featureAny?.length === 0) throw new Error(`Invalid access gate: ${id}`);
    for (const source of plugin.renamedFrom ?? []) {
      if (!/^[a-z][a-z0-9-]*(\/[a-z][a-z0-9-]*)*$/.test(source) || redirects.has(source)) {
        throw new Error(`Invalid legacy route: ${source}`);
      }
      redirects.add(source);
    }
    add(id, { ...plugin, owner: plugin, pane: id });
    for (const [key, page] of Object.entries(plugin.routes ?? {})) {
      add(key, { ...page, owner: plugin, pane: page.ownPane ? key : id });
    }
    if (plugin.home && pages.get(plugin.home.split(/[/?]/)[0])?.owner !== plugin) {
      throw new Error(`Invalid home for ${id}: ${plugin.home}`);
    }
  }
  for (const source of redirects) {
    if (pages.has(source)) throw new Error(`Legacy route shadows page: ${source}`);
  }
  return pages;
}
