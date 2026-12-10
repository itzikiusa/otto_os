// Argo CD for the rest of the CI/CD page (DESIGN §8 "Jenkins ↔ Argo CD", §9
// "What is shown"): find an application by name across the Argo CD
// connections, read what it runs ("Live": sync, health, revision, images,
// version) and open it on the page. One application list per connection is
// read and kept for 30 s, so a table of environments costs one request per
// connection, not one per row. Reads only; nothing here starts on its own.
import { argocdApi } from '../../../lib/api/argocd';
import type { ArgoCdApp, ArgoCdConnection } from '../../../lib/api/types';
import { badgeTone, type BadgeTone } from '../../../lib/status';
import { appVersion, healthTone } from './argoModel';
import { argoOpen } from './argoOpen.svelte';

export interface ArgoLive {
  connection: Pick<ArgoCdConnection, 'id' | 'name' | 'environment'>;
  app: ArgoCdApp;
  /** What it runs: the first image's tag, else the short synced revision. */
  version: string;
}

const TTL_MS = 30_000;
let cache: { at: number; value: Promise<{ connection: ArgoCdConnection; apps: ArgoCdApp[] }[]> } | null = null;

/** Every connection's applications (a connection that fails to answer is left out). */
function allApps(): Promise<{ connection: ArgoCdConnection; apps: ArgoCdApp[] }[]> {
  if (cache && Date.now() - cache.at < TTL_MS) return cache.value;
  const value = argocdApi
    .listConnections()
    .then((conns) => Promise.all(conns.map((connection) => argocdApi.apps(connection.id).then((apps) => ({ connection, apps }), () => null))))
    .then((rows) => rows.filter((r) => r !== null));
  cache = { at: Date.now(), value };
  value.catch(() => (cache = null));
  return value;
}

/** Forget the kept lists (after an action, or in tests). */
export function forgetArgoLinks(): void {
  cache = null;
}

/** The applications named in `names`, by name (`connectionId` narrows to one connection). */
export async function argoLiveFor(names: readonly string[], connectionId?: string): Promise<Map<string, ArgoLive>> {
  const want = new Set(names);
  const out = new Map<string, ArgoLive>();
  for (const { connection, apps } of await allApps()) {
    if (connectionId && connection.id !== connectionId) continue;
    for (const app of apps) {
      if (want.has(app.name) && !out.has(app.name)) out.set(app.name, { connection, app, version: appVersion(app) });
    }
  }
  return out;
}

/** An Environments row as this file reads it (jenv's `JenkinsEnvRow`). */
export interface EnvRowLike {
  argocd_app?: string;
  /** The version git says the environment should run. */
  version?: string;
  /** The head commit of the environment's branch in the deploy repository. */
  commit?: { sha?: string };
}

/** The Live cell of one environment: git against the cluster (DESIGN §9).
 *  Out of sync, or synced to another commit than the branch head, is "Git is
 *  ahead · not synced"; else Synced with the health when it is not Healthy. */
export function liveState(row: EnvRowLike, live: ArgoLive | undefined): { label: string; tone: BadgeTone } | null {
  if (!row.argocd_app || !live) return null;
  const { app } = live;
  const head = row.commit?.sha?.toLowerCase();
  const rev = app.revision?.toLowerCase();
  const behind = !!head && !!rev && /^[0-9a-f]{7,40}$/.test(rev) && !head.startsWith(rev) && !rev.startsWith(head);
  if (app.sync === 'OutOfSync' || behind) return { label: 'Git is ahead · not synced', tone: 'warn' };
  if (row.version && live.version && row.version !== live.version) return { label: `Runs ${live.version}`, tone: 'warn' };
  if (app.health !== 'Healthy') return { label: `${app.sync} · ${app.health}`, tone: badgeTone(healthTone(app.health)) };
  return { label: app.sync, tone: app.sync === 'Synced' ? 'ok' : 'neutral' };
}

/** The Environments tab's `live` prop: read once for the rows' applications,
 *  then answer per row without a request. Pass the result as `live={…}`. */
export async function argoEnvLive(rows: readonly EnvRowLike[], connectionId?: string): Promise<(row: EnvRowLike) => { label: string; tone: BadgeTone } | null> {
  const names = rows.flatMap((r) => (r.argocd_app ? [r.argocd_app] : []));
  const lives = names.length ? await argoLiveFor(names, connectionId) : new Map<string, ArgoLive>();
  return (row) => liveState(row, row.argocd_app ? lives.get(row.argocd_app) : undefined);
}

/** One application by name, or null. */
export async function findArgoApp(name: string, connectionId?: string): Promise<ArgoLive | null> {
  return (await argoLiveFor([name], connectionId)).get(name) ?? null;
}

/** "Open in Argo CD": the application on the CI/CD page. Resolves false when
 *  no connection has an application of that name. */
export async function openInArgoCd(name: string, connectionId?: string): Promise<boolean> {
  const hit = await findArgoApp(name, connectionId);
  if (!hit) return false;
  argoOpen.open({ connection: hit.connection.id, app: hit.app.name, ns: hit.app.app_namespace });
  return true;
}
