// The catalogue of Home boxes. Each kind is a self-contained live tile (its
// own data fetch + refresh cadence) rendered by HomeBox → boxes/<Kind>Box.svelte.
// A kind is offered in the "Add box" picker only when the user can VIEW the
// feature behind it — the same RBAC gate the module itself sits behind.

import type { IconName } from '../components/Icon.svelte';
import type { Feature } from '../api/types';

export type HomeBoxKind =
  | 'sessions'
  | 'db-dashboard'
  | 'k8s'
  | 'insights'
  | 'usage'
  | 'pr-queue'
  | 'automations'
  | 'status-pages';

export interface HomeBoxKindDef {
  kind: HomeBoxKind;
  label: string;
  /** One line for the picker. */
  blurb: string;
  /** Icon name (see Icon.svelte). */
  icon: IconName;
  /** RBAC gate (checked at 'view'). */
  feature: Feature;
  /** Default footprint on the 12-column grid. */
  w: number;
  h: number;
  /** Module route the box's "open" affordance jumps to. */
  route: string;
}

export const HOME_KINDS: HomeBoxKindDef[] = [
  {
    kind: 'sessions',
    label: 'Agents',
    blurb: 'Live agent sessions — who is working, idle, or waiting on you.',
    icon: 'terminal',
    feature: 'agents',
    w: 4,
    h: 4,
    route: 'agents',
  },
  {
    kind: 'db-dashboard',
    label: 'DB dashboard',
    blurb: 'Any Database Explorer dashboard, live, with its own refresh cadence.',
    icon: 'db',
    feature: 'database',
    w: 12,
    h: 5,
    route: 'connections',
  },
  {
    kind: 'k8s',
    label: 'Kubernetes',
    blurb: 'Cluster health at a glance: pods, restarts, memory, rps, errors.',
    icon: 'helm',
    feature: 'kubernetes',
    w: 6,
    h: 4,
    route: 'kubernetes',
  },
  {
    kind: 'insights',
    label: 'Insights',
    blurb: 'The latest daily / weekly / monthly report summaries.',
    icon: 'gauge',
    feature: 'insights',
    w: 6,
    h: 4,
    route: 'insights',
  },
  {
    kind: 'usage',
    label: 'Usage',
    blurb: 'Spend, tokens and events per provider for the last N days.',
    icon: 'chart',
    feature: 'usage',
    w: 6,
    h: 4,
    route: 'usage',
  },
  {
    kind: 'pr-queue',
    label: 'PR review queue',
    blurb: 'Open pull requests and active AI reviews across your repos.',
    icon: 'branch',
    feature: 'git',
    w: 6,
    h: 4,
    route: 'git',
  },
  {
    kind: 'automations',
    label: 'Workflows',
    blurb: 'Active workflow and goal runs, and the workspace’s workflows.',
    icon: 'split',
    feature: 'workflows',
    w: 6,
    h: 4,
    route: 'workflows',
  },
  {
    kind: 'status-pages',
    label: 'Status pages',
    blurb: 'A page or HTML file you or an agent pinned, always up to date.',
    icon: 'layout',
    feature: 'browser',
    w: 6,
    h: 6,
    route: 'browser',
  },
];

export function kindDef(kind: HomeBoxKind): HomeBoxKindDef {
  return HOME_KINDS.find((k) => k.kind === kind) ?? HOME_KINDS[0];
}

export function isHomeKind(s: unknown): s is HomeBoxKind {
  return typeof s === 'string' && HOME_KINDS.some((k) => k.kind === s);
}
