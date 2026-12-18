import { safeJsonParseArray } from './safeJson.ts';
// Single source of truth for the left-sidebar module list, shared by the
// collapsed Rail, the expanded Navigator, the phone BottomNav, the ⌘K "Go to"
// commands and the Settings → Appearance customizer. Users can reorder and hide
// modules, pin modules into a Favorites section and reorder the sections
// themselves (all persisted per-device in the `ui` store); these helpers are
// pure so they can be unit-tested (unit/sidebar.test.ts) without Svelte/auth
// state — the caller supplies the RBAC predicate and the already-permitted
// plugin list.

import type { IconName } from './components/Icon.svelte';
import type { Feature } from './api/types';

/**
 * Sidebar sections, macOS source-list style: every module belongs to exactly
 * one, and the Navigator renders them under collapsible headers (the Rail
 * draws a thin separator between them) — in THIS order by default, or in the
 * user's saved section order (see {@link resolveGroupOrder}). The user's saved
 * module order only ever rearranges modules WITHIN their section. Runtime
 * plugins get their own trailing section. A favorited module leaves its
 * section for the pinned-first Favorites section (see {@link sidebarSections}).
 */
export type SidebarGroupId = 'work' | 'automate' | 'build' | 'infra' | 'insight' | 'plugins';

export interface SidebarGroupDef {
  id: SidebarGroupId;
  label: string;
}

export const SIDEBAR_GROUPS: SidebarGroupDef[] = [
  { id: 'work', label: 'Work' },
  { id: 'automate', label: 'Automate' },
  { id: 'build', label: 'Build' },
  { id: 'infra', label: 'Infrastructure' },
  { id: 'insight', label: 'Insight' },
  { id: 'plugins', label: 'Plugins' },
];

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

/** A resolved, currently-available module (a built-in or a runtime plugin). */
export interface SidebarModule {
  id: string;
  icon: IconName;
  label: string;
  group: SidebarGroupId;
  keywords?: string;
  special?: boolean;
}

/** A permitted runtime plugin as the callers build it (its section is implied). */
export type SidebarPluginEntry = Omit<SidebarModule, 'group'>;

/**
 * Canonical default order — section by section, so the shipped flat order and
 * the grouped layout agree. Vault and Message Brokers have no RBAC feature key
 * (ungated). Runtime plugins are not listed here; they are appended at resolve
 * time (see {@link availableModules}).
 */
