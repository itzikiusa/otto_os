// Message Brokers (Kafka) store: cluster list + selection. Tab components fetch
// their own per-cluster data (topics, groups, metrics) on demand.

import { api } from '../api/client';
import type { BrokerCluster, ConnectionSection, Id, UpsertClusterReq } from '../api/types';
import { ws } from './workspace.svelte';
import { loadErrorText } from '../loadError';
import { latestOnly } from '../latest';
import { syncResource } from '../resourceSync';

/** The per-cluster views, in tab order. Lives in lib/ (not the brokers
 *  module) because the agent UI commands (lib/uiCommands/brokers.ts) address
 *  these tabs too, and lib/ never imports from modules/. */
export const CLUSTER_VIEW_IDS = ['overview', 'topics', 'groups', 'schema', 'replay', 'alerts'] as const;
export type ClusterView = (typeof CLUSTER_VIEW_IDS)[number];

class BrokersStore {
  clusters: BrokerCluster[] = $state.raw([]);
  /** User-defined sidebar sections (folders), a nestable tree via parent_id.
   *  Shared with Connections + the DB Explorer — the ONE global connection-section
   *  tree; clusters carry `section_id` into it (see the unified Connections hub). */
  sections: ConnectionSection[] = $state.raw([]);
  selectedId: Id | null = $state(null);
  /** Clusters opened as tabs (Workbench-style), in tab order. */
  openIds: Id[] = $state.raw([]);
  loading = $state(false);
  /** The open cluster was deleted on another client (calm inline notice). */
  goneNotice = $state(false);
  /** Cause of the last failed cluster-list load (null = ok); rendered inline with Retry. */
  loadError: string | null = $state(null);

  private clusterById: Map<Id, BrokerCluster> = $derived(
    new Map(this.clusters.map((c) => [c.id, c])),
  );

  selected: BrokerCluster | null = $derived(
    this.selectedId ? (this.clusterById.get(this.selectedId) ?? null) : null,
  );

  /** The open clusters resolved to objects, in tab order. */
  openClusters: BrokerCluster[] = $derived.by(() => {
    const out: BrokerCluster[] = [];
    for (const id of this.openIds) {
      const c = this.clusterById.get(id);
      if (c) out.push(c);
    }
    return out;
  });

  /** The workspace the lists above belong to, and the latest-load guard: a
   *  switch A→B must never let A's slower response land under B — Test,
   *  Remove and Move act on these ids by id alone (`/brokers/clusters/{id}`). */
  private loadedWs: Id | null = null;
  private loadedAt = 0;
  private sectionsLoadedWs: Id | null = null;
  private loadGen = latestOnly();
  /** Coalesce concurrent `/connection-sections` fetches per workspace so
   *  clusters + sections run in parallel without duplicating section GETs on supersede. */
  private sectionsInFlight = new Map<Id, Promise<ConnectionSection[]>>();
  /** Last active sub-tab per cluster id so leaving and returning to Connections
   *  or Message Brokers restores the exact cluster tab instead of Overview. */
  private clusterTabs = new Map<Id, ClusterView>();

  tabFor(id: Id): ClusterView {
    return this.clusterTabs.get(id) ?? 'overview';
  }

  setTab(id: Id, view: ClusterView): void {
    this.clusterTabs.set(id, view);
  }

  /** Load unless this workspace's clusters (and sections, when requested) are
   *  already warm within 30 s. */
  ensure(wsId: Id, { withSections = false }: { withSections?: boolean } = {}): Promise<void> {
    const fresh = this.loadedWs === wsId && !this.loadError && Date.now() - this.loadedAt < 30_000;
    if (fresh && (!withSections || this.sectionsLoadedWs === wsId)) return Promise.resolve();
    if (fresh && withSections) {
      return this.loadSectionsFor(wsId).then((sections) => {
        if (this.loadedWs === wsId) {
          this.sections = sections;
          this.sectionsLoadedWs = wsId;
        }
      });
    }
    return this.load(wsId, { withSections });
  }

