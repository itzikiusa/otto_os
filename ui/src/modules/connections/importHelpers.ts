// Pure helpers for ConnectionImportDialog: O(M) profile indexing, endpoint
// diff previews for updates, selection summary across filtered views, and
// row-level result reconciliation for partial import failures.

import type {
  BrokerCluster,
  Connection,
  ConnectionSection,
  Environment,
  ImportConnectionKind,
  ImportCreateItem,
  ImportCreateResult,
  ParsedConnection,
} from '../../lib/api/types';
import { hostOf, sectionPath } from './connectionRows.ts';
import { PROD_NAME_RE } from './connection-warnings.ts';

export type ImportRowAction = 'create' | 'update' | 'skip';

/** Minimal saved profile shape shared across DB/SSH connections and Kafka clusters. */
export interface ImportTargetProfile {
  id: string;
  name: string;
  kind: ImportConnectionKind;
  params: Record<string, unknown>;
  environment: Environment;
  section_id: string | null;
}

/** Adapt a saved Kafka BrokerCluster into the unified ImportTargetProfile shape. */
export function brokerClusterToTarget(c: BrokerCluster): ImportTargetProfile {
  const params: Record<string, unknown> = {
    bootstrap_servers: c.bootstrap_servers,
    security_protocol: c.security_protocol,
    tls_skip_verify: c.tls_skip_verify,
  };
  if (c.sasl_mechanism) params.sasl_mechanism = c.sasl_mechanism;
  if (c.sasl_username) params.sasl_username = c.sasl_username;
  if (c.schema_registry_url) params.schema_registry_url = c.schema_registry_url;
  if (c.schema_registry_username) params.schema_registry_username = c.schema_registry_username;
  if (c.metrics_url) params.metrics_url = c.metrics_url;
  if (c.color) params.color = c.color;
  if (c.ssh) params.ssh = c.ssh;
  return {
    id: c.id,
    name: c.name,
    kind: 'kafka',
    params,
    environment: c.environment,
    section_id: c.section_id ?? null,
  };
}

export interface ImportRowOutcome {
  status: 'created' | 'updated' | 'skipped' | 'failed';
  error?: string;
  /** The saved DB/SSH connection profile, for created and updated rows. */
  conn?: Connection;
  /** The saved Kafka cluster profile, for created and updated Kafka rows. */
  cluster?: BrokerCluster;
}

export interface SavedConnectionIndex {
  byId: Map<string, ImportTargetProfile>;
  byKind: Map<ImportConnectionKind, ImportTargetProfile[]>;
  byKindAndName: Map<string, ImportTargetProfile[]>;
}

/** Index saved profiles once in O(M) by ID, kind, and (kind, name). */
export function buildSavedConnectionIndex(saved: readonly ImportTargetProfile[]): SavedConnectionIndex {
  const byId = new Map<string, ImportTargetProfile>();
  const byKind = new Map<ImportConnectionKind, ImportTargetProfile[]>();
  const byKindAndName = new Map<string, ImportTargetProfile[]>();
  for (const conn of saved) {
    byId.set(conn.id, conn);
    const list = byKind.get(conn.kind);
    if (list) list.push(conn);
    else byKind.set(conn.kind, [conn]);
    const key = `${conn.kind}\0${conn.name}`;
    const byName = byKindAndName.get(key);
    if (byName) byName.push(conn);
    else byKindAndName.set(key, [conn]);
  }
  return { byId, byKind, byKindAndName };
}

/** Auto-match an imported row to a unique saved profile of the same kind & name. */
export function matchUniqueTarget(index: SavedConnectionIndex, c: ParsedConnection): string {
  if (!c.kind) return '';
  const hits = index.byKindAndName.get(`${c.kind}\0${c.name}`);
  return hits?.length === 1 ? hits[0].id : '';
}

/** One-line endpoint summary for a parsed connection's params. */
export function summarizeParsedConnection(c: ParsedConnection): string {
  return summarizeParams(c.kind ?? null, c.params);
}

/** One-line endpoint summary for a saved profile or merged params. */
export function summarizeParams(kind: ImportConnectionKind | null, raw: Record<string, unknown> | undefined): string {
  const p = raw ?? {};
  if (kind === 'mongodb') return String(p.conn_string ?? '');
  if (kind === 'custom') return String(p.command_template ?? '');
  const ssh = (p.ssh ?? null) as Record<string, unknown> | null;
  const via = ssh?.host ? String(ssh.host) : '';
  if (kind === 'kafka') {
    const brokers = p.bootstrap_servers !== undefined && p.bootstrap_servers !== '' ? String(p.bootstrap_servers) : '';
    const user = p.sasl_username !== undefined && p.sasl_username !== '' ? `${p.sasl_username}@` : '';
    const base = brokers ? `${user}${brokers}` : '';
    return via && base ? `${via} → ${base}` : base || via;
  }
  const host = p.host !== undefined && p.host !== '' ? String(p.host) : '';
  if (!host && !via) return '';
  const port = p.port !== undefined && p.port !== '' ? `:${p.port}` : '';
  const dbVal = p.db !== undefined && p.db !== '' ? p.db : p.database;
  const db = dbVal !== undefined && dbVal !== '' ? ` / ${dbVal}` : '';
  const user = p.user !== undefined && p.user !== '' ? `${p.user}@` : '';
  const base = host ? `${user}${host}${port}${db}` : '';
  return via && base ? `${via} → ${base}` : base || via;
}

