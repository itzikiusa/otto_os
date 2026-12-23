<script lang="ts">
  import { connectionLabels } from '../../lib/connectionLabels';
  import { rowMenu } from '../../lib/rowMenu';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { toastError } from '../../lib/toastError';
  // Clusters overview: one card per saved cluster (env pill, color dot, server
  // version + capability chips), "Add cluster" wizard (Admin), card context menu
  // (open / test / refresh capabilities / edit / delete).
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { k8sApi } from '../../lib/api/k8s';
  import type { K8sCluster } from '../../lib/api/types';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Badge from '../../lib/components/Badge.svelte';

  const ClusterWizardLazy = lazyComponent(() => import('./ClusterWizard.svelte'));
  const KubeconfigUpdate = lazyComponent(() => import('./KubeconfigUpdate.svelte'));
  const AccessPanel = lazyComponent(() => import('../../lib/components/ResourceAccess.svelte'));
  const InstallPanelLazy = lazyComponent(() => import('./InstallPanel.svelte'));

  const labels = $derived(connectionLabels(k8s.clusters, c => c.context_name || c.environment));
  const isAdmin = $derived(auth.isRoot);
  let wizardOpen = $state(false);
  let editing: K8sCluster | null = $state(null);
  let configFor = $state<K8sCluster | null>(null);
  $effect(() =>
    registry.register('kubernetes-overview', [
      { id: 'k8s.add', title: 'Add a Kubernetes cluster…', group: 'Kubernetes', keywords: 'k8s kubeconfig context import eks', disabled: !isAdmin, run: () => { editing = null; wizardOpen = true; } },
    ]),
  );
  let k9sSheet = $state(false);
  let testing: Record<string, boolean> = $state.raw({});
  const removingIds = new Set<string>();
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });

  function open(c: K8sCluster): void {
    router.go(`kubernetes/${encodeURIComponent(c.id)}`);
  }

  async function test(c: K8sCluster): Promise<void> {
    if (testing[c.id] || (typeof destroyed === 'boolean' && destroyed)) return;
    testing = { ...testing, [c.id]: true };
    try {
      const r = await k8sApi.testCluster(c.id);
      if (typeof destroyed === 'boolean' && destroyed) return;
      if (r.ok) toasts.success(`Reached ${c.name}`, `${r.server_version ?? ''} · ${r.latency_ms} ms`.trim());
      else toasts.error(`Couldn’t reach ${c.name}`, r.message);
      void k8s.loadCapabilities(c.id, true);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError(`Couldn’t test ${c.name}`, e);
    } finally {
      testing = { ...testing, [c.id]: false };
    }
  }

  async function remove(c: K8sCluster): Promise<void> {
    if ((typeof removingIds !== 'undefined' && removingIds.has(c.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Remove cluster “${c.name}”? Otto only forgets the row${c.source === 'kubeconfig' ? ' (your kubeconfig file is untouched)' : ' and removes the kubeconfig Otto wrote for it'}; nothing in the cluster changes.`,
      { title: 'Remove cluster', confirmLabel: 'Remove', danger: true },
    );
    if (!ok || (typeof removingIds !== 'undefined' && removingIds.has(c.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    if (typeof removingIds !== 'undefined') removingIds.add(c.id);
    try {
      await k8s.deleteCluster(c.id);
      if (!(typeof destroyed === 'boolean' && destroyed)) toasts.success('Cluster removed', c.name);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t remove the cluster', e);
    } finally {
      if (typeof removingIds !== 'undefined') removingIds.delete(c.id);
    }
  }

  let accessFor = $state<string | null>(null);
  $effect(() => { for (const resource of k8s.clusters) void resourceAccess.load('k8s_cluster', resource.id); });

  function menu(e: MouseEvent | KeyboardEvent, c: K8sCluster): void {
    ctxMenu.show(e, [
      ...(resourceAccess.can('k8s_cluster', c.id, 'manage_access', 'kubernetes', 'admin')
        ? [{ label: 'Manage access…', icon: 'key', action: () => { accessFor = c.id; } }] : []),
      { label: 'Open', icon: 'helm', action: () => open(c) },
      { label: 'Test connection', icon: 'zap', action: () => void test(c) },
      { label: 'Refresh capabilities', icon: 'refresh', action: () => void k8s.loadCapabilities(c.id, true) },
      ...(resourceAccess.can('k8s_cluster', c.id, 'configure', 'kubernetes', 'admin')
        ? [
            { separator: true },
            { label: 'Edit…', icon: 'edit', action: () => { editing = c; wizardOpen = true; } },
            ...(isAdmin && (c.source === 'kubeconfig' || c.source === 'eks')
              ? [{ label: 'Update kubeconfig…', icon: 'refresh', action: () => { configFor = c; } }] : []),
            { label: 'Remove cluster…', icon: 'trash', danger: true, action: () => void remove(c) },
          ]
        : []),
    ]);
  }

  function cardKey(e: KeyboardEvent, c: K8sCluster): void {
    if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      menu(e, c);
    }
  }

  const sourceLabel: Record<string, string> = { kubeconfig: 'kubeconfig', imported: 'pasted', eks: 'EKS' };
</script>

<div class="k8s-overview">
<PageHeader
  title="Kubernetes"
  subtitle={k8s.status?.kubectl.version ? `kubectl ${k8s.status.kubectl.version}${k8s.status.k9s.installed && k8s.status.k9s.version ? ` · k9s ${k8s.status.k9s.version}` : ''}` : undefined}
>
  {#snippet actions()}
    {#if !k8s.status?.k9s.installed && isAdmin}
      <button class="btn small ghost" data-icon="terminal" data-label="Install k9s" data-overflow="-1" onclick={() => (k9sSheet = true)}>Install k9s</button>
    {/if}
    {#if k8s.clusters.length > 0}
    <button class="btn small" data-icon="gauge" data-label="Monitor" onclick={() => router.go('kubernetes/monitor')} title="Monitoring dashboard: pod metrics, restarts, health" data-testid="k8s-monitor-btn">
      <Icon name="gauge" size={12} /> Monitor
    </button>
    {/if}
    <button class="icon-btn" data-icon="refresh" data-label="Refresh clusters" data-overflow="1" onclick={() => void k8s.loadClusters(true)} title="Refresh" aria-label="Refresh clusters">
      <Icon name="refresh" size={14} />
    </button>
    {#if isAdmin && k8s.clusters.length > 0}
      <button class="btn small primary" aria-label="Add cluster" title="Add cluster" data-testid="k8s-add-cluster" onclick={() => { editing = null; wizardOpen = true; }}>
        <Icon name="plus" size={12} /><span class="ph-action-label">Add cluster</span>
      </button>
    {/if}
  {/snippet}
</PageHeader>
<PageBody>

  {#if k8s.clustersError && !k8s.clusters.length}
    <LoadState what="clusters" variant="page" error={k8s.clustersError} empty onretry={() => void k8s.loadClusters()} />
  {:else if !k8s.clustersLoaded}
    <Skeleton rows={3} height={96} />
  {:else if !k8s.clusters.length}
    <EmptyState
      icon="helm"
      title="No clusters yet"
      body={isAdmin
        ? 'Add a cluster from a context in your kubeconfig, paste a kubeconfig, or import one from EKS in the AWS module.'
        : 'No clusters have been added. Ask an Otto admin to add one.'}
      actionLabel={isAdmin ? 'Add cluster' : undefined}
      actionIcon="plus"
      variant="page"
      onaction={isAdmin ? () => { editing = null; wizardOpen = true; } : undefined}
    />
  {:else}
    <div class="grid" data-testid="k8s-cluster-grid">
      {#each k8s.clusters as c (c.id)}
        {@const caps = k8s.capabilities[c.id]}
        <!-- A card, not a button: the name is the one "open" control and its
             ::after stretches over the card, so the ⋯ button isn't nested
             inside another interactive element. -->
        <div use:rowMenu
          role="group"
          aria-label={labels.get(c.id)}
          class="card cluster"
          class:prod={c.environment === 'prod'}
          data-testid="k8s-cluster-card"
          oncontextmenu={(e) => { e.preventDefault(); menu(e, c); }}
        >
          <div class="row1">
            <span class="dot" style="background:{c.color || 'var(--accent)'}"></span>
            <button class="name open-link" title="Open {labels.get(c.id)}" onclick={() => open(c)} onkeydown={(e) => cardKey(e, c)}>{labels.get(c.id)}</button>
            <EnvBadge env={c.environment} />
            <button class="icon-btn more" aria-label="Actions for {labels.get(c.id)}" title="Cluster actions" onclick={(e) => menu(e, c)}>
              <Icon name="more" size={14} />
            </button>
          </div>
          <div class="row2 mono" title={c.context_name}>
            <span class="dim">context</span> {c.context_name}
            {#if c.default_namespace}<span class="dim">{' · '}ns</span> {c.default_namespace}{/if}
          </div>
          <div class="row3">
            <Badge label={sourceLabel[c.source] ?? c.source} />
            {#if caps?.server_version}<Badge><span class="mono num">{caps.server_version}</span></Badge>{/if}
            {#if caps}
              <Badge tone={caps.metrics_server ? 'ok' : 'neutral'} title="metrics-server" label="metrics" />
              {#if caps.argo_rollouts}<Badge tone="ok" title="Argo Rollouts CRD present" label="rollouts" />{/if}
              {#if caps.argocd}<Badge tone="ok" title="ArgoCD Application CRD present" label="argocd" />{/if}
            {:else}
              <Badge title="Server version and add-ons appear once the cluster is reached — open it or choose Test connection" label="not probed yet" />
            {/if}
            {#if testing[c.id]}<Badge tone="accent" label="testing…" />{/if}
          </div>
        </div>
      {/each}
    </div>
  {/if}
</PageBody>
</div>

{#if wizardOpen}
  <LazyMount lazy={ClusterWizardLazy} what="the cluster wizard" quiet onerror={() => { wizardOpen = false; editing = null; }} props={{ existing: editing, onclose: () => { wizardOpen = false; editing = null; },
    onrefresheks: isAdmin && editing?.source === 'eks' ? () => { const c = editing; wizardOpen = false; editing = null; configFor = c; } : undefined }} />
{/if}

{#if configFor && isAdmin}
  {#key configFor}
    <LazyMount lazy={KubeconfigUpdate} what="the kubeconfig settings" quiet onerror={() => (configFor = null)}
      props={{ cluster: configFor, onreload: (c: K8sCluster) => (configFor = c), onclose: () => (configFor = null) }} />
  {/key}
{/if}

{#if k9sSheet}
  <Modal title="Install k9s" width={520} onclose={() => (k9sSheet = false)}>
    <LazyMount lazy={InstallPanelLazy} what="the k9s setup guide" props={{ tool: 'k9s', compact: true }} />
    {#snippet footer()}
      <button class="btn" onclick={() => (k9sSheet = false)}>Close</button>
    {/snippet}
  </Modal>
{/if}

{#if accessFor}
  <Modal title="Manage access" width={780} onclose={() => (accessFor = null)}>
    <LazyMount lazy={AccessPanel} what="cluster access" props={{ kind: 'k8s_cluster', resourceId: accessFor }} />
  </Modal>
{/if}

<style>
  .k8s-overview {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(300px, 100%), 1fr));
    gap: 12px;
  }
  .cluster {
    position: relative;
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    cursor: pointer;
    transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out;
  }
  .cluster:hover,
  .cluster:focus-within {
    border-color: var(--sel-edge);
    background: var(--sel-fill);
  }
  .row1 {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex-shrink: 0;
  }
  .name {
    /* Reset the button chrome: the title reads as the card's heading. */
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font-family: inherit;
    font-weight: 600;
    font-size: var(--fs-m);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-width: 0;
  }
  /* The whole card opens the cluster (a click anywhere lands on this). */
  .open-link::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: inherit;
  }
  .open-link:focus-visible {
    outline: none;
  }
  .cluster:has(.open-link:focus-visible) {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .more {
    position: relative;
    z-index: 1;
    opacity: 0.5;
  }
  .cluster:hover .more,
  .cluster:focus-within .more {
    opacity: 1;
  }
  .row2 {
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row3 {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 640px) {
    .grid {
      grid-template-columns: 1fr;
    }
  }
</style>