  private loadSectionsFor(wsId: Id): Promise<ConnectionSection[]> {
    const inflight = this.sectionsInFlight.get(wsId);
    if (inflight) return inflight;
    const p = (async (): Promise<ConnectionSection[]> => {
      if (typeof window !== 'undefined') {
        try {
          const mod = await import('./connectionList.svelte');
          if (mod.connectionList?.loaded && !mod.connectionList.error && mod.connectionList.sections.length > 0) {
            return mod.connectionList.sections;
          }
        } catch {
          /* fall back to direct GET */
        }
      }
      try {
        return await api.get<ConnectionSection[]>(`/workspaces/${encodeURIComponent(wsId)}/connection-sections`);
      } catch {
        return [];
      }
    })().finally(() => {
      if (this.sectionsInFlight.get(wsId) === p) this.sectionsInFlight.delete(wsId);
    });
    this.sectionsInFlight.set(wsId, p);
    return p;
  }

  /** `withSections: false` — the caller reads the section tree from the
   *  shared connection list (lib/stores/connectionList.svelte.ts) instead. */
  async load(wsId: Id, { withSections = true }: { withSections?: boolean } = {}): Promise<void> {
    if (this.loadedWs !== wsId) {
      const switched = this.loadedWs !== null;
      // Entering another workspace: drop the previous one's clusters, tabs and
      // sections so a failed load can't leave them listed under this one.
      this.clusters = [];
      this.sections = [];
      this.openIds = [];
      this.selectedId = null;
      if (switched) this.clusterTabs.clear();
      this.loadError = null;
      this.loadedWs = wsId;
    }
    const t = this.loadGen.begin();
    const current = () => t.current && wsId === ws.currentId;
    this.loading = true;
    // Kick off clusters and sections in parallel (sections coalesced per workspace)
    // instead of serializing sections behind clusters.
    const clustersP = api.get<BrokerCluster[]>(`/workspaces/${encodeURIComponent(wsId)}/brokers/clusters`);
    const sectionsP = withSections ? this.loadSectionsFor(wsId) : null;
    try {
      const clusters = await clustersP;
      if (!current()) return;
      this.clusters = clusters;
      this.loadError = null;
      this.loadedAt = Date.now();
      // Prune tabs/selection for clusters that no longer exist.
      const exists = (id: Id) => clusters.some((c) => c.id === id);
      this.openIds = this.openIds.filter(exists);
      if (this.selectedId && !exists(this.selectedId)) this.selectedId = null;
    } catch (e) {
      // Inline (LoadState + Retry), never a toast — and this workspace's previous list stays.
      if (current()) this.loadError = loadErrorText(e);
    } finally {
      // A superseded load must not clear the spinner of the load that replaced it.
      if (current()) this.loading = false;
    }
    if (!current() || !sectionsP) return;
    const sections = await sectionsP;
    if (current()) {
      this.sections = sections;
      this.sectionsLoadedWs = wsId;
    }
  }

  // ---- sections (sidebar grouping) ----------------------------------------
  // The section tree is the shared connection-section tree; these mirror the
  // request/response shapes the Connections page uses for the same endpoints.

  async createSection(parentId: Id | null, name: string): Promise<void> {
    if (!ws.currentId) return;
    const sec = await api.post<ConnectionSection>(
      `/workspaces/${encodeURIComponent(ws.currentId)}/connection-sections`,
      { name, parent_id: parentId },
    );
    this.sections = [...this.sections, sec];
  }

  async renameSection(id: Id, name: string): Promise<void> {
    const updated = await api.patch<ConnectionSection>(`/connection-sections/${encodeURIComponent(id)}`, {
      name,
    });
    this.sections = this.sections.map((s) => (s.id === id ? updated : s));
  }

  async deleteSection(id: Id): Promise<void> {
    await api.del(`/connection-sections/${encodeURIComponent(id)}`);
    // Drop the section + descendants locally; ungroup their clusters.
    const removed = new Set<Id>();
    const collect = (sid: Id) => {
      removed.add(sid);
      for (const s of this.sections) if (s.parent_id === sid) collect(s.id);
    };
    collect(id);
    this.sections = this.sections.filter((s) => !removed.has(s.id));
    this.clusters = this.clusters.map((c) =>
      c.section_id && removed.has(c.section_id) ? { ...c, section_id: null } : c,
    );
  }

