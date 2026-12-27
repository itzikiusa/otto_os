// The composition root for bundled UI plugins. Only metadata and literal
// dynamic imports belong here. Reading the registry must never mount a page,
// start a service, read user state or evaluate a feature module.
import { indexBuiltinPages, type BuiltinPlugin } from './registry.ts';

/**
 * Canonical default order — section by section, so the shipped flat order and
 * the grouped layout agree. Vault and Message Brokers have no RBAC feature key
 * (ungated). Runtime plugins are not listed here; they are appended at resolve
 * time by availableModules in lib/sidebar.ts.
 */
export const SIDEBAR_MODULES: BuiltinPlugin[] = [
  // ── Work ──
  // Home — the personal dashboard (views of live boxes). Ungated: every box
  // kind is gated individually by its own feature, so the page itself is safe
  // for any role.
  { id: 'home', icon: 'home', label: 'Home', group: 'work', keywords: 'dashboard overview boxes views',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/home/HomePage.svelte'),
  },
  { id: 'agents', icon: 'terminal', label: 'Agents', group: 'work', feature: 'agents', special: true, keywords: 'sessions terminal claude codex shell',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/agents/AgentsPage.svelte'),
  },
  { id: 'threads', icon: 'threads', label: 'Threads', group: 'work', feature: 'agents', keywords: 'threads chat conversational agents v2 pandacode t3code multi-session split pins history files',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/threads/ThreadsPage.svelte'),
  },
  { id: 'rooms', icon: 'people', label: 'Rooms', group: 'work', feature: 'agents', keywords: 'collaborate join invite session room chat voice',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../shell/RoomsRoute.svelte'),
  },
  // ── Automate ──
  { id: 'workflows', icon: 'split', label: 'Workflows', group: 'automate', feature: 'workflows', keywords: 'pipeline steps runs pr review automation goal loop objective criteria iterate',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/workflows/WorkflowsPage.svelte'),
    routes: {
      loops: { label: 'Goal Loops', ownPane: true, ownAccess: true, keepAlive: true, telemetry: true, commandPane: true, load: () => import('../modules/loops/LoopsPage.svelte') },
    },
  },
  {
    id: 'scheduled-tasks',
    icon: 'user',
    label: 'Personal Agents',
    home: 'personal-agents',
    group: 'automate',
    feature: 'scheduled_tasks',
    keywords: 'cron recurring job report cadence hourly daily personal agents persona soul bot channels chat schedule recap',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/scheduled-tasks/ScheduledTasksPage.svelte'),
    routes: {
      'personal-agents': { label: 'Personal Agents', keepAlive: true, telemetry: true, commandOpen: true, load: () => import('../modules/personal-agents/PersonalAgentsPage.svelte') },
    },
  },
  // ── Build ──
  // IDE: projects and the built-in Scratches project (each user's scratch
  // folder, the same in every workspace; `#/workbench` forwards to it).
  { id: 'ide', icon: 'ide', label: 'IDE', group: 'build', feature: 'agents', keywords: 'ide editor code intellij goland debug breakpoints java go rust typescript javascript python lsp ssh refactor workbench scratch scratches scripts snippets format json markdown html mermaid d2 sql notes preview send',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../shell/IdeRoute.svelte'),
    routes: {
      workbench: { label: 'IDE', telemetry: true, commandOpen: true, commandPane: true, load: () => import('../modules/ide/ScratchesRedirect.svelte') },
    },
  },
  { id: 'factory', icon: 'layers', label: 'Factory', group: 'build', feature: 'agents', keywords: 'factory work items queue board spec plan build verify review ship pull request agents',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/factory/FactoryPage.svelte'),
  },
  { id: 'git', icon: 'branch', label: 'Git', group: 'build', feature: 'git', keywords: 'repos prs pull requests diff commit',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/git/GitPage.svelte'),
  },
  {
    id: 'design',
    renamedFrom: ['product/design'],
    icon: 'designHall',
    label: 'Design Hall',
    home: 'design/create',
    group: 'build',
    feature: 'design',
    keywords: 'create design hall studio frames graphics site 3d whiteboard canvas brand kit mockup diagram sketch excalidraw mermaid d2 spatial voice tts speech',
    telemetry: true, commandOpen: true,
    keepAlive: true, load: () => import('../modules/design-hall/DesignHallPage.svelte'),
    routes: {
      canvas: { label: 'Whiteboard', telemetry: true, commandOpen: true, load: () => import('../modules/canvas/CanvasRedirect.svelte') },
    },
  },
  {
    id: 'product',
    icon: 'note',
    label: 'Product',
    group: 'build',
    feature: 'product',
    keywords: 'story stories jira confluence analysis rfc learnings',
    optional: {
      defaultEnabled: false,
      description: 'Open saved stories, analyses and learnings. Turning this off leaves saved work and automations intact.',
    },
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/product/ProductPage.svelte'),
  },
  // Vault v3 — the file-backed docs home (Obsidian-parity markdown vaults, OKF).
  { id: 'vault', icon: 'book', label: 'Vault', group: 'build', keywords: 'docs notes markdown obsidian okf knowledge graph',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/vault/VaultPage.svelte'),
  },
  { id: 'skills-eval', icon: 'zap', label: 'Skills Lab', group: 'build', feature: 'skill_eval', keywords: 'skill lab evaluate validate review edit improve',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/skills-lab/SkillsLabPage.svelte'),
  },
  // ── Infrastructure ──
  // The unified hub: SSH/custom terminals + databases + Kafka clusters live in
  // ONE tree here, so there are no separate Database / Message Brokers entries —
  // their views (`#/database`, `#/brokers`) are reached by opening a row and
  // highlight this entry. Visible with EITHER feature.
  // Plain row (no nested open-connections list in the sidebar): open
  // connections already show as tabs on the Agents view.
  {
    id: 'connections',
    icon: 'plug',
    label: 'Connections',
    group: 'infra',
    featureAny: ['connections', 'database'],
    keywords: 'ssh mysql postgres redis mongodb clickhouse database kafka',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/connections/ConnectionsPage.svelte'),
    routes: {
      database: { label: 'Database', ownAccess: true, keepAlive: true, telemetry: true, commandOpen: true, load: () => import('../modules/database/DatabasePage.svelte') },
      brokers: { label: 'Message Brokers', ownAccess: true, keepAlive: true, telemetry: true, commandOpen: true, load: () => import('../modules/brokers/BrokersPage.svelte') },
    },
  },
  // AWS fronts seven keys (account mgmt + one per service) — visible when ANY
  // of them is viewable, same shape as Connections/Database.
  { id: 'aws', icon: 'cloud', label: 'AWS', group: 'infra', featureAny: ['aws', 'aws_s3', 'aws_sqs', 'aws_ec2', 'aws_athena', 'aws_eks', 'aws_rds'], keywords: 'amazon cloud s3 bucket sqs queue ec2 instance athena query eks account profile sso',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/aws/AwsPage.svelte'),
  },
  { id: 'kubernetes', icon: 'helm', label: 'Kubernetes', group: 'infra', feature: 'kubernetes', keywords: 'k8s kubectl k9s cluster context namespace pod deployment logs exec rollout argo argocd restart',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/kubernetes/KubernetesPage.svelte'),
  },
  { id: 'containers', icon: 'containers', label: 'Containers', group: 'infra', feature: 'containers', keywords: 'docker kiri container compose stack image volume network runtime colima orbstack',
    telemetry: true, commandOpen: true,
    keepAlive: true, load: () => import('../modules/containers/ContainersPage.svelte'),
  },
  { id: 'ci', icon: 'pipeline', label: 'CI/CD', group: 'infra', feature: 'ci', keywords: 'jenkins ci cd pipeline github actions teamcity bitbucket build job jenkinsfile groovy stage log replay multibranch agent queue',
    renamedFrom: ['jenkins'],
    telemetry: true, commandOpen: true,
    keepAlive: true, load: () => import('../modules/ci/CiPage.svelte'),
  },
  { id: 'api', icon: 'send', label: 'API', group: 'infra', feature: 'api_client', keywords: 'api client postman http request rest curl',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/api/ApiPage.svelte'),
  },
  { id: 'browser', icon: 'compass', label: 'Browser', group: 'infra', feature: 'browser', keywords: 'reader mode tabs annotate url fetch page web',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/browser/BrowserView.svelte'),
  },
  { id: 'mcp', icon: 'server', label: 'MCP', group: 'infra', feature: 'mcp', keywords: 'model context protocol control plane server tool governance allowlist policy approval audit injection risk',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/mcp/McpPage.svelte'),
  },
  // ── Insight ──
  { id: 'insights', icon: 'gauge', label: 'Insights', group: 'insight', feature: 'insights', keywords: 'reports daily weekly monthly summary analytics activity',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/insights/InsightsPage.svelte'),
  },
  { id: 'usage', icon: 'chart', label: 'Usage', group: 'insight', feature: 'usage', keywords: 'cost tokens clickhouse metrics cpu ram billing analytics',
    telemetry: true, commandOpen: true, commandPane: true,
    keepAlive: true, load: () => import('../modules/usage/UsagePage.svelte'),
  },
];