export const SIDEBAR_MODULES: SidebarModuleDef[] = [
  // ── Work ──
  // Home — the personal dashboard (views of live boxes). Ungated: every box
  // kind is gated individually by its own feature, so the page itself is safe
  // for any role.
  { id: 'home', icon: 'home', label: 'Home', group: 'work', keywords: 'dashboard overview boxes views' },
  { id: 'agents', icon: 'terminal', label: 'Agents', group: 'work', feature: 'agents', special: true, keywords: 'sessions terminal claude codex shell' },
  { id: 'threads', icon: 'threads', label: 'Threads', group: 'work', feature: 'agents', keywords: 'threads chat conversational agents v2 pandacode t3code multi-session split pins history files' },
  { id: 'rooms', icon: 'people', label: 'Rooms', group: 'work', feature: 'agents', keywords: 'collaborate join invite session room chat voice' },
  // ── Automate ──
  { id: 'workflows', icon: 'split', label: 'Workflows', group: 'automate', feature: 'workflows', keywords: 'pipeline steps runs pr review automation goal loop objective criteria iterate' },
  {
    id: 'scheduled-tasks',
    icon: 'user',
    label: 'Personal Agents',
    home: 'personal-agents',
    group: 'automate',
    feature: 'scheduled_tasks',
    keywords: 'cron recurring job report cadence hourly daily personal agents persona soul bot channels chat schedule recap',
  },
  // ── Build ──
  // IDE: projects and the built-in Scratches project (each user's scratch
  // folder, the same in every workspace; `#/workbench` forwards to it).
  { id: 'ide', icon: 'ide', label: 'IDE', group: 'build', feature: 'agents', keywords: 'ide editor code intellij goland debug breakpoints java go rust typescript javascript python lsp ssh refactor workbench scratch scratches scripts snippets format json markdown html mermaid d2 sql notes preview send' },
  { id: 'git', icon: 'branch', label: 'Git', group: 'build', feature: 'git', keywords: 'repos prs pull requests diff commit' },
  {
    id: 'product',
    icon: 'note',
    label: 'Product',
    // Create (the plain-words front door) is Product's first tab and landing.
    home: 'design/create',
    group: 'build',
    featureAny: ['product', 'design'],
    keywords: 'story jira confluence analysis rfc design hall studio frames graphics site 3d whiteboard canvas brand kit mockup diagram sketch excalidraw mermaid d2 spatial',
  },
  // Vault v3 — the file-backed docs home (Obsidian-parity markdown vaults, OKF).
  { id: 'vault', icon: 'book', label: 'Vault', group: 'build', keywords: 'docs notes markdown obsidian okf knowledge graph' },
  { id: 'skills-eval', icon: 'zap', label: 'Skills Lab', group: 'build', feature: 'skill_eval', keywords: 'skill lab evaluate validate review edit improve' },
  // ── Infrastructure ──
  // The unified hub: SSH/custom terminals + databases + Kafka clusters live in
  // ONE tree here, so there are no separate Database / Message Brokers entries —
  // their views (`#/database`, `#/brokers`) are reached by opening a row and
  // highlight this entry (see navIdForModule). Visible with EITHER feature.
  // Plain row (no nested open-connections list in the sidebar): open
  // connections already show as tabs on the Agents view.
  {
    id: 'connections',
    icon: 'plug',
    label: 'Connections',
    group: 'infra',
    featureAny: ['connections', 'database'],
    keywords: 'ssh mysql postgres redis mongodb clickhouse database kafka',
  },
  // AWS fronts seven keys (account mgmt + one per service) — visible when ANY
  // of them is viewable, same shape as Connections/Database.
  { id: 'aws', icon: 'cloud', label: 'AWS', group: 'infra', featureAny: ['aws', 'aws_s3', 'aws_sqs', 'aws_ec2', 'aws_athena', 'aws_eks', 'aws_rds'], keywords: 'amazon cloud s3 bucket sqs queue ec2 instance athena query eks account profile sso' },
  { id: 'kubernetes', icon: 'helm', label: 'Kubernetes', group: 'infra', feature: 'kubernetes', keywords: 'k8s kubectl k9s cluster context namespace pod deployment logs exec rollout argo argocd restart' },
  { id: 'containers', icon: 'containers', label: 'Containers', group: 'infra', feature: 'containers', keywords: 'docker kiri container compose stack image volume network runtime colima orbstack' },
  { id: 'ci', icon: 'pipeline', label: 'CI/CD', group: 'infra', feature: 'ci', keywords: 'jenkins ci cd pipeline github actions teamcity bitbucket build job jenkinsfile groovy stage log replay multibranch agent queue' },
  { id: 'api', icon: 'send', label: 'API', group: 'infra', feature: 'api_client', keywords: 'api client postman http request rest curl' },
  { id: 'browser', icon: 'compass', label: 'Browser', group: 'infra', feature: 'browser', keywords: 'reader mode tabs annotate url fetch page web' },
  { id: 'mcp', icon: 'server', label: 'MCP Control Plane', group: 'infra', feature: 'mcp', keywords: 'model context protocol server tool governance allowlist policy approval audit injection risk' },
  // ── Insight ──
  { id: 'insights', icon: 'gauge', label: 'Insights', group: 'insight', feature: 'insights', keywords: 'reports daily weekly monthly summary analytics activity' },
  { id: 'usage', icon: 'chart', label: 'Usage', group: 'insight', feature: 'usage', keywords: 'cost tokens clickhouse metrics cpu ram billing analytics' },
];

/** Narrows which modules every navigation surface offers — the phone's light
 *  version (lib/lightMode.svelte.ts) installs it. Callers read it inside their
 *  own deriveds, so a reactive scope re-renders them. null = every module. */
let moduleScope: ((id: string) => boolean) | null = null;

/** Install (or clear) the module scope; see {@link inModuleScope}. */
export function setModuleScope(fn: ((id: string) => boolean) | null): void {
  moduleScope = fn;
}

/** Whether a module id (or an {@link EXTRA_GOTO} id) is inside the scope. */
export function inModuleScope(id: string): boolean {
  return !moduleScope || moduleScope(id);
}

