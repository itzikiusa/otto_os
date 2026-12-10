// Argo CD for the rest of the CI/CD page (DESIGN §8 "Jenkins ↔ Argo CD", §9
// "What is shown"): find an application by name across the Argo CD
// connections, read what it runs ("Live": sync, health, revision, images,
// version) and open it on the page. One application list per connection is
// read and kept for 30 s, so a table of environments costs one request per
// connection, not one per row. Reads only; nothing here starts on its own.
import { argocdApi } from '../../../lib/api/argocd';
import type { ArgoCdApp, ArgoCdConnection } from '../../../lib/api/types';
import { appVersion } from './argoModel';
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
