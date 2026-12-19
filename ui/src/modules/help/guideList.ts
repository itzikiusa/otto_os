// Guide files → the ordered guide list (shared by the page's index and the
// lazy full text, modules/help/sectionsIndex.ts + sections.ts).
import { SIDEBAR_MODULES, groupLabel } from '../../lib/sidebar';
import { normalizeGroup, orderSections, parseSection, type GuideSection } from './guide';

/** A module guide whose frontmatter group is missing/unknown lands in its
 *  sidebar section. */
function sidebarGroup(id: string) {
  const def = SIDEBAR_MODULES.find((m) => m.id === id);
  return def ? normalizeGroup(groupLabel(def.group)) : null;
}

export function buildGuides(files: Record<string, string>): GuideSection[] {
  const seen = new Set<string>();
  const out: GuideSection[] = [];
  for (const [path, raw] of Object.entries(files)) {
    const s = parseSection(path, raw, sidebarGroup);
    if (!s || seen.has(s.id)) continue; // unusable or a duplicate id: first wins
    seen.add(s.id);
    out.push(s);
  }
  // A plugin's other routes follow the page in the sidebar.
  const order = SIDEBAR_MODULES.flatMap((m) => [m.id, ...Object.keys(m.routes ?? {})]);
  return orderSections(out, order);
}