/**
 * The modules the current user may see: built-ins filtered by the RBAC `can`
 * predicate (ungated ones always pass), with the already-permitted runtime
 * plugins appended (in the Plugins section), all inside the module scope
 * (`unscoped` skips it: the sidebar's known-module bookkeeping must see every
 * module, or switching the light version off would re-surface hidden ones).
 * Order here is the registry/plugin order — call {@link resolveOrder} to
 * apply the user's saved arrangement.
 */
export function availableModules(
  can: (feature: Feature) => boolean,
  plugins: SidebarPluginEntry[],
  opts: { unscoped?: boolean } = {},
): SidebarModule[] {
  const all = allowedModules(can, plugins);
  return opts.unscoped ? all : all.filter((m) => inModuleScope(m.id));
}

function allowedModules(can: (feature: Feature) => boolean, plugins: SidebarPluginEntry[]): SidebarModule[] {
  const builtins = SIDEBAR_MODULES.filter((m) =>
    m.featureAny ? m.featureAny.some(can) : m.feature == null || can(m.feature),
  ).map(
    (m): SidebarModule => ({
      id: m.id,
      icon: m.icon,
      label: m.label,
      group: m.group,
      keywords: m.keywords,
      special: m.special,
    }),
  );
  return [...builtins, ...plugins.map((p): SidebarModule => ({ ...p, group: 'plugins' }))];
}

/**
 * Whether the user may open the built-in module behind a route (its first
 * segment), using the SAME gate {@link availableModules} applies — so a link
 * list outside the sidebar (the Automate chooser, S20-307) never sends a user
 * to a module their role or a disabled feature hides. A route with no
 * registry entry is allowed (it has no gate of its own to check).
 */
export function routeAllowed(route: string, can: (feature: Feature) => boolean): boolean {
  const id = route.split(/[/?]/)[0];
  // `#/canvas` only forwards into Design Hall now, so the Hall's grant gates it.
  if (id === 'design' || id === 'canvas') return can('design');
  if (id === 'personal-agents') return can('scheduled_tasks');
  if (id === 'workbench') return can('agents');
  const m = SIDEBAR_MODULES.find((x) => x.id === id);
  if (!m) return true;
  return m.featureAny ? m.featureAny.some(can) : m.feature == null || can(m.feature);
}

/**
 * The sidebar entry a router module belongs to. Merged views highlight their
 * unified parent module: Database / Message Brokers → Connections, Design Hall
 * / Whiteboard → Product, and Scheduled Tasks → the Personal Agents entry
 * (whose id is still `scheduled-tasks`).
 */
/** The route a sidebar entry opens on (its `home`, else its id). */
export function moduleHome(id: string): string {
  if (id === 'settings') return 'settings/appearance';
  return SIDEBAR_MODULES.find((m) => m.id === id)?.home ?? id;
}

export function navIdForModule(routerModule: string): string {
  if (routerModule === 'database' || routerModule === 'brokers') return 'connections';
  if (routerModule === 'design' || routerModule === 'canvas') return 'product';
  if (routerModule === 'personal-agents') return 'scheduled-tasks';
  if (routerModule === 'workbench') return 'ide';
  // The older goal loops' history lives under Workflows (goal.md §5.2).
  if (routerModule === 'loops') return 'workflows';
  return routerModule;
}

/**
 * The sidebar id a route highlights (`router.parts`). Plugin entries carry a
 * `plugin/<slug>` id while the route module is just `plugin`; Agents also owns
 * the default ('') route; database/brokers highlight Connections.
 */
export function activeNavId(parts: string[]): string {
  const mod = (parts[0] ?? '').split('?')[0] ?? '';
  if (mod === 'plugin') return `plugin/${parts[1] ?? ''}`;
  if (mod === '') return 'agents';
  return navIdForModule(mod);
}

/**
 * Order `available` by the user's saved id order. An available id NOT present
 * in `savedOrder` (a newly-shipped module, a freshly-installed plugin, a
 * just-granted feature, or one that was gated off when the order was saved)
 * is anchored right after its nearest registry predecessor in the same
 * section, or before its nearest successor when it is the section's first —
 * never dumped at the bottom of its section. Saved ids that are no longer
 * available are ignored. The result is the FULL resolved order (visible + hidden).
 */
