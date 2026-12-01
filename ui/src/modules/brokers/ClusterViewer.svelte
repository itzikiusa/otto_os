<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import { CLUSTER_VIEWS, type ClusterView, type ReplayPrefill } from './types';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { toastError } from '../../lib/toastError';
  // Embeddable Kafka cluster viewer: the header + per-cluster tab strip
  // (Overview / Topics / Consumer Groups / Schema Registry / Replay / Lag Alerts)
  // that the standalone Message Brokers page renders, factored out so the unified
  // Connections workbench can open a cluster as a first-class tab (next to the DB
  // connections) instead of navigating away. Self-contained: it owns its sub-tab
  // + warm-tunnel state and does the Test call itself; Edit/Remove are delegated
  // to the host via callbacks so each page can wire them to its own flow.
  import { untrack } from 'svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { api } from '../../lib/api/client';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { BrokerCluster, TestClusterResp } from '../../lib/api/types';
  import OverviewTab from './OverviewTab.svelte';
  import TopicsTab from './TopicsTab.svelte';
  import GroupsTab from './GroupsTab.svelte';
  import SchemaTab from './SchemaTab.svelte';
  import ReplayPanel from './ReplayPanel.svelte';
  import LagAlertsPanel from './LagAlertsPanel.svelte';

  interface Props {
    cluster: BrokerCluster;
    onEdit: (c: BrokerCluster) => void;
    onRemove: (c: BrokerCluster) => void;
  }
  let { cluster, onEdit, onRemove }: Props = $props();

  type Tab = ClusterView;
  let tab = $state<Tab>(untrack(() => brokers.tabFor(cluster.id)));
  let testing = $state(false);
  let replayPrefill = $state<ReplayPrefill | null>(null);
  let replayPrefillSeq = 0;

  function setTab(next: Tab): void {
    tab = next;
    brokers.setTab(cluster.id, next);
  }

  function openReplayFrom(prefill: ReplayPrefill) {
    replayPrefill = { ...prefill, seq: ++replayPrefillSeq };
    setTab('replay');
  }

  // Restore this cluster's last sub-tab whenever the shown cluster changes.
  $effect(() => {
    const id = cluster.id;
    tab = brokers.tabFor(id);
    replayPrefill = null;
  });

  // Warm the SSH tunnel (if any) in the background so the pill flips to "Tunnel"
  // quickly — mirrors the standalone Message Brokers page.
  let warmingId = $state<string | null>(null);
  let tunnelReady = $state(false);
  $effect(() => {
    const c = cluster;
    tunnelReady = false;
    if (!c.ssh) return;
    warmingId = c.id;
    const id = c.id;
    void api
      .post<TestClusterResp>(`/brokers/clusters/${id}/test`, {})
      .then((r) => {
        if (warmingId === id) tunnelReady = r.ok;
      })
      .catch(() => {
        // silent — the pill stays grey until a real op succeeds
      });
  });

  async function testConn(): Promise<void> {
    testing = true;
    try {
      const r = await api.post<TestClusterResp>(`/brokers/clusters/${cluster.id}/test`, {});
      if (r.ok) toasts.success('Connected', `${r.message} · ${r.latency_ms}ms`);
      else toasts.error('Couldn’t connect', r.message);
    } catch (e) {
      toastError('Couldn’t test the connection', e);
    } finally {
      testing = false;
    }
  }
</script>

<div class="cv">
  <header class="cv-head">
    <div class="cv-title">
      <span class="dot" style="background: {cluster.color || 'var(--accent)'}"></span>
      <span class="name ellipsis" title={cluster.name}>{cluster.name}</span>
      <EnvBadge env={cluster.environment} />
      {#if cluster.read_only}<Badge variant="outline" label="Read-only" />{/if}
      {#if cluster.ssh}
        <Badge tone={tunnelReady ? 'ok' : 'neutral'} dot live={!tunnelReady} title={tunnelReady ? 'SSH tunnel connected' : 'SSH tunnel warming…'} label={tunnelReady ? 'Tunnel' : 'Connecting…'} />
      {/if}
      <span class="boot mono ellipsis" title={cluster.bootstrap_servers}>{cluster.bootstrap_servers}</span>
    </div>
    <div class="cv-actions">
      <button class="btn small" onclick={testConn} disabled={testing}>
        {testing ? 'Testing…' : 'Test'}
      </button>
      <button class="btn small" onclick={() => onEdit(cluster)}>Edit</button>
      <button class="btn small danger" onclick={() => onRemove(cluster)}>Remove</button>
    </div>
  </header>

  <Tabs label="Kafka cluster views" tabs={CLUSTER_VIEWS} value={tab} onchange={setTab} idBase="kafka-cv" />

  <div class="cv-body" role="tabpanel" id="kafka-cv-panel-{tab}" aria-labelledby="kafka-cv-tab-{tab}">
    {#key cluster.id}
      {#if tab === 'overview'}
        <OverviewTab clusterId={cluster.id} />
      {:else if tab === 'topics'}
        <TopicsTab {cluster} onreplayfrom={openReplayFrom} />
      {:else if tab === 'groups'}
        <GroupsTab {cluster} />
      {:else if tab === 'schema'}
        <SchemaTab {cluster} />
      {:else if tab === 'replay'}
        <ReplayPanel {cluster} prefill={replayPrefill} />
      {:else if tab === 'alerts'}
        <LagAlertsPanel {cluster} />
      {/if}
    {/key}
  </div>
</div>

<style>
  .cv {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .cv-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    flex: 0 0 auto;
  }
  .cv-title {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1 1 auto;
  }
  .cv-title .name {
    font-weight: 600;
    max-width: 240px;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex: 0 0 auto;
  }
  .boot {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    max-width: 380px;
  }
  .cv-actions {
    display: flex;
    gap: 6px;
    flex: 0 0 auto;
  }
  .cv-body {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
