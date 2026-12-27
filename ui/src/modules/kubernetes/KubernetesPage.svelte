<script lang="ts">
  // Kubernetes console module. Routes: `#/kubernetes` (clusters overview),
  // `#/kubernetes/<clusterId>` (workspace, preferred kind), `#/kubernetes/<clusterId>/<kind>`
  // and `#/kubernetes/<clusterId>/<kind>/<ns>/<name>` (row selected → drawer;
  // `-` stands in for an empty namespace on cluster-scoped kinds), and
  // `#/kubernetes/<clusterId>/monitor[/<tab>]` — the same cluster workspace in
  // its Monitor view (one workspace, a Resources | Monitor switch; the old
  // `kubernetes/monitor/<id>` URL redirects). The URL is the source of truth
  // for cluster / kind / selected row; the store holds the namespace + filter
  // + row cache + per-cluster view state. Leaving for the overview or the
  // Monitor never deselects the cluster, so coming back paints at once.
  // A first-run InstallPanel replaces the module while kubectl is missing
  // (contract §5).
  import { untrack } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { targetKey } from '../../lib/k8s/clusterReads';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import ClustersOverview from './ClustersOverview.svelte';
  import ClusterWorkspace from './ClusterWorkspace.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { arrivalKind } from './clusterViewPrefs';
  import { monitorPath, parseK8sRoute } from '../../lib/k8s/viewState';
  import { registry } from '../../lib/commands.svelte';
  import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import { toasts } from '../../lib/toast.svelte';
  const isPageActive = usePageActive();
  const k8sParts = useOwnRouteParts('kubernetes', () => router.parts, isPageActive);

  // perf K8s R5: the Monitor views (and MonitorInsights → `marked`) load on
  // first use, so the console chunk stays small; LazyMount designs the
  // loading / failed-load (inline Retry) states.
  const InstallPanelLazy = lazyComponent(() => import('./InstallPanel.svelte'));
  const MonitorOverviewLazy = lazyComponent(() => import('./monitor/MonitorOverview.svelte'));
  const MonitorClusterLazy = lazyComponent(() => import('./monitor/MonitorCluster.svelte'));
  const MonitorFleetLazy = lazyComponent(() => import('./monitor/MonitorFleet.svelte'));

  const route = $derived(parseK8sRoute(k8sParts() as string[]));
  // `#/kubernetes/monitor` (overview) and `#/kubernetes/monitor/fleet[/<tab>]`
  // (the cross-cluster ClickHouse dashboard — `fleet` is a reserved segment,
  // never a cluster id) are cluster-less Monitor pages.
  const isMonitor = $derived(route.view === 'monitor' || route.view === 'monitor-overview' || route.view === 'fleet');
  const isFleet = $derived(route.view === 'fleet');
  const fleetTab = $derived(route.view === 'fleet' ? route.tab : 'overview');
  const monitorClusterId = $derived(route.view === 'monitor' ? route.clusterId : null);
  const monitorTab = $derived(route.view === 'monitor' ? route.tab : 'workloads');
  const routeClusterId = $derived(route.view === 'resources' ? route.clusterId : null);
  const routeKind = $derived(route.view === 'resources' ? route.kind : '');
  const routeNs = $derived(route.view === 'resources' ? route.ns : undefined);
  const routeName = $derived(route.view === 'resources' ? route.name : undefined);

  // The old per-cluster Monitor URL canonicalises to the workspace form.
  $effect(() => {
    const r = route;
    if (r.view === 'monitor' && r.legacy) untrack(() => router.replace(monitorPath(r.clusterId, r.tab)));
  });

  /** Session-only "continue without installing" — lets a viewer who can't
   *  install (or someone with kubectl on a non-standard path) still reach the
   *  cluster list. */
  let skipInstall = $state(false);

  $effect(() => {
    if (!isPageActive()) { k8s.suspend(); return; }
    void k8s.accessRevision;
    // Loader cache reads must not subscribe this cleanup to their replies.
    untrack(() => {
      void k8s.loadStatus();
      void k8s.loadClusters();
      k8s.resume();
    });
    return () => k8s.suspend();
  });

  // Route → store. Only the route is a dependency; every store write is
  // untracked so a store change can never re-trigger this effect.
  $effect(() => {
    void k8s.accessRevision;
    const id = routeClusterId;
    const monitorId = monitorClusterId;
    const kind = routeKind;
    const ns = routeNs;
    const name = routeName;
    untrack(() => {
      // The Monitor view is the same cluster workspace: entering it selects
      // the cluster (a no-op when it already is) and keeps the console cache.
      if (monitorId) k8s.selectCluster(monitorId);
      // The overview / Monitor overview / Fleet keep the last cluster's state.
      if (!id) return;
      k8s.selectCluster(id);
      k8s.setKind(arrivalKind(kind));
      if (name !== undefined && ns !== undefined) {
        const targetNs = ns === '-' ? '' : ns;
        if (targetNs && k8s.namespace !== '' && k8s.namespace !== targetNs) k8s.setNamespace(targetNs);
        const sel = { ns: targetNs, name };
        if (k8s.selected?.ns !== sel.ns || k8s.selected?.name !== sel.name) k8s.select(sel);
      } else if (k8s.selected) {
        k8s.select(null);
      }
    });
  });

  // A cluster removed while its view is open (on this or another device — the
  // `k8s_cluster_updated` event, or a refetch after the socket reconnected):
  // go back to the list with a calm notice instead of a "not found" page.
  $effect(() => {
    const gone = k8s.removed;
    if (!gone || !isPageActive()) return;
    const open = routeClusterId ?? monitorClusterId;
    untrack(() => {
      k8s.removed = null;
      if (open !== gone.id) return;
      router.replace('kubernetes');
      toasts.info('Cluster removed', `“${gone.name}” was removed, so Otto went back to the cluster list.`);
    });
  });

  // ⌘K: the module's verbs, plus one "Open cluster …" per known cluster.
  $effect(() => {
    if (!isPageActive()) return;
    return registry.register('kubernetes', [
      { id: 'k8s.clusters', title: 'Show Kubernetes clusters', group: 'Kubernetes', keywords: 'k8s overview contexts', run: () => router.go('kubernetes') },
      { id: 'k8s.monitor', title: 'Open Kubernetes monitoring', group: 'Kubernetes', keywords: 'k8s metrics restarts health pods', run: () => router.go('kubernetes/monitor') },
      { id: 'k8s.fleet', title: 'Open the Kubernetes fleet dashboard', group: 'Kubernetes', keywords: 'k8s every cluster memory latency req/s', run: () => router.go('kubernetes/monitor/fleet') },
      { id: 'k8s.refresh', title: 'Refresh Kubernetes clusters', group: 'Kubernetes', keywords: 'k8s reload reachability', run: () => void k8s.loadClusters(true) },
      ...k8s.clusters.map((c) => ({
        id: `k8s.open.${c.id}`,
        title: `Open cluster ${c.name}`,
        group: 'Kubernetes',
        detail: c.environment,
        keywords: 'k8s cluster workloads pods',
        run: () => router.go(`kubernetes/${encodeURIComponent(c.id)}`),
      })),
    ]);
  });

  const needsInstall = $derived(!!k8s.status && !k8s.status.kubectl.installed && !skipInstall);
  const cluster = $derived(
    routeClusterId ? (k8s.clusters.find((c) => c.id === routeClusterId) ?? null) : null,
  );
  const monitorCluster = $derived(
    monitorClusterId ? (k8s.clusters.find((c) => c.id === monitorClusterId) ?? null) : null,
  );
