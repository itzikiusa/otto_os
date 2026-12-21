<script module lang="ts">
  import { getCollator } from '../../lib/intlCache';
  const BROKER_TREE_COLLATOR = getCollator();
</script>

<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import { CLUSTER_VIEWS, type ClusterView, type ReplayPrefill, type TopicJumpTarget } from './types';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { recallSelection, rememberSelection } from '../../lib/lastSelection';
  import { api } from '../../lib/api/client';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { brokersPagePort } from '../../lib/uiCommands/brokers';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { connectionLabels } from '../../lib/connectionLabels';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import type { BrokerCluster, ConnectionSection, TestClusterResp } from '../../lib/api/types';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const OverviewTabLazy = lazyComponent(() => import('./OverviewTab.svelte'));
  const ClusterFormLazy = lazyComponent(() => import('./ClusterForm.svelte'));
  const TopicsTabLazy = lazyComponent(() => import('./TopicsTab.svelte'));
  const GroupsTabLazy = lazyComponent(() => import('./GroupsTab.svelte'));
  const SchemaTabLazy = lazyComponent(() => import('./SchemaTab.svelte'));
  const ReplayPanelLazy = lazyComponent(() => import('./ReplayPanel.svelte'));
  const LagAlertsPanelLazy = lazyComponent(() => import('./LagAlertsPanel.svelte'));
  import PageBody from '../../lib/components/PageBody.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { untrack } from 'svelte';
  const isPageActive = usePageActive();

  type Tab = ClusterView;
  let tab = $state<Tab>(untrack(() => (brokers.selectedId ? brokers.tabFor(brokers.selectedId) : 'overview')));
  let replayPrefill = $state.raw<ReplayPrefill | null>(null);
  let replayPrefillSeq = 0;
  let topicJump = $state.raw<TopicJumpTarget | null>(null);
  let topicJumpSeq = 0;
  let formOpen = $state(false);
  let editTarget = $state.raw<BrokerCluster | null>(null);
  let testing = $state(false), topicOpen = $state(false); // reading a topic: cluster actions move to ⋯

  function setTab(next: Tab): void {
    tab = next;
    if (brokers.selectedId) brokers.setTab(brokers.selectedId, next);
  }

  function openReplayFrom(prefill: ReplayPrefill) {
    replayPrefill = { ...prefill, seq: ++replayPrefillSeq };
    setTab('replay');
  }

  function jumpToTopic(target: Omit<TopicJumpTarget, 'seq'>) {
    topicJump = { ...target, seq: ++topicJumpSeq };
    setTab('topics');
  }

  // Phone: the cluster list is the page; a picked cluster is pushed over it
  // ("‹ Clusters" in the page header goes back, the cluster stays marked).
  let phoneOpen = $state(false);
  function pick(id: string): void {
    brokers.select(id);
    phoneOpen = true;
  }
  const labels = $derived(connectionLabels(brokers.clusters, c => c.environment));
  const label = (c: BrokerCluster) => labels.get(c.id) ?? c.name;
  // ⌘K verbs.
  $effect(() => {
    if (!isPageActive()) return;
    return registry.register('brokers', [
      { id: 'brokers.add', title: 'Add a Kafka cluster…', group: 'Message Brokers', keywords: 'kafka broker new', run: openAdd },
      { id: 'brokers.refresh', title: 'Refresh Kafka clusters', group: 'Message Brokers', keywords: 'kafka reload', run: refreshClusters },
      ...brokers.clusters.map((c) => ({
        id: `brokers.open.${c.id}`, title: `Open cluster ${label(c)}`, group: 'Message Brokers', detail: c.environment, keywords: 'kafka broker topics groups',
        run: () => pick(c.id),
      })),
    ]);
  });

  // An empty list is conclusive only after this workspace's clusters AND
  // sections have arrived. Use 30 s warm SWR (`brokers.ensure`) on revisit (IU-3).
  let loadedFor = $state<string | null>(null);
  $effect(() => {
    const id = ws.currentId;
    loadedFor = null;
    if (!id) return;
    let active = true;
    void brokers.ensure(id, { withSections: true }).then(() => { if (active) loadedFor = id; });
    return () => { active = false; };
  });

  $effect(() => {
    // Restore the remembered sub-tab for the selected cluster.
    const id = brokers.selectedId;
    tab = id ? brokers.tabFor(id) : 'overview';
    replayPrefill = null;
    topicJump = null;
  });
  // Agent UI control (lib/uiCommands/brokers.ts) switches the sub-tab here.
  $effect(() => brokersPagePort.bind({ setTab }));

  const selected = $derived(ws.currentId ? brokers.selected : null);
  const openClusterTabs = $derived<TabItem<string>[]>(
    brokers.openClusters.map((c) => ({ id: c.id, label: label(c), title: label(c) })),
  );

  // The URL carries the open cluster (`#/brokers/<id>`) so a reload / share /
  // link lands on it. Route → page: a link (or Back/Forward) opens that cluster
  // once the list knows it; page → route: picking a cluster rewrites the URL in
  // place.
  $effect(() => {
    const [mod, id] = router.parts;
    if (mod !== 'brokers' || !id || loadedFor !== ws.currentId || brokers.loading) return;
    if (!brokers.clusters.some((c) => c.id === id)) {
      brokers.selectedId = null;
      return;
    }
    untrack(() => {
      if (id !== brokers.selectedId) pick(id);
    });
  });
  $effect(() => {
    const id = brokers.selectedId;
    // Clearing a stale destination must keep its URL. Replacing it with the
    // bare route would immediately restore a different remembered cluster.
    if (!id || loadedFor !== ws.currentId) return;
    untrack(() => {
      if (router.module === 'brokers' && router.parts[1] !== id) router.replace(`brokers/${id}`);
    });
  });

  // Preserve first-visit defaults. If an explicit destination vanished,
  // leave the list usable while waiting for a deliberate choice.
  let autoPickedFor = $state<string | null>(null);
  $effect(() => {
    const id = ws.currentId, rows = brokers.clusters;
    if (!id || loadedFor !== id || brokers.selectedId || brokers.loading || !rows.length) return;
    const preferred = router.parts[1] || recallSelection('brokers');
    if (preferred && !rows.some(c => c.id === preferred)) return;
    const next = autoPickedFor === id ? [...rows].sort(byName)[0].id : preferred || rows[0].id;
    autoPickedFor = id;
    untrack(() => brokers.select(next));
  });
  $effect(() => {
    if (brokers.selectedId) rememberSelection('brokers', brokers.selectedId);
  });
  // Nothing to list (no clusters, no sections): hide the list pane — the one
  // page-level empty state owns the page and its "Add a cluster" CTA.
  const noWorkspace = $derived(ws.listSettled && !ws.currentId);
  const noRows = $derived(!brokers.clusters.length && !brokers.sections.length);
  const waiting = $derived(!ws.currentId || loadedFor !== ws.currentId || brokers.loading);
  const isEmpty = $derived(noRows && !waiting && !brokers.loadError);


  async function testConn(c: BrokerCluster) {
    testing = true;
    try {
      await manage(m => m.testConn(c));
    } finally {
      testing = false;
    }
  }

  const removeCluster = (target: BrokerCluster) => manage(m => m.removeCluster(target));
  async function manage(action: (commands: typeof import('./clusterActions')) => Promise<void>) {
    const owner = ws.currentId;
    try {
      const commands = await import('./clusterActions');
      if (owner && owner === ws.currentId) await action(commands);
    } catch (e) {
      toastError('Couldn’t open that action', e);
    }
  }

  // ---- warm tunnel on cluster select ----------------------------------------
  // When a cluster with an SSH tunnel is opened, fire the /test endpoint in the
  // background so the SOCKS proxy warms up and the tunnel pill shows quickly.
  let warmingId = $state<string | null>(null);
  let tunnelReady = $state(false);
  $effect(() => {
    const c = brokers.selected;
    tunnelReady = false;
    warmingId = null;
    if (!c?.ssh) return;
    const id = c.id;
    warmingId = id;
    let stale = false;
    void api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(id)}/test`, {})
      .then((r) => {
        if (!stale && warmingId === id) tunnelReady = r.ok;
      })
      .catch(() => {
        // silent — tunnel pill stays grey until a real op succeeds
      });
    return () => { stale = true; };
  });

  function clusterActions(): MenuItem[] {
    const cluster = selected;
    if (!cluster) return [];
    const actions: MenuItem[] = [];
    if (brokers.openClusters.length === 1) {
      actions.push({ label: `Close ${cluster.name}`, action: () => brokers.close(cluster.id) });
    }
    if (topicOpen) actions.push(
      { label: 'Test connection', action: () => void testConn(cluster) },
      { label: 'Edit…', action: () => openEdit(cluster) },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void removeCluster(cluster) },
    );
    return actions;
  }

  function openEdit(c: BrokerCluster) {
    editTarget = c;
    formOpen = true;
  }
  function openAdd() {
    editTarget = null;
    formOpen = true;
  }

  // ---- sidebar sections (grouping tree) ------------------------------------
  interface TreeNode {
    sec: ConnectionSection;
    items: BrokerCluster[];
    children: TreeNode[];
  }
  const byName = (a: BrokerCluster, b: BrokerCluster) => BROKER_TREE_COLLATOR.compare(a.name, b.name);

  const tree = $derived.by((): TreeNode[] => {
    const secsByParent = new Map<string | null, ConnectionSection[]>();
    for (let i = 0; i < brokers.sections.length; i++) {
      const s = brokers.sections[i];
      const k = s.parent_id ?? null;
      const list = secsByParent.get(k);
      if (list) list.push(s); else secsByParent.set(k, [s]);
    }
    const clustersBySec = new Map<string, BrokerCluster[]>();
    for (let i = 0; i < brokers.clusters.length; i++) {
      const c = brokers.clusters[i];
      if (!c.section_id) continue;
      const list = clustersBySec.get(c.section_id);
      if (list) list.push(c); else clustersBySec.set(c.section_id, [c]);
    }
    const walk = (parentId: string | null): TreeNode[] =>
      (secsByParent.get(parentId) ?? [])
        .sort((a, b) => a.position - b.position || BROKER_TREE_COLLATOR.compare(a.name, b.name))
        .map((sec) => ({
          sec,
          items: (clustersBySec.get(sec.id) ?? []).sort(byName),
          children: walk(sec.id),
        }));
    return walk(null);
  });
  const knownSectionIds = $derived(new Set(brokers.sections.map((s) => s.id)));
  const ungrouped = $derived(
    brokers.clusters.filter((c) => !c.section_id || !knownSectionIds.has(c.section_id)).sort(byName),
  );

  let collapsed = $state<Record<string, boolean>>({});
  let draggedClusterId = $state<string | null>(null);
  let draggedSectionId = $state<string | null>(null);
  // Right-click context menu (cluster row or section header) — routed through
  // the global ctxMenu overlay, which clamps into the viewport.
  function openMenu(e: MouseEvent, kind: 'cluster' | 'section', id: string): void {
    if (kind === 'cluster') {
      const c = brokers.clusters.find((x) => x.id === id);
      if (!c) return;
      ctxMenu.show(e, [
        { label: 'Open in tab', action: () => pick(c.id) },
        { label: 'Test', action: () => void testConn(c) },
        { label: 'Edit…', action: () => openEdit(c) },
        { label: 'Remove…', icon: 'trash', danger: true, action: () => void removeCluster(c) },
      ]);
    } else {
      const s = brokers.sections.find((x) => x.id === id);
      if (!s) return;
      ctxMenu.show(e, [
        { label: 'New sub-section', action: () => void manage(m => m.newSection(s.id)) },
        { label: 'Rename…', action: () => void manage(m => m.renameSec(s)) },
        { label: 'Delete…', danger: true, action: () => void manage(m => m.delSec(s)) },
      ]);
    }
  }

  function refreshClusters(): void {
    if (ws.currentId) void brokers.load(ws.currentId);
  }

  // Both move commands use null for the root of the sidebar tree.
  function onSectionDrop(sectionId: string | null): void {
    if (draggedClusterId) {
      const id = draggedClusterId;
      draggedClusterId = null;
      void manage(m => m.moveCluster(id, sectionId));
    } else if (draggedSectionId) {
      const src = draggedSectionId;
      draggedSectionId = null;
      void manage(m => m.reparent(src, sectionId));
    }
  }
</script>

<div class="brokers-root brokers-page">
<PageHeader
  class="cluster-head"
  title={selected ? label(selected) : 'Message Brokers'}
  subtitle={selected?.bootstrap_servers}
  more={clusterActions}
>
  {#snippet leading()}
    {#if selected}<span class="dot" style="background: {selected.color || 'var(--accent)'}"></span>{/if}
  {/snippet}
  {#snippet badge()}
    {#if selected}
      <EnvBadge env={selected.environment} />
      {#if selected.read_only}<Badge variant="outline" label="Read-only" />{/if}
      {#if selected.ssh}
        <Badge tone={tunnelReady ? 'ok' : 'neutral'} dot live={!tunnelReady} title={tunnelReady ? 'SSH tunnel connected' : 'SSH tunnel warming…'} label={tunnelReady ? 'Tunnel' : 'Connecting…'} />
      {/if}
    {/if}
  {/snippet}
  {#snippet actions()}
    {#if selected && !topicOpen}
      <button class="btn small danger" data-overflow="-1" onclick={() => removeCluster(selected)} title="Remove this cluster profile from Otto (topics on the broker are untouched)">Remove…</button>
      <button class="btn small" onclick={() => openEdit(selected)}>Edit</button>
      <button class="btn small" data-keep onclick={() => testConn(selected)} disabled={testing}>{testing ? 'Testing…' : 'Test'}</button>
    {/if}
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
  <ListDetail
    module="brokers"
    name="Clusters"
    open={phoneOpen && !!selected}
    onback={() => (phoneOpen = false)}
    empty={isEmpty || noWorkspace}
    legacy={{ w: 'brokers.sideW' }}
  >
    {#snippet list()}
      <ListPane
        count={brokers.clusters.length}
        primary={{ icon: 'plus', label: 'Add cluster', onclick: openAdd, testid: 'brokers-add-cluster' }}
        menu={() => [
          { label: 'New section…', icon: 'folder', action: () => void manage(m => m.newSection(null)) },
          { label: 'Refresh', icon: 'refresh', action: refreshClusters },
        ]}
        loading={waiting && noRows}
        error={noRows ? brokers.loadError : null}
        onretry={refreshClusters}
        testid="brokers-cluster-list"
      >
        <div class="cluster-list" role="tree" aria-label="Clusters">
          {#each tree as node (node.sec.id)}
            {@render sectionNode(node, 0)}
          {/each}

          <!-- Ungrouped doubles as the top-level / no-section drop target. With no
               sections at all it is just noise, so it only shows once a section
               exists (or while something is being dragged). -->
          {#if brokers.sections.length > 0 || draggedClusterId || draggedSectionId}
            <div
              role="group"
              aria-label="Ungrouped"
              class="side-section-head ungrouped"
              class:drop={draggedClusterId || draggedSectionId}
              ondragover={(e) => {
                if (draggedClusterId || draggedSectionId) e.preventDefault();
              }}
              ondrop={(e) => {
                e.preventDefault();
                onSectionDrop(null);
              }}
              title="Clusters with no section (drop here to remove from a section / make a section top-level)"
            >
              <span class="ssh-title">Ungrouped</span>
              {#if ungrouped.length > 0}<span class="ssh-count">{ungrouped.length}</span>{/if}
            </div>
          {/if}
          {#each ungrouped as c (c.id)}
            {@render clusterRow(c, 0)}
          {/each}
        </div>
      </ListPane>
    {/snippet}

    <main class="cluster-main">
      {#if brokers.goneNotice}<Notice title="Cluster deleted" ondismiss={() => (brokers.goneNotice = false)}>The cluster you had open was deleted on another device.</Notice>{/if}
      {#if brokers.openClusters.length > 1}
        <div class="tabstrip">
          <Tabs
            label="Open clusters"
            tabs={openClusterTabs}
            value={brokers.selectedId ?? ''}
            onchange={(id) => brokers.select(id)}
            idBase="brokers-open"
          >
            {#snippet trailing()}
              {#if selected}
                <button
                  class="icon-btn"
                  aria-label="Close {selected.name}"
                  title="Close {selected.name}"
                  onclick={() => brokers.close(selected.id)}
                >
                  <Icon name="x" size={12} />
                </button>
              {/if}
            {/snippet}
          </Tabs>
        </div>
      {/if}
      {#if selected}
        <div class="tabs">
          <Tabs label="Kafka cluster views" tabs={CLUSTER_VIEWS} value={tab} onchange={setTab} idBase="brokers-view" />
        </div>

        <div class="tab-body" role="tabpanel" id="brokers-view-panel-{tab}" aria-labelledby="brokers-view-tab-{tab}">
          {#key selected.id}
            {#if tab === 'overview'}
              <LazyMount lazy={OverviewTabLazy} what="cluster overview" variant="panel" props={{ clusterId: selected.id, onselecttab: setTab }} />
            {:else if tab === 'topics'}
              <LazyMount lazy={TopicsTabLazy} what="topics" variant="panel" props={{ cluster: selected, onreplayfrom: openReplayFrom, ontopic: (open: boolean) => (topicOpen = open), jumpTarget: topicJump }} />
            {:else if tab === 'groups'}
              <LazyMount lazy={GroupsTabLazy} what="consumer groups" variant="panel" props={{ cluster: selected, onjumptopic: jumpToTopic }} />
            {:else if tab === 'schema'}
              <LazyMount lazy={SchemaTabLazy} what="schemas" variant="panel" props={{ cluster: selected }} />
            {:else if tab === 'replay'}
              <LazyMount lazy={ReplayPanelLazy} what="replay" variant="panel" props={{ cluster: selected, prefill: replayPrefill }} />
            {:else if tab === 'alerts'}
              <LazyMount lazy={LagAlertsPanelLazy} what="lag alerts" variant="panel" props={{ cluster: selected }} />
            {/if}
          {/key}
        </div>
      {:else if noWorkspace}
        <EmptyState variant="page" icon="folder" title="No workspace selected" body="Choose a workspace in the sidebar to browse Kafka clusters." />
      {:else if isEmpty}
        <EmptyState
          variant="page"
          icon="box"
          title="Connect a Kafka cluster"
          body="Browse topics, peek messages, inspect consumer-group lag, and watch broker CPU / RAM."
          actionLabel="Add a cluster"
          actionIcon="plus"
          onaction={openAdd}
        />
      {:else if !waiting && brokers.clusters.length}
        <EmptyState variant="page" icon="box" title="Cluster unavailable" body="Choose a cluster from the list to continue." />
      {/if}
    </main>
  </ListDetail>
</PageBody>
</div>

{#snippet sectionNode(node: TreeNode, depth: number)}
  {@const isOpen = !collapsed[node.sec.id]}
  {@const toggle = () => (collapsed[node.sec.id] = !collapsed[node.sec.id])}
  <!-- A folder row of the tree: it folds, drags into another section and takes
       clusters dropped on it; ⋯ / right-click / long-press hold its menu. -->
  <div
    role="presentation"
    class="side-row has-twisty has-acts sec-head"
    class:drop={(draggedSectionId && draggedSectionId !== node.sec.id) || draggedClusterId}
    style:--side-depth={depth}
    draggable="true"
    ondragstart={(e) => {
      draggedSectionId = node.sec.id;
      e.stopPropagation();
    }}
    ondragend={() => (draggedSectionId = null)}
    ondragover={(e) => {
      if (draggedClusterId || (draggedSectionId && draggedSectionId !== node.sec.id)) e.preventDefault();
    }}
    ondrop={(e) => {
      e.preventDefault();
      e.stopPropagation();
      onSectionDrop(node.sec.id);
    }}
  >
    <button type="button" class="side-twisty" tabindex="-1" data-side-toggle aria-label="{isOpen ? 'Collapse' : 'Expand'} {node.sec.name}" title={isOpen ? 'Collapse' : 'Expand'} onclick={toggle}>
      <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
    </button>
    <button
      type="button"
      class="side-row-main"
      data-side-row
      role="treeitem"
      aria-level={depth + 1}
      aria-expanded={isOpen}
      aria-selected="false"
      onclick={toggle}
      oncontextmenu={(e) => openMenu(e, 'section', node.sec.id)}
      use:rowMenu
    >
      <Icon name="folder" size={14} />
      <span class="side-row-text"><span class="side-row-title sec-name" dir="auto">{node.sec.name}</span></span>
      {#if node.items.length > 0}<span class="side-row-trailing">{node.items.length}</span>{/if}
    </button>
    <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label="Actions for {node.sec.name}" title="More" onclick={(e) => openMenu(e, 'section', node.sec.id)}>
      <Icon name="more" size={14} />
    </button>
  </div>
  {#if isOpen}
    {#each node.children as child (child.sec.id)}
      {@render sectionNode(child, depth + 1)}
    {/each}
    {#each node.items as c (c.id)}
      {@render clusterRow(c, depth + 1)}
    {/each}
  {/if}
{/snippet}

{#snippet clusterRow(c: BrokerCluster, depth: number)}
  {@const sel = brokers.selectedId === c.id}
  <!-- The row drags into a section; it opens the cluster, and ⋯ / right-click /
       long-press hold its menu. -->
  <div
    role="presentation"
    class="side-row has-acts cluster"
    class:selected={sel}
    style:--side-depth={depth}
    draggable="true"
    ondragstart={(e) => {
      draggedClusterId = c.id;
      e.stopPropagation();
    }}
    ondragend={() => (draggedClusterId = null)}
  >
    <button
      type="button"
      class="side-row-main"
      data-side-row
      role="treeitem"
      aria-level={depth + 1}
      aria-selected={sel}
      title={label(c)}
      onclick={() => pick(c.id)}
      oncontextmenu={(e) => openMenu(e, 'cluster', c.id)}
      use:rowMenu
    >
      <span class="dot" style="background: {c.color || 'var(--accent)'}"></span>
      <span class="side-row-text"><span class="side-row-title cn" dir="auto">{label(c)}</span></span>
      <span class="side-row-trailing"><EnvBadge env={c.environment} /></span>
    </button>
    <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label="Actions for {label(c)}" title="More" onclick={(e) => openMenu(e, 'cluster', c.id)}>
      <Icon name="more" size={14} />
    </button>
  </div>
{/snippet}


{#if formOpen}
  <LazyMount lazy={ClusterFormLazy} what="cluster form" quiet onerror={() => (formOpen = false)} props={{ cluster: editTarget, onclose: () => (formOpen = false) }} />
{/if}

<style>
  .brokers-root {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  /* A drop target while a cluster or section is dragged. */
  .sec-head.drop,
  .ungrouped.drop {
    background: var(--accent-soft);
  }
  .ungrouped {
    margin-block-start: 8px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: none;
  }
  .cluster-main {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .tabstrip {
    background: var(--surface);
    flex: none;
  }
  .tabs {
    flex: none;
  }
  /* The panels size themselves to the tab body (height: 100%) and scroll
     inside; the body itself scrolls only when a panel's guaranteed minimum (the
     topics grid, the message panes) doesn't fit — e.g. a phone in landscape —
     so those rows stay reachable instead of being clipped. No height query. */
  .tab-body {
    flex: 1;
    min-height: 0;
    overflow-x: hidden;
    overflow-y: auto;
  }
</style>
