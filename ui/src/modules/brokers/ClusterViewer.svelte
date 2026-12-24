<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import { CLUSTER_VIEWS, type ClusterView, type ReplayPrefill, type TopicJumpTarget } from './types';
  import Tabs from '../../lib/components/Tabs.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toastError } from '../../lib/toastError';
  // The Kafka cluster page: the header + per-cluster tab strip (Overview /
  // Topics / Consumer Groups / Schema Registry / Replay / Lag Alerts) the
  // Connections workbench shows for a cluster's tab, next to the DB connections.
  // Self-contained: it owns its sub-tab + warm-tunnel state and does the Test
  // call itself; Edit/Remove are delegated to the host via callbacks.
  import { untrack } from 'svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { api } from '../../lib/api/client';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { brokersPagePort } from '../../lib/uiCommands/brokers';
  import { rememberSelection } from '../../lib/lastSelection';
  import { loadErrorText } from '../../lib/loadError';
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
    /** Embedded inside the unified workbench whose PageHeader already shows the cluster name. */
    embedded?: boolean;
  }
  let { cluster, onEdit, onRemove, embedded = false }: Props = $props();

  type Tab = ClusterView;
  let tab = $state<Tab>(untrack(() => brokers.tabFor(cluster.id)));
  let testing = $state(false);
  let lastLatencyMs = $state<number | null>(null);
  let replayPrefill = $state.raw<ReplayPrefill | null>(null);
  let replayPrefillSeq = 0;
  let topicJump = $state.raw<TopicJumpTarget | null>(null);
  let topicJumpSeq = 0;

  function setTab(next: Tab): void {
    tab = next;
    brokers.setTab(cluster.id, next);
  }

  function openReplayFrom(prefill: ReplayPrefill) {
    replayPrefill = { ...prefill, seq: ++replayPrefillSeq };
    setTab('replay');
  }

  function jumpToTopic(target: Omit<TopicJumpTarget, 'seq'>) {
    topicJump = { ...target, seq: ++topicJumpSeq };
    setTab('topics');
  }

  // Restore this cluster's last sub-tab whenever the shown cluster changes.
  $effect(() => {
    const id = cluster.id;
    tab = brokers.tabFor(id);
    replayPrefill = null;
    topicJump = null;
    lastLatencyMs = null;
    rememberSelection('brokers', id); // where `#/brokers` goes
  });
  // Agent UI control (lib/uiCommands/brokers.ts) switches the sub-tab here.
  $effect(() => brokersPagePort.bind({ clusterId: cluster.id, setTab }));

  // Share cluster tunnel / reachability state between background warm-up and
  // manual Test so a failed warm-up never stays stuck on "Connecting…" and
  // manual Test updates the same tunnel badge & Connections strip status.
  type TunnelState = 'idle' | 'connecting' | 'ready' | 'error';
  let tunnelState = $state<TunnelState>('idle');
  let tunnelError = $state<string | null>(null);
  let probeSeq = 0;

  $effect(() => {
    const id = cluster.id;
    const hasSsh = !!cluster.ssh;
    const seq = ++probeSeq;
    tunnelError = null;
    if (!hasSsh) {
      tunnelState = 'idle';
      return;
    }
    tunnelState = 'connecting';
    void api
      .post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(id)}/test`, {})
      .then((r) => {
        if (seq !== probeSeq || cluster.id !== id) return;
        if (r.ok) {
          tunnelState = 'ready';
          tunnelError = null;
          if (r.latency_ms != null) lastLatencyMs = r.latency_ms;
          connectionList.recordCheck(id, { ok: true, message: r.message, latencyMs: r.latency_ms ?? null });
        } else {
          tunnelState = 'error';
          tunnelError = r.message || 'Tunnel connection failed';
          connectionList.recordCheck(id, { ok: false, message: r.message, latencyMs: null });
        }
      })
      .catch((e) => {
        if (seq !== probeSeq || cluster.id !== id) return;
        const msg = loadErrorText(e);
        tunnelState = 'error';
        tunnelError = msg;
        connectionList.recordCheck(id, { ok: false, message: msg, latencyMs: null });
      });
  });

  async function testConn(): Promise<void> {
    const id = cluster.id;
    const seq = ++probeSeq;
    testing = true;
    if (cluster.ssh) {
      tunnelState = 'connecting';
      tunnelError = null;
    }
    try {
      const r = await api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(id)}/test`, {});
      if (seq !== probeSeq || cluster.id !== id) return;
      if (r.ok) {
        lastLatencyMs = r.latency_ms;
        if (cluster.ssh) {
          tunnelState = 'ready';
          tunnelError = null;
        }
        connectionList.recordCheck(id, { ok: true, message: r.message, latencyMs: r.latency_ms ?? null });
        toasts.success('Connected', `${r.message} · ${r.latency_ms}ms`);
      } else {
        lastLatencyMs = null;
        if (cluster.ssh) {
          tunnelState = 'error';
          tunnelError = r.message || 'Tunnel connection failed';
        }
        connectionList.recordCheck(id, { ok: false, message: r.message, latencyMs: null });
        toasts.error('Couldn’t connect', r.message);
      }
    } catch (e) {
      if (seq !== probeSeq || cluster.id !== id) return;
      const msg = loadErrorText(e);
      lastLatencyMs = null;
      if (cluster.ssh) {
        tunnelState = 'error';
        tunnelError = msg;
      }
      connectionList.recordCheck(id, { ok: false, message: msg, latencyMs: null });
      toastError('Couldn’t test the connection', e);
    } finally {
      if (seq === probeSeq) testing = false;
    }
  }

  function openMoreMenu(e: MouseEvent) {
    ctxMenu.show(e, [
      { label: 'Copy bootstrap servers', icon: 'copy', action: () => void copyWithToast(cluster.bootstrap_servers, 'bootstrap servers') },
      { label: 'Edit cluster…', icon: 'edit', action: () => onEdit(cluster) },
      { separator: true },
      { label: 'Remove cluster…', icon: 'trash', danger: true, action: () => onRemove(cluster) },
    ]);
  }
