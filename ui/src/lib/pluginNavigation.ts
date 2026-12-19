import type { SidebarPluginEntry } from './sidebar.ts';

/** = otto-server plugins.rs `valid_slug`. */
export function pluginSlugOk(slug: string): boolean {
  return /^[a-z][a-z0-9-]{0,63}$/.test(slug);
}

interface RuntimeEntry {
  slug: string;
  name: string;
  icon: SidebarPluginEntry['icon'];
  has_ui: boolean;
}

/** All navigation surfaces offer the same permitted runtime UIs. A stopped
 *  service may still have a page (it includes the restart action), while a
 *  service with no UI must never create a dead sidebar link. */
export function runtimePluginEntries(
  list: readonly RuntimeEntry[],
  canView: (slug: string) => boolean,
): SidebarPluginEntry[] {
  return list
    .filter((p) => p.has_ui && pluginSlugOk(p.slug) && canView(p.slug))
    .map((p) => ({ id: `plugin/${p.slug}`, icon: p.icon, label: p.name }));
}