export function resolveOrder(available: SidebarModule[], savedOrder: readonly string[]): SidebarModule[] {
  const byId = new Map(available.map((m) => [m.id, m]));
  const ordered: SidebarModule[] = [];
  for (const id of savedOrder) {
    const m = byId.get(id);
    if (m) {
      ordered.push(m);
      byId.delete(id);
    }
  }
  // In registry order, so a run of unsaved neighbours keeps its own order.
  available.forEach((m, i) => {
    if (byId.delete(m.id)) ordered.splice(anchorSlot(ordered, available, i), 0, m);
  });
  return ordered;
}

/** Where `available[i]` goes in `ordered`: after its nearest same-section
 *  predecessor already placed, else before its nearest placed successor,
 *  else at the end. */
function anchorSlot(ordered: SidebarModule[], available: SidebarModule[], i: number): number {
  const group = available[i].group;
  for (let p = i - 1; p >= 0; p--) {
    const at = available[p].group === group ? ordered.indexOf(available[p]) : -1;
    if (at >= 0) return at + 1;
  }
  for (let n = i + 1; n < available.length; n++) {
    const at = available[n].group === group ? ordered.indexOf(available[n]) : -1;
    if (at >= 0) return at;
  }
  return ordered.length;
}

/**
 * The order to SAVE after a reorder: `next` (the ids the user can see now)
 * with every saved id that isn't among them kept in its slot — right after
 * the id that preceded it in `saved` — so a module gated off at save time (a
 * role, a disabled feature, a plugin not loaded yet) doesn't lose its place.
 * Ids that can never come back (a retired built-in) are dropped.
 */
export function mergeSavedOrder(
  next: readonly string[],
  saved: readonly string[],
  registry: readonly SidebarModuleDef[] = SIDEBAR_MODULES,
): string[] {
  const out = [...next];
  const builtin = new Set(registry.map((m) => m.id));
  let anchor = -1;
  for (const id of saved) {
    const at = out.indexOf(id);
    if (at >= 0) anchor = at;
    else if (builtin.has(id) || id.startsWith('plugin/')) out.splice(++anchor, 0, id);
  }
  return out;
}

/** The visible subset of a resolved order: everything not in `hidden`. */
export function visibleOrder(ordered: SidebarModule[], hidden: string[]): SidebarModule[] {
  const h = new Set(hidden);
  return ordered.filter((m) => !h.has(m.id));
}

/** The Favorites section's id. Not a module group — any module can be
 *  favorited — so it is never a {@link SidebarModule.group}. */
export const FAVORITES_ID = 'favorites';

export interface ReconcileSidebarInput {
  order: readonly string[];
  hidden: readonly string[];
  favorites: readonly string[];
  collapsedGroups: readonly string[];
  groupOrder: readonly string[];
  /** Built-in module ids already seen on this device (`null` on first upgrade). */
  knownModules: readonly string[] | null;
  /** Built-in ids this user can open right now. Given, a module is surfaced
   *  and recorded as known only once it is among them (one gated off by a
   *  role or a disabled feature stays "new" until it is granted); omitted,
   *  every registry id counts as available. */
  available?: readonly string[];
  /** Override registry for unit tests; defaults to {@link SIDEBAR_MODULES}. */
  registry?: readonly SidebarModuleDef[];
}

export interface ReconcileSidebarResult {
  order: string[];
  hidden: string[];
  favorites: string[];
  collapsedGroups: string[];
  knownModules: string[];
  changed: boolean;
}

/**
 * Surface newly-shipped (or newly granted) built-in modules in an
 * already-customized sidebar once, then record `knownModules` so any later
 * hide / unfavorite / collapse by the user sticks permanently.
 */