  async reparentSection(id: Id, parentId: Id | null): Promise<void> {
    const updated = await api.post<ConnectionSection>(`/connection-sections/${encodeURIComponent(id)}/move`, {
      parent_id: parentId,
    });
    this.sections = this.sections.map((s) => (s.id === id ? updated : s));
  }

  /** File a cluster into a section (null = ungrouped). Sends the full non-secret
   *  state (+ section_id); omitted passwords/ssh are kept by PATCH semantics. */
  async moveCluster(id: Id, sectionId: Id | null): Promise<void> {
    const c = this.clusters.find((x) => x.id === id);
    if (!c || (c.section_id ?? null) === sectionId) return;
    const saved = await api.patch<BrokerCluster>(`/brokers/clusters/${encodeURIComponent(id)}`, {
      name: c.name,
      bootstrap_servers: c.bootstrap_servers,
      security_protocol: c.security_protocol,
      sasl_mechanism: c.sasl_mechanism,
      sasl_username: c.sasl_username,
      tls_skip_verify: c.tls_skip_verify,
      schema_registry_url: c.schema_registry_url,
      schema_registry_username: c.schema_registry_username,
      metrics_url: c.metrics_url,
      color: c.color,
      environment: c.environment,
      read_only: c.read_only,
      section_id: sectionId,
    } as UpsertClusterReq);
    this.clusters = this.clusters.map((x) => (x.id === id ? saved : x));
  }

  /** Re-read the list a cluster change elsewhere made stale — only when
   *  this workspace's list was loaded (sections come from connectionList). */
  reloadIfLoaded(): Promise<void> | undefined {
    const wsId = ws.currentId;
    return wsId && this.loadedWs === wsId ? this.load(wsId, { withSections: false }) : undefined;
  }

  async refresh(): Promise<void> {
    if (ws.currentId) await this.load(ws.currentId);
  }

  /** Open a cluster as a tab (if not already) and make it active. */
  select(id: Id): void {
    if (!this.openIds.includes(id)) this.openIds = [...this.openIds, id];
    this.selectedId = id;
  }

  /** Close a cluster tab; activate a neighbour if it was the active one. */
  close(id: Id): void {
    const idx = this.openIds.indexOf(id);
    this.openIds = this.openIds.filter((x) => x !== id);
    if (this.selectedId === id) {
      this.selectedId = this.openIds[Math.min(idx, this.openIds.length - 1)] ?? null;
    }
  }

  async create(req: UpsertClusterReq): Promise<BrokerCluster | null> {
    if (!ws.currentId) return null;
    const cluster = await api.post<BrokerCluster>(
      `/workspaces/${encodeURIComponent(ws.currentId)}/brokers/clusters`,
      req,
    );
    this.clusters = [...this.clusters.filter((c) => c.id !== cluster.id), cluster];
    this.select(cluster.id);
    return cluster;
  }

  async update(id: Id, req: UpsertClusterReq): Promise<BrokerCluster> {
    const cluster = await api.patch<BrokerCluster>(`/brokers/clusters/${encodeURIComponent(id)}`, req);
    this.clusters = this.clusters.some((c) => c.id === id)
      ? this.clusters.map((c) => (c.id === id ? cluster : c))
      : [...this.clusters, cluster];
    return cluster;
  }

  async remove(id: Id): Promise<void> {
    await api.del(`/brokers/clusters/${encodeURIComponent(id)}`);
    this.clusters = this.clusters.filter((c) => c.id !== id);
    this.clusterTabs.delete(id);
    if (this.selectedId === id) this.selectedId = null;
    this.close(id);
  }
}

export const brokers = new BrokersStore();

// A cluster added, edited or deleted on another client (ws.md §
// `resource_changed`); this window's own writes are applied above already.
if (typeof window !== 'undefined') {
  syncResource({
    kinds: ['broker_cluster'],
    workspaceId: () => ws.currentId,
    refetch: () => brokers.reloadIfLoaded(),
    ignoreOwn: true,
    openId: () => brokers.selectedId,
    has: (id) => brokers.clusters.some((c) => c.id === id),
    onOpenDeleted: (id) => { brokers.goneNotice = true; brokers.close(id); },
  });
}