</script>

<div class="k8s-page" data-testid="k8s-page">
  {#if k8s.unavailable}
    <PageHeader title="Kubernetes" />
    <PageBody padded={false}>
      <EmptyState
        variant="page"
        icon="helm"
        title="Kubernetes console isn’t available"
        body="This daemon doesn’t serve /k8s/* yet. Update Otto (or restart the daemon after upgrading) and reopen this page."
      />
    </PageBody>
  {:else if !k8s.status && k8s.statusError}
    <PageHeader title="Kubernetes" />
    <PageBody padded={false}>
      <LoadState variant="page" what="Kubernetes" error={k8s.statusError} empty onretry={() => void k8s.loadStatus()} />
    </PageBody>
  {:else if !k8s.status}
    <PageHeader title="Kubernetes" />
    <PageBody><Skeleton rows={4} height={48} /></PageBody>
  {:else if needsInstall}
    <PageHeader title="Kubernetes" />
    <PageBody padded={false}><LazyMount lazy={InstallPanelLazy} what="the kubectl setup guide" props={{ tool: 'kubectl', oncontinue: () => (skipInstall = true) }} /></PageBody>
  {:else if isFleet}
    {#if MonitorFleetLazy.component}
      <MonitorFleetLazy.component tab={fleetTab} />
    {:else}
      <PageHeader title="Fleet" />
      <PageBody padded={false}><LazyMount lazy={MonitorFleetLazy} what="the Fleet dashboard" props={{ tab: fleetTab }} /></PageBody>
    {/if}
  {:else if isMonitor && monitorClusterId}
    {#if monitorCluster}
      {#key targetKey(monitorCluster)}
        {#if MonitorClusterLazy.component}
          <MonitorClusterLazy.component cluster={monitorCluster} tab={monitorTab} />
        {:else}
          <PageHeader title={monitorCluster.name} />
          <PageBody padded={false}><LazyMount lazy={MonitorClusterLazy} what="the cluster Monitor" props={{ cluster: monitorCluster, tab: monitorTab }} /></PageBody>
        {/if}
      {/key}
    {:else if k8s.clustersLoaded}
      <PageHeader title="Monitor" crumbs={[{ label: 'Kubernetes', onclick: () => router.go('kubernetes') }]} />
      <PageBody padded={false}>
        <EmptyState
          variant="page"
          icon="helm"
          title="Cluster not found"
          body="It may have been removed. Pick another cluster from the Monitor overview."
          actionLabel="Back to Monitor"
          onaction={() => router.go('kubernetes/monitor')}
        />
      </PageBody>
    {:else}
      <PageHeader title="Monitor" crumbs={[{ label: 'Kubernetes', onclick: () => router.go('kubernetes') }]} />
      <PageBody><Skeleton rows={6} height={40} /></PageBody>
    {/if}
  {:else if isMonitor}
    {#if MonitorOverviewLazy.component}
      <MonitorOverviewLazy.component />
    {:else}
      <PageHeader title="Monitor" />
      <PageBody padded={false}><LazyMount lazy={MonitorOverviewLazy} what="the Monitor overview" /></PageBody>
    {/if}
  {:else if routeClusterId}
    {#if cluster}
      {#key `${targetKey(cluster)}/${k8s.accessRevision}`}<ClusterWorkspace {cluster} />{/key}
    {:else if k8s.clustersLoaded}
      <PageHeader title="Kubernetes" />
      <PageBody padded={false}>
        <EmptyState
          variant="page"
          icon="helm"
          title="Cluster not found"
          body="It may have been removed. Pick another cluster from the overview."
          actionLabel="Back to clusters"
          onaction={() => router.go('kubernetes')}
        />
      </PageBody>
    {:else}
      <PageHeader title="Kubernetes" />
      <PageBody><Skeleton rows={6} height={40} /></PageBody>
    {/if}
  {:else}
    {#key k8s.accessRevision}<ClustersOverview />{/key}
  {/if}
</div>

<style>
  .k8s-page {
    height: 100%;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    font-variant-numeric: tabular-nums;
  }
  .k8s-page :global(.page-header-bar.compact-top) { --ph-h: 46px; }
</style>