</script>

<div class="cv brokers-page">
  <header class="cv-head" class:embedded>
    <div class="cv-title">
      {#if !embedded || cluster.color}<span class="dot" style="background: {cluster.color || 'var(--accent)'}"></span>{/if}
      {#if !embedded}
        <span class="name ellipsis" title={cluster.name}>{cluster.name}</span>
      {/if}
      <EnvBadge env={cluster.environment} />
      {#if cluster.read_only}<Badge variant="outline" label="Read-only" />{/if}
      {#if cluster.ssh}
        <Badge
          tone={tunnelState === 'ready' ? 'ok' : tunnelState === 'error' ? 'bad' : 'neutral'}
          dot
          live={tunnelState === 'connecting'}
          title={tunnelState === 'ready'
            ? 'SSH tunnel connected'
            : tunnelState === 'error'
              ? (tunnelError ?? 'SSH tunnel failed — click Test to retry')
              : 'SSH tunnel warming…'}
          label={tunnelState === 'ready' ? 'Tunnel' : tunnelState === 'error' ? 'Tunnel failed' : 'Connecting…'}
        />
      {/if}
      {#if lastLatencyMs !== null}
        <Badge tone="ok" label={`${lastLatencyMs} ms`} title="Last successful connection test latency" />
      {/if}
      <button
        type="button"
        class="boot-btn mono ellipsis"
        onclick={() => void copyWithToast(cluster.bootstrap_servers, 'bootstrap servers')}
        title="Click to copy bootstrap servers: {cluster.bootstrap_servers}"
        aria-label="Copy bootstrap servers"
      >
        <span class="ellipsis">{cluster.bootstrap_servers}</span>
        <Icon name="copy" size={12} />
      </button>
    </div>
    <div class="cv-actions">
      <button type="button" class="btn small" onclick={testConn} disabled={testing}>
        {testing ? 'Testing…' : 'Test'}
      </button>
      <button type="button" class="btn small" onclick={() => onEdit(cluster)}>Edit</button>
      <button
        type="button"
        class="icon-btn"
        onclick={openMoreMenu}
        aria-label="More cluster actions"
        title="More actions"
      >
        <Icon name="more" size={14} />
      </button>
    </div>
  </header>

  <Tabs label="Kafka cluster views" tabs={CLUSTER_VIEWS} value={tab} onchange={setTab} idBase="kafka-cv" />

  <div class="cv-body" role="tabpanel" id="kafka-cv-panel-{tab}" aria-labelledby="kafka-cv-tab-{tab}">
    {#key cluster.id}
      {#if tab === 'overview'}
        <OverviewTab clusterId={cluster.id} onselecttab={setTab} />
      {:else if tab === 'topics'}
        <TopicsTab {cluster} onreplayfrom={openReplayFrom} jumpTarget={topicJump} />
      {:else if tab === 'groups'}
        <GroupsTab {cluster} onjumptopic={jumpToTopic} />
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
  .cv-head.embedded {
    padding: 6px 12px;
    background: var(--surface);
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
  .boot-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 380px;
    min-width: 0;
    padding: 2px 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .boot-btn:hover {
    color: var(--text);
    background: var(--hover);
    border-color: var(--border);
  }
  .boot-btn > :global(svg) {
    flex: none;
    opacity: 0.6;
  }
  .boot-btn:hover > :global(svg) {
    opacity: 1;
  }
  .cv-actions {
    display: flex;
    align-items: center;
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