// Shell-owned pages do not participate in sidebar preferences or plugin
// activation. The route gate is private to the shell.
export const ROUTE_GATE = 'route-gate';
export const BUILTIN_PAGES = indexBuiltinPages(SIDEBAR_MODULES, {
  settings: { label: 'Settings', keepAlive: true, telemetry: true, commandOpen: true, commandPane: true, load: () => import('../modules/settings/Settings.svelte') },
  walkthroughs: { label: 'Help', keepAlive: true, telemetry: true, load: () => import('../modules/help/Walkthroughs.svelte') },
  plugin: { label: 'Plugin', keepAlive: true, noPrefetch: true, telemetry: true, load: () => import('../shell/PluginRoute.svelte') },
  snip: { label: 'Snip', noPrefetch: true, telemetry: true, load: () => import('../modules/snip/SnipEditor.svelte') },
  'route-gate': { label: 'Page not found', noPrefetch: true, load: () => import('../shell/RouteGate.svelte') },
});

export const OPTIONAL_PLUGINS = SIDEBAR_MODULES.filter((plugin) => plugin.optional);

// Match the most specific prefix first. Preserve the original subpath and
// query so a legacy document link still opens that document.
export const LEGACY_ROUTES = SIDEBAR_MODULES.flatMap(({ id, renamedFrom }) =>
  (renamedFrom ?? []).map((from) => [from, id] as const),
).sort(([a], [b]) => b.length - a.length);

export function renamedRoute(raw: string): string | null {
  for (const [from, to] of LEGACY_ROUTES) {
    if (raw === from || raw.startsWith(from + '/') || raw.startsWith(from + '?')) {
      return to + raw.slice(from.length);
    }
  }
  return null;
}