export function reconcileNewSidebarModules(input: ReconcileSidebarInput): ReconcileSidebarResult {
  const registry = input.registry ?? SIDEBAR_MODULES;
  const builtinIds = registry.map((m) => m.id);
  const order = [...input.order];
  let hidden = [...input.hidden];
  let favorites = [...input.favorites];
  let collapsedGroups = [...input.collapsedGroups];

  const isCustomized =
    order.length > 0 ||
    hidden.length > 0 ||
    favorites.length > 0 ||
    collapsedGroups.length > 0 ||
    input.groupOrder.length > 0;

  let newIds: string[] = [];
  if (isCustomized) {
    if (input.knownModules !== null) {
      const known = new Set(input.knownModules);
      newIds = builtinIds.filter((id) => !known.has(id));
    } else {
      // Upgrading from before `otto_sidebar_known_modules` existed:
      // detect modules missing from a saved `order` plus `threads` when not
      // already explicitly placed/hidden/favorited.
      const mentioned = new Set([...order, ...hidden, ...favorites]);
      if (order.length > 0) {
        newIds = builtinIds.filter((id) => !mentioned.has(id));
      } else if (!mentioned.has('threads') && builtinIds.includes('threads')) {
        newIds = ['threads'];
      }
    }
  }

  // What this device had already seen before this run (the legacy path: what
  // the saved prefs mention).
  const seen = new Set(input.knownModules ?? (isCustomized ? builtinIds.filter((id) => !newIds.includes(id)) : []));
  const avail = input.available ? new Set(input.available) : null;
  if (avail) newIds = newIds.filter((id) => avail.has(id));
  const knownModules = avail ? builtinIds.filter((id) => seen.has(id) || avail.has(id)) : builtinIds;

  let mutated = false;
  for (const id of newIds) {
    const def = registry.find((m) => m.id === id);
    if (!def) continue;

    if (hidden.includes(id)) {
      hidden = hidden.filter((x) => x !== id);
      mutated = true;
    }

    if (collapsedGroups.includes(def.group)) {
      collapsedGroups = collapsedGroups.filter((g) => g !== def.group);
      mutated = true;
    }

    if (order.length > 0 && !order.includes(id)) {
      const siblings = registry.filter((m) => m.group === def.group).map((m) => m.id);
      const selfIdx = siblings.indexOf(id);
      let inserted = false;
      for (let p = selfIdx - 1; p >= 0; p--) {
        const at = order.indexOf(siblings[p]);
        if (at >= 0) {
          order.splice(at + 1, 0, id);
          inserted = true;
          break;
        }
      }
      if (!inserted) {
        for (let s = selfIdx + 1; s < siblings.length; s++) {
          const at = order.indexOf(siblings[s]);
          if (at >= 0) {
            order.splice(at, 0, id);
            inserted = true;
            break;
          }
        }
      }
      if (!inserted) order.push(id);
      mutated = true;
    }

    if (favorites.length > 0 && !favorites.includes(id)) {
      const siblings = registry.filter((m) => m.group === def.group && m.id !== id).map((m) => m.id);
      const favOrHidden = new Set([...favorites, ...hidden]);
      const allSiblingsMoved =
        siblings.length > 0 &&
        siblings.every((s) => favOrHidden.has(s)) &&
        siblings.some((s) => favorites.includes(s));

      if (id === 'threads' && favorites.includes('agents')) {
        // Agents renders its inline session tree inside Favorites (without
        // agentsLast), so pin Threads directly above Agents where it's visible.
        favorites = insertFavorite(favorites, 'threads', 'agents');
        mutated = true;
      } else if (allSiblingsMoved) {
        favorites = favorites.includes('agents')
          ? insertFavorite(favorites, id, 'agents')
          : insertFavorite(favorites, id);
        mutated = true;
      }
    }
  }

  const knownSame =
    input.knownModules !== null &&
    input.knownModules.length === knownModules.length &&
    input.knownModules.every((id, i) => id === knownModules[i]);

  return {
    order,
    hidden,
    favorites,
    collapsedGroups,
    knownModules,
    changed: mutated || !knownSame,
  };
}

/** A rendered section: one of {@link SIDEBAR_GROUPS} or Favorites. */
export type SidebarSectionId = SidebarGroupId | typeof FAVORITES_ID;

export interface SidebarSectionDef {
  id: SidebarSectionId;
  label: string;
}

/** Favorites: always the FIRST section, and only rendered while it holds at
 *  least one module the user can see. */
export const FAVORITES_SECTION: SidebarSectionDef = { id: FAVORITES_ID, label: 'Favorites' };

/** One rendered sidebar section: its definition + its modules in display order. */
export interface SidebarSection {
  group: SidebarSectionDef;
  modules: SidebarModule[];
}

