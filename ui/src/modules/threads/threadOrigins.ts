// Where a thread came from, for the Threads sidebar: the person's own threads
// (and a personal agent's CHAT, grouped under the agent's name) fill the
// projects and History; a personal agent's routine RUNS fold into one
// "Agent runs" group (a 15-minute routine starts ~96 a day); threads another
// module started for itself (a pull request's agent, a connection's
// diagnosis, a DB assist…) fold into their own group, and so do the threads of
// a Factory run ("Factory runs", its lead with its agents under it): Factory is
// where a run is followed. Pure — unit-tested in
// unit/threadsOrigins.test.ts.
import type { Session } from '../../lib/api/types';
import { isFlowRootSession } from '../../lib/factoryRuns.ts';
import { BACKGROUND_SOURCES, delegatedParentId } from '../../lib/stores/sessionBuckets';
import { byStart } from './threadFamilies';

/** `meta.source` of threads embedded in another module (lib/runtimeThreadPort.ts):
 *  they belong to that module, not the Threads list. Together with
 *  BACKGROUND_SOURCES (background-spawned helpers the sidebars never list
 *  flat — `db_assist`, `review`, …) they are the "helper" threads. */
export const EMBEDDED_THREAD_SOURCES: ReadonlySet<string> = new Set(['pr-agent', 'connection-diagnose']);

/** The group title of a helper source. */
const HELPER_LABELS: Readonly<Record<string, string>> = {
  'pr-agent': 'Pull requests',
  review: 'Pull requests',
  'pr-draft': 'Pull requests',
  'connection-diagnose': 'Connections',
  db_assist: 'Connections',
};

export type ThreadOrigin = 'main' | 'run' | 'helper' | 'factory';

const sourceOf = (s: Session): string | null => {
  const v = s.meta?.source;
  return typeof v === 'string' && v !== '' ? v : null;
};

/** A run's agents group under its lead thread. Other sessions can use the root link as a fallback. */
export function threadParentId(s: (Session & { parent_id?: string | null }) | null | undefined): string | null {
  if (!s) return null;
  const root = typeof s.meta?.root_session_id === 'string' ? s.meta.root_session_id.trim() : '';
  if (s.meta?.source === 'thread_flow' && root && root !== s.id) return root;
  const parent = delegatedParentId(s) ?? s.parent_id ?? root;
  return parent && parent !== s.id ? parent : null;
}

/** The focused thread's parents stay open so the selected row is visible. */
export function threadAncestors(id: string | null, lookup: (id: string) => Session | undefined): Set<string> {
  const out = new Set<string>();
  for (let parent = id ? threadParentId(lookup(id)) : null; parent && !out.has(parent); parent = threadParentId(lookup(parent))) {
    out.add(parent);
  }
  return out;
}

export function threadOrigin(s: Session): ThreadOrigin {
  const src = sourceOf(s);
  // The engine stamps `read_only` on the lead thread it opens; a thread the
  // person started a flow in keeps its own meta and stays their thread.
  if (src === 'thread_flow' || (isFlowRootSession(s) && typeof s.meta?.read_only === 'boolean')) return 'factory';
  if (src && (EMBEDDED_THREAD_SOURCES.has(src) || BACKGROUND_SOURCES.has(src))) return 'helper';
  // A personal agent's thread that is not its chat: a routine / manual /
  // proactive run, or work another agent delegated to it.
  if (src === 'personal_agent' && s.meta?.personal_agent_chat !== true) return 'run';
  return 'main';
}

export interface OriginGroup {
  key: string;
  label: string;
  /** Newest started first: activity moves none of them. */
  items: Session[];
  /** Its threads nest (a run's agents under its lead) and it counts the top ones. */
  nested?: boolean;
}

/** The helper groups' order, so none jumps when its thread is the latest to act. */
const HELPER_ORDER = ['Pull requests', 'Connections', 'Helpers'];

/** The folded groups for the non-main threads of `list`: "Factory runs", then
 *  "Agent runs", then one group per helper label. Empty groups are left out. */
export function originGroups(list: readonly Session[]): OriginGroup[] {
  const runs: Session[] = [];
  const factory: Session[] = [];
  const helpers = new Map<string, Session[]>();
  const seen = new Set<string>();
  for (const s of list) {
    if (seen.has(s.id)) continue;
    seen.add(s.id);
    const o = threadOrigin(s);
    if (o === 'run') runs.push(s);
    else if (o === 'factory') factory.push(s);
    else if (o === 'helper') {
      const label = HELPER_LABELS[sourceOf(s) ?? ''] ?? 'Helpers';
      let bucket = helpers.get(label);
      if (!bucket) { bucket = []; helpers.set(label, bucket); }
      bucket.push(s);
    }
  }
  const out: OriginGroup[] = [];
  if (factory.length) out.push({ key: 'factory-runs', label: 'Factory runs', items: factory.sort(byStart), nested: true });
  if (runs.length) out.push({ key: 'agent-runs', label: 'Agent runs', items: runs.sort(byStart) });
  for (const label of HELPER_ORDER) {
    const items = helpers.get(label);
    if (items) out.push({ key: `helpers-${label.toLowerCase().replace(/\s+/g, '-')}`, label, items: items.sort(byStart) });
  }
  return out;
}

export function flowPresetName(s: Pick<Session, 'meta'>): string | undefined {
  const name = s.meta?.flow_preset;
  return typeof name === 'string' ? name.trim() || undefined : undefined;
}