/** The environment an imported row starts with: Production when its name or endpoint reads as prod, else Dev. */
export function defaultImportEnvironment(c: ParsedConnection): Environment {
  if (c.environment) return c.environment;
  const p = (c.params ?? {}) as Record<string, unknown>;
  return PROD_NAME_RE.test(
    `${c.name} ${String(p.host ?? '')} ${String(p.conn_string ?? '')} ${String(p.bootstrap_servers ?? '')}`,
  )
    ? 'prod'
    : 'dev';
}

export function formatEnvLabel(env: Connection['environment']): string {
  if (env === 'prod') return 'Production';
  if (env === 'staging') return 'Staging';
  return 'Dev';
}

export interface EndpointChangePreview {
  targetName: string;
  environment: Connection['environment'];
  envLabel: string;
  currentHost: string;
  currentEndpoint: string;
  nextEndpoint: string;
  endpointChanged: boolean;
  currentSection: string;
  nextSection: string;
  sectionChanged: boolean;
}

/** Preview what updating `target` with `imported` will change (mirrors backend merge). */
export function describeEndpointChange(
  target: ImportTargetProfile,
  imported: ParsedConnection,
  targetSectionId: string,
  sectionPaths: ReadonlyMap<string, string>,
  sections: readonly ConnectionSection[],
): EndpointChangePreview {
  const mergedParams = { ...(target.params ?? {}), ...(imported.params ?? {}) };
  const targetHost = target.kind === 'kafka' ? String(target.params.bootstrap_servers ?? '') : hostOf(target as Connection);
  const currentEndpoint = summarizeParams(target.kind, target.params) || targetHost || '(no endpoint)';
  const nextEndpoint = summarizeParams(target.kind, mergedParams) || '(no endpoint)';
  const currentSection = target.section_id
    ? (sectionPaths.get(target.section_id) ?? (sectionPath(sections, target.section_id) || 'Ungrouped'))
    : 'Ungrouped';
  const nextSection = targetSectionId
    ? (sectionPaths.get(targetSectionId) ?? (sectionPath(sections, targetSectionId) || 'Ungrouped'))
    : currentSection;
  return {
    targetName: target.name,
    environment: target.environment,
    envLabel: formatEnvLabel(target.environment),
    currentHost: targetHost,
    currentEndpoint,
    nextEndpoint,
    endpointChanged: currentEndpoint !== nextEndpoint,
    currentSection,
    nextSection,
    sectionChanged: currentSection !== nextSection,
  };
}

export interface SelectionSummary {
  selectableCount: number;
  selectedCount: number;
  visibleSelectableCount: number;
  visibleSelectedCount: number;
  hiddenSelectedCount: number;
  allVisibleSelected: boolean;
}

/** Compute selected / visible / hidden counts across a filtered preview. */
export function computeSelectionSummary(
  rows: readonly ParsedConnection[],
  keep: readonly boolean[],
  visibleIndices: readonly number[],
): SelectionSummary {
  let selectableCount = 0;
  let selectedCount = 0;
  for (let i = 0; i < rows.length; i++) {
    if (!rows[i]?.supported) continue;
    selectableCount++;
    if (keep[i]) selectedCount++;
  }
  let visibleSelectableCount = 0;
  let visibleSelectedCount = 0;
  for (const idx of visibleIndices) {
    if (!rows[idx]?.supported) continue;
    visibleSelectableCount++;
    if (keep[idx]) visibleSelectedCount++;
  }
  return {
    selectableCount,
    selectedCount,
    visibleSelectableCount,
    visibleSelectedCount,
    hiddenSelectedCount: Math.max(0, selectedCount - visibleSelectedCount),
    allVisibleSelected: visibleSelectableCount > 0 && visibleSelectedCount === visibleSelectableCount,
  };
}

/** True when a row will arrive without a password it needs (none in the source, or the person chose not to save it). */
export function stillNeedsPassword(c: ParsedConnection, savePasswords: boolean): boolean {
  return c.needs_password || ((!!c.saved_password || !!c.saved_sr_password) && !savePasswords);
}

/** The create/update item for one preview row. An update keeps the target's
 *  name (so pointing a row at "orders-prod" never renames it); a saved
 *  password travels only on create, and only when the person keeps it. */
export function buildImportItem(
  c: ParsedConnection & { kind: ImportConnectionKind },
  action: 'create' | 'update',
  o: { target?: ImportTargetProfile; environment: Environment; savePassword: boolean; sectionId?: string },
): ImportCreateItem {
  const item: ImportCreateItem = { name: c.name, kind: c.kind, params: c.params, action };
  if (action === 'update' && o.target) {
    item.name = o.target.name;
    item.target_id = o.target.id;
  } else {
    item.environment = o.environment;
    if (c.read_only != null) item.read_only = c.read_only;
    if (o.savePassword && c.saved_password) item.saved_password = c.saved_password;
    if (o.savePassword && c.saved_sr_password) item.saved_sr_password = c.saved_sr_password;
  }
  if (o.sectionId) item.section_id = o.sectionId;
  return item;
}