/**
 * The section order: the user's saved group ids first (duplicates, unknown ids
 * and `favorites` — which is always first — are ignored), then every group the
 * saved list doesn't mention in the shipped {@link SIDEBAR_GROUPS} order, so a
 * newly-shipped section is appended and never lost.
 */
export function resolveGroupOrder(saved: readonly string[]): SidebarGroupDef[] {
  const byId = new Map(SIDEBAR_GROUPS.map((g) => [g.id as string, g]));
  const out: SidebarGroupDef[] = [];
  for (const id of saved) {
    const g = byId.get(id);
    if (g) {
      out.push(g);
      byId.delete(id);
    }
  }
  for (const g of SIDEBAR_GROUPS) if (byId.has(g.id)) out.push(g);
  return out;
}

/**
 * Split an ordered module list into sections — in {@link SIDEBAR_GROUPS} order,
 * or the user's `groupOrder` (resolved by {@link resolveGroupOrder}) — keeping
 * each module's relative (saved) order inside its section. Empty sections are
 * dropped — so a section whose modules are all hidden disappears.
 */
export function groupModules(list: SidebarModule[], groupOrder: readonly string[] = []): SidebarSection[] {
  return resolveGroupOrder(groupOrder)
    .map((group) => ({
      group,
      modules: list.filter((m) => m.group === group.id),
    }))
    .filter((s) => s.modules.length > 0);
}

/**
 * The favorited modules of `list`, in the user's `favorites` order. `list` is
 * already RBAC/feature-filtered, so a favorite the user can't see (a revoked
 * feature, an uninstalled plugin, an unknown id) is simply skipped — its id
 * stays saved, and it returns to its slot if it becomes available again.
 */
export function favoriteModules(list: SidebarModule[], favorites: readonly string[]): SidebarModule[] {
  const byId = new Map(list.map((m) => [m.id, m]));
  const out: SidebarModule[] = [];
  for (const id of favorites) {
    const m = byId.get(id);
    if (m) {
      out.push(m);
      byId.delete(id); // a duplicated saved id renders once
    }
  }
  return out;
}

/**
 * A section's modules as the Navigator draws them outside edit mode. Agents
 * renders its whole session list (plus channel groups and the archive)
 * inline, so any module saved after it in the same section — Threads and
 * Rooms in Work — sat below every session, out of sight until favorited. It renders last; the saved order (and edit mode) are unchanged.
 * Not applied to Favorites: that section is the user's own explicit order.
 */
export function agentsLast(mods: SidebarModule[]): SidebarModule[] {
  const i = mods.findIndex((m) => m.id === 'agents');
  return i < 0 || i === mods.length - 1 ? mods : [...mods.slice(0, i), ...mods.slice(i + 1), mods[i]];
}

/**
 * The sections the sidebar renders: Favorites first (only when it holds at
 * least one module of `list`), then every group in the user's section order.
 * A favorited module appears ONLY in Favorites — it leaves its own group, and
 * returns to its saved slot there when unfavorited.
 */
export function sidebarSections(
  list: SidebarModule[],
  favorites: readonly string[],
  groupOrder: readonly string[] = [],
): SidebarSection[] {
  const favs = favoriteModules(list, favorites);
  const favIds = new Set(favs.map((m) => m.id));
  const rest = groupModules(
    list.filter((m) => !favIds.has(m.id)),
    groupOrder,
  );
  return favs.length > 0 ? [{ group: FAVORITES_SECTION, modules: favs }, ...rest] : rest;
}

/**
 * `ids` with `id` swapped one slot up (`delta` -1) or down (+1) with its
 * nearest neighbour that `present` accepts — so a move is always visible even
 * when the saved list holds ids that aren't rendered (a hidden-by-RBAC
 * favorite, an empty section). Returns null when there is no such neighbour
 * (already first / last) or `id` isn't in `ids`.
 */
export function moveAmong(
  ids: readonly string[],
  id: string,
  delta: -1 | 1,
  present: (id: string) => boolean = () => true,
): string[] | null {
  const i = ids.indexOf(id);
  if (i < 0) return null;
  let j = i + delta;
  while (j >= 0 && j < ids.length && !present(ids[j])) j += delta;
  if (j < 0 || j >= ids.length) return null;
  const next = [...ids];
  [next[i], next[j]] = [next[j], next[i]];
  return next;
}