/** Walk a source folder path ("Prod/EU") down from `rootId` through the saved
 *  sections: the deepest section that exists and the names still to create. */
export function resolveFolder(
  sections: readonly ConnectionSection[],
  rootId: string | null,
  path: string,
): { id: string | null; missing: string[] } {
  const names = path.split('/').map((s) => s.trim()).filter(Boolean);
  let id = rootId;
  for (let i = 0; i < names.length; i++) {
    const hit = sections.find((s) => (s.parent_id ?? null) === id && s.name === names[i]);
    if (!hit) return { id, missing: names.slice(i) };
    id = hit.id;
  }
  return { id, missing: [] };
}

/** Section ids for source folder paths under `rootId`, creating the missing
 *  sections in order through `create`. Empty paths are ignored. */
export async function folderSections(
  paths: Iterable<string>,
  sections: readonly ConnectionSection[],
  rootId: string | null,
  create: (name: string, parentId: string | null) => Promise<ConnectionSection>,
): Promise<Map<string, string>> {
  const out = new Map<string, string>();
  const known = [...sections];
  for (const path of new Set(paths)) {
    let { id, missing } = resolveFolder(known, rootId, path);
    for (const name of missing) {
      const sec = await create(name, id);
      known.push(sec);
      id = sec.id;
    }
    if (id && path) out.set(path, id);
  }
  return out;
}

/** Map a batch `ImportCreateResult` back onto the submitted preview row indices.
 *  Updates match their target id (an update keeps the target's name). */
export function reconcileImportResults(
  rows: readonly ParsedConnection[],
  submittedIndices: readonly number[],
  actions: readonly ImportRowAction[],
  res: ImportCreateResult,
  targets: readonly string[] = [],
): Map<number, ImportRowOutcome> {
  const outcomes = new Map<number, ImportRowOutcome>();
  const createdPool = [...res.created];
  const updatedPool = [...res.updated];
  const createdClustersPool = [...(res.created_clusters ?? [])];
  const updatedClustersPool = [...(res.updated_clusters ?? [])];
  const skippedPool = [...res.skipped];
  const failedPool = [...res.failed];

  const takeConn = (pool: Connection[], row: ParsedConnection): Connection | undefined => {
    let idx = pool.findIndex((c) => c.name === row.name && c.kind === row.kind);
    if (idx < 0) idx = pool.findIndex((c) => c.name === row.name);
    if (idx < 0) return undefined;
    return pool.splice(idx, 1)[0];
  };
  const takeCluster = (pool: BrokerCluster[], row: ParsedConnection): BrokerCluster | undefined => {
    const idx = pool.findIndex((c) => c.name === row.name);
    if (idx < 0) return undefined;
    return pool.splice(idx, 1)[0];
  };
  const takeFailure = (name: string) => {
    const idx = failedPool.findIndex((f) => f.name === name);
    return idx >= 0 ? failedPool.splice(idx, 1)[0] : undefined;
  };

  for (const rowIdx of submittedIndices) {
    const row = rows[rowIdx];
    if (!row) continue;
    const act = actions[rowIdx] ?? 'create';
    if (act === 'skip') {
      const sIdx = skippedPool.indexOf(row.name);
      if (sIdx >= 0) skippedPool.splice(sIdx, 1);
      outcomes.set(rowIdx, { status: 'skipped' });
      continue;
    }
    if (row.kind === 'kafka') {
      if (act === 'update') {
        const byId = updatedClustersPool.findIndex((c) => c.id === targets[rowIdx]);
        const cluster =
          byId >= 0 ? updatedClustersPool.splice(byId, 1)[0] : takeCluster(updatedClustersPool, row);
        if (cluster) {
          outcomes.set(rowIdx, { status: 'updated', cluster });
          continue;
        }
      } else {
        const cluster = takeCluster(createdClustersPool, row);
        if (cluster) {
          outcomes.set(rowIdx, { status: 'created', cluster });
          continue;
        }
      }
    } else if (act === 'update') {
      const byId = updatedPool.findIndex((c) => c.id === targets[rowIdx]);
      const conn = byId >= 0 ? updatedPool.splice(byId, 1)[0] : takeConn(updatedPool, row);
      if (conn) {
        outcomes.set(rowIdx, { status: 'updated', conn });
        continue;
      }
    } else {
      const conn = takeConn(createdPool, row);
      if (conn) {
        outcomes.set(rowIdx, { status: 'created', conn });
        continue;
      }
    }
    const fail = takeFailure(row.name);
    if (fail) {
      outcomes.set(rowIdx, { status: 'failed', error: fail.error });
    } else if (failedPool.length > 0) {
      const fallback = failedPool.shift()!;
      outcomes.set(rowIdx, { status: 'failed', error: fallback.error });
    }
  }
  return outcomes;
}