/**
 * Drag-reorder: `ids` with `from` pulled out and reinserted at `to`'s slot (so
 * it lands before `to` when dragged up, after it when dragged down). Returns
 * null when either id is missing or they're the same.
 */
export function reorderAmong(ids: readonly string[], from: string, to: string): string[] | null {
  if (from === to) return null;
  const i = ids.indexOf(from);
  const j = ids.indexOf(to);
  if (i < 0 || j < 0) return null;
  const next = [...ids];
  next.splice(i, 1);
  next.splice(j, 0, from);
  return next;
}

/**
 * `favorites` with `id` added — before `beforeId` when given and present
 * (dropping a row onto a favorite), else at the end. An id already there is
 * moved, never duplicated.
 */
export function insertFavorite(favorites: readonly string[], id: string, beforeId?: string | null): string[] {
  const next = favorites.filter((x) => x !== id);
  const at = beforeId ? next.indexOf(beforeId) : -1;
  if (at < 0) next.push(id);
  else next.splice(at, 0, id);
  return next;
}

/**
 * The full resolved order with `id` moved one slot up (`delta` -1) or down (+1)
 * WITHIN its section: it swaps with its nearest same-section neighbour, so every
 * move is visible even when an old saved flat order interleaves sections.
 * Returns null when there is no neighbour that way (already first / last).
 */
export function moveWithinGroup(
  ordered: SidebarModule[], id: string, delta: -1 | 1, favorites: readonly string[] = [],
): string[] | null {
  const ids = ordered.map((m) => m.id);
  const i = ids.indexOf(id);
  if (i < 0) return null;
  const group = ordered[i].group;
  let j = i + delta;
  // Pinned rows now live in Favorites. Keep their original slots for unpin.
  while (j >= 0 && j < ordered.length && (ordered[j].group !== group || favorites.includes(ordered[j].id))) j += delta;
  if (j < 0 || j >= ordered.length) return null;
  [ids[i], ids[j]] = [ids[j], ids[i]];
  return ids;
}

/** Display name of a section. */
export function groupLabel(group: SidebarGroupId): string {
  return SIDEBAR_GROUPS.find((g) => g.id === group)?.label ?? '';
}

/**
 * Display label for a router module id (the phone top bar). Registry label when
 * the route has a sidebar entry, else a known name for the routes that don't
 * (Database / Message Brokers live under Connections), else the id with its
 * first letter capitalised — never the raw kebab-case id.
 */
export function moduleLabel(routerModule: string): string {
  const def = SIDEBAR_MODULES.find((m) => m.id === routerModule);
  if (def) return def.label;
  const other: Record<string, string> = {
    database: 'Database',
    brokers: 'Message Brokers',
    design: 'Product',
    canvas: 'Whiteboard',
    'personal-agents': 'Personal Agents',
    workbench: 'IDE',
    settings: 'Settings',
    walkthroughs: 'Help',
    plugin: 'Plugin',
  };
  return other[routerModule] ?? routerModule.replace(/-/g, ' ').replace(/^./, (c) => c.toUpperCase());
}

/** One ⌘K "Go to …" destination. `route` is passed to `router.openModule` for a
 *  sidebar module (`viaModule`) or to `router.go` for a route that has no
 *  sidebar row of its own. */
export interface GoToEntry {
  id: string;
  title: string;
  /** Secondary text: the sidebar section (or where the route lives). */
  detail: string;
  keywords: string;
  route: string;
  viaModule: boolean;
}

/** Routes the user can reach but that have no sidebar entry of their own. They
 *  sit here, beside the registry, so ⌘K, the ⌥Space bar and the sidebar are all
 *  derived from ONE file and cannot drift. Canvas is NOT here: it is Design
 *  Hall's Whiteboard studio, so "Go to Design Hall" (whose keywords carry
 *  canvas / whiteboard / excalidraw) is its one ⌘K door. */
export const EXTRA_GOTO: readonly { id: string; label: string; route: string; detail: string; keywords: string; viaModule?: boolean }[] = [
  { id: 'brokers', label: 'Message Brokers', route: 'brokers', detail: 'Infrastructure', keywords: 'message broker kafka redpanda topic consumer producer partition schema registry avro protobuf' },
  { id: 'walkthroughs', label: 'Help', route: 'walkthroughs', detail: 'Guides, shortcuts and walkthroughs', keywords: 'help guide guides readme docs shortcuts keys intro tour film video walkthroughs onboarding', viaModule: true },
];

/**
 * Every "Go to …" destination for ⌘K: one per available sidebar module (built-ins
 * + permitted plugins) plus the {@link EXTRA_GOTO} routes. Pass `availableModules(…)`.
 * `core.go-<id>` ids are stable (they key palette frecency).
 */
export function goToEntries(mods: SidebarModule[]): GoToEntry[] {
  const fromModules = mods.map((m): GoToEntry => ({
    id: `core.go-${m.id}`,
    title: `Go to ${m.label}`,
    detail: groupLabel(m.group),
    keywords: `module ${m.id.replace(/[-/]/g, ' ')} ${groupLabel(m.group)} ${m.keywords ?? ''}`,
    route: m.id,
    viaModule: true,
  }));
  const taken = new Set(mods.map((m) => m.id));
  const extras = EXTRA_GOTO.filter((e) => !taken.has(e.id) && inModuleScope(e.id)).map((e): GoToEntry => ({
    id: `core.go-${e.id}`,
    title: `Go to ${e.label}`,
    detail: e.detail,
    keywords: e.keywords,
    route: e.route,
    viaModule: e.viaModule ?? false,
  }));
  return [...fromModules, ...extras];
}

const SIDEBAR_LS_KEYS = {
  order: 'otto_sidebar_order',
  hidden: 'otto_sidebar_hidden',
  collapsedGroups: 'otto_sidebar_groups_collapsed',
  favorites: 'otto_sidebar_favorites',
  knownModules: 'otto_sidebar_known_modules',
} as const;

export function loadReconciledSidebarStorage(
  lsGet: (k: string) => string | null,
  lsGetStrings: (k: string) => string[],
  lsSet: (k: string, v: string) => void,
  groupOrder: readonly string[],
  available?: readonly string[],
): ReconcileSidebarResult {
  const rawKnown = lsGet(SIDEBAR_LS_KEYS.knownModules);
  let knownModules: string[] | null = null;
  if (rawKnown !== null) {
    try {
      const parsed: unknown = safeJsonParseArray<unknown>(rawKnown, []);
      if (Array.isArray(parsed)) knownModules = parsed.filter((x): x is string => typeof x === 'string');
    } catch {
      /* malformed JSON treated as unknown */
    }
  }
  const reconciled = reconcileNewSidebarModules({
    order: lsGetStrings(SIDEBAR_LS_KEYS.order),
    hidden: lsGetStrings(SIDEBAR_LS_KEYS.hidden),
    favorites: lsGetStrings(SIDEBAR_LS_KEYS.favorites),
    collapsedGroups: lsGetStrings(SIDEBAR_LS_KEYS.collapsedGroups),
    groupOrder,
    knownModules,
    available,
  });
  if (reconciled.changed) {
    if (reconciled.order.length > 0 || lsGet(SIDEBAR_LS_KEYS.order) !== null) {
      lsSet(SIDEBAR_LS_KEYS.order, JSON.stringify(reconciled.order));
    }
    if (reconciled.hidden.length > 0 || lsGet(SIDEBAR_LS_KEYS.hidden) !== null) {
      lsSet(SIDEBAR_LS_KEYS.hidden, JSON.stringify(reconciled.hidden));
    }
    if (reconciled.favorites.length > 0 || lsGet(SIDEBAR_LS_KEYS.favorites) !== null) {
      lsSet(SIDEBAR_LS_KEYS.favorites, JSON.stringify(reconciled.favorites));
    }
    if (reconciled.collapsedGroups.length > 0 || lsGet(SIDEBAR_LS_KEYS.collapsedGroups) !== null) {
      lsSet(SIDEBAR_LS_KEYS.collapsedGroups, JSON.stringify(reconciled.collapsedGroups));
    }
    lsSet(SIDEBAR_LS_KEYS.knownModules, JSON.stringify(reconciled.knownModules));
  }
  return reconciled;
}

export function persistKnownSidebarModules(lsSet: (k: string, v: string) => void): void {
  lsSet(SIDEBAR_LS_KEYS.knownModules, JSON.stringify(SIDEBAR_MODULES.map((m) => m.id)));
}
