<script lang="ts">
  // Containers module: native Docker container management inside Otto backed
  // by `otto-containers` (`/api/v1/containers/*`).
  //
  // Single `PageHeader` with engine/context status pill, inline segmented tabs
  // (Containers · Images · Volumes · Networks), one `.primary` Run… action,
  // and secondary actions (Switch Context, Pull image, System Prune) in `⋯`.
  import { untrack } from 'svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import Modal from '../../lib/components/Modal.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ContainersList from './ContainersList.svelte';
  import ContainerDetail from './ContainerDetail.svelte';
  import { ContainersController } from './containersStore.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { buildContainerCommands } from '../../lib/uiCommands/containers';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { buildOfflineDetail, engineKindLabel, runtimeStateInfo } from './containers-util';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { RunContainerResp } from '../../lib/api/types/containers';

  // Loaded on first open / tab selection so `page:containers` ships only the
  // default Containers view in its initial bundle (A03).
  const EngineCapacityModal = lazyComponent(() => import('./EngineCapacityModal.svelte'));
  const RunContainerModal = lazyComponent(() => import('./RunContainerModal.svelte'));
  const ImagesTab = lazyComponent(() => import('./ImagesTab.svelte'));
  const VolumesTab = lazyComponent(() => import('./VolumesTab.svelte'));
  const NetworksTab = lazyComponent(() => import('./NetworksTab.svelte'));

  const ctrl = new ContainersController();
  const isPageActive = usePageActive();

  let runContextKey = $state('');
  let capacityOpen = $state(false);
  let runModalOpen = $state(false);
  let runInitialImage = $state('');

  const selectedContainer = $derived(ctrl.selectedContainer);
  const reachableFallback = $derived(ctrl.reachableFallback);
  const emptyContainersPage = $derived(
    !!ctrl.status?.available &&
      ctrl.activeTab === 'containers' &&
      !ctrl.containersLoading &&
      !ctrl.containersError &&
      ctrl.containers.length === 0,
  );
  // Phone: the list is the page; a tapped container is pushed ("‹ Containers").
  const phoneOpen = $derived(ctrl.phoneDetailOpen && !!selectedContainer);
  const showPhoneDetail = $derived(viewport.navDrawer && ctrl.activeTab === 'containers' && phoneOpen);

  function openRunModal(initialImage = ''): void {
    runContextKey = ctrl.activeContextKey;
    runInitialImage = initialImage;
    runModalOpen = true;
  }

  function closeRunModal(): void {
    runModalOpen = false;
    runInitialImage = '';
  }

  function onRunCreated(resp: RunContainerResp): void {
    closeRunModal();
    if (ctrl.activeContextKey !== runContextKey) return;
    ctrl.setActiveTab('containers');
    ctrl.invalidateUsage();
    ctrl.selectContainer(resp.id, viewport.navDrawer);
    void Promise.all([ctrl.refreshStatusOnly(), ctrl.loadContainers()]);
  }

  function moreItems(): MenuItem[] {
    const items: MenuItem[] = [];
    const rt = ctrl.runtime;
    if (rt?.installed) {
      const rtState = runtimeStateInfo(rt);
      const rtItems: MenuItem[] = [];
      if (!rt.running && rt.can_start) {
        rtItems.push({
          label: ctrl.runtimeBusy === 'start' ? 'Starting Kiri runtime…' : 'Start Kiri runtime',
          icon: 'play',
          disabled: ctrl.runtimeBusy !== null,
          hint: rtState.label,
          action: () => void ctrl.startRuntime(),
        });
      }
      if (rt.running || rt.daemon_reachable) {
        rtItems.push({
          label: ctrl.runtimeBusy === 'restart' ? 'Restarting Kiri runtime…' : 'Restart Kiri runtime',
          icon: 'refresh',
          disabled: ctrl.runtimeBusy !== null,
          action: () => void ctrl.restartRuntime(),
        });
      }
      if (rt.can_stop && (rt.running || rt.daemon_reachable)) {
        rtItems.push({
          label: 'Stop Kiri runtime…',
          icon: 'stop',
          danger: true,
          disabled: ctrl.runtimeBusy !== null,
          action: () => void ctrl.stopRuntime(),
        });
      }
      if (rtItems.length > 0) {
        items.push({
          label: 'Kiri runtime',
          icon: 'zap',
          hint: rtState.label,
          children: rtItems,
        });
      }
    } else if (rt?.can_install) {
      items.push({
        label: isInstallingKiri ? 'Installing Kiri runtime…' : 'Install Kiri runtime…',
        icon: 'download',
        disabled: ctrl.runtimeBusy !== null || isInstallingKiri,
        action: () => void ctrl.installRuntime(true),
      });
    }
    if (ctrl.contexts.length > 0) {
      items.push({
        label: 'Switch context',
        icon: 'server',
        children: ctrl.contexts.map((ctx) => ({
          label: ctx.name,
          checked: ctx.is_active,
          hint: ctx.reachable ? engineKindLabel(ctx.engine_kind) : 'offline',
          title: ctx.socket_path,
          action: () => void ctrl.handleSelectContext(ctx),
        })),
      });
    }
    if (ctrl.status?.available) {
      if (items.length > 0) items.push({ separator: true });
      items.push(
        { label: 'Engine capacity…', icon: 'gauge', action: () => capacityOpen = true },
        { label: 'Pull image…', icon: 'download', action: () => void ctrl.pullImagePrompt() },
        { separator: true },
        { label: 'System prune…', icon: 'trash', danger: true, action: () => void ctrl.handleSystemPrune() },
      );
    }
    return items;
  }

  $effect(() => {
    untrack(() => {
      void ctrl.refreshActiveTab();
    });
    return () => ctrl.dispose();
  });

  $effect(() => {
    if (!isPageActive()) return;
    return registry.register(
      'containers',
      buildContainerCommands({
        containers: ctrl.containers,
        contexts: ctrl.contexts,
        runtime: ctrl.runtime,
        available: !!ctrl.status?.available,
        openTab: (tab) => ctrl.switchTab(tab),
        selectContainer: (id, dt) => {
          ctrl.setActiveTab('containers');
          ctrl.selectContainer(id, viewport.navDrawer, dt);
        },
        openRunModal: () => openRunModal(),
        pullImage: () => void ctrl.pullImagePrompt(),
        refresh: () => void ctrl.refreshActiveTab(),
        systemPrune: () => void ctrl.handleSystemPrune(),
        selectContext: (ctx) => void ctrl.handleSelectContext(ctx),
        startRuntime: () => void ctrl.startRuntime(),
        stopRuntime: () => void ctrl.stopRuntime(),
        restartRuntime: () => void ctrl.restartRuntime(),
      }),
    );
  });

  const eventTarget = $derived(ctrl.status?.available ? ctrl.status.target : null);
  $effect(() => {
    if (!isPageActive() || !eventTarget || ctrl.activeTab !== 'containers') return;
    let since = Math.floor(Date.now() / 1000) - 2;
    let refreshed = Date.now();
    const poller = pollWhileVisible(async (signal) => {
      const next = await ctrl.updateLifecycle(since, refreshed, signal);
      if (!next) return false;
      since = next.since;
      refreshed = next.refreshed;
      return true;
    }, { ms: 3500, immediate: false });
    return () => poller.stop();
  });

  const engineLabel = $derived(ctrl.status ? engineKindLabel(ctrl.status.engine_kind) : 'Docker');
  const canStartKiri = $derived(!!ctrl.runtime?.installed && ctrl.runtime.can_start && !ctrl.runtime.running);
  const canInstallKiri = $derived(!!ctrl.runtime && !ctrl.runtime.installed && !!ctrl.runtime.can_install);
  const isInstallingKiri = $derived(ctrl.runtimeBusy === 'install' || !!ctrl.runtime?.installing);
  const hasOfflinePrimaryKiri = $derived(canStartKiri || canInstallKiri || isInstallingKiri);
  const vmAsleep = $derived(ctrl.status?.vm?.state?.toLowerCase() === 'asleep');
  const badgeLabel = $derived.by(() => {
    const st = ctrl.status;
    if (!st) return '';
    const count = vmAsleep ? 'Asleep' : `${st.containers_running} running`;
    return viewport.isPhone ? count : `${engineLabel} · ${count}`;
  });
  const badgeTitle = $derived.by(() => {
    const st = ctrl.status;
    if (!st) return '';
    const parts = [engineLabel, `Context ${st.active_context} (${st.socket_path})`];
    if (st.engine_version) parts.push(`v${st.engine_version}`);
    if (st.vm?.memory_used_bytes != null) {
      const used = formatBytes(st.vm.memory_used_bytes);
      const ceil = st.vm.memory_ceiling_bytes != null ? ` / ${formatBytes(st.vm.memory_ceiling_bytes)}` : '';
      parts.push(`VM ${used}${ceil}`);
    }
    return parts.join(' · ');
  });
  const offlineDetail = $derived(
    ctrl.status ? buildOfflineDetail(ctrl.status, ctrl.runtime, ctrl.runtimeError) : '',
  );
</script>

<div class="ct-page" data-testid="containers-page">
  {#if ctrl.unavailable}
    <PageHeader title="Containers" />
    <EmptyState
      variant="page"
      icon="box"
      title="Containers console isn’t available"
      body="This daemon doesn’t serve /containers/* yet. Update Otto (or restart the daemon after upgrading) and reopen this page."
    />
  {:else if !ctrl.status && ctrl.statusError}
    <PageHeader title="Containers" />
    <LoadState
      variant="page"
      what="containers"
      error={ctrl.statusError}
      empty
      onretry={() => void ctrl.refreshActiveTab()}
    />
  {:else if !ctrl.status}
    <PageHeader title="Containers" />
    <div class="ct-boot">
      <Skeleton rows={5} height={44} />
    </div>
  {:else if !ctrl.status.available}
    <PageHeader
      title="Containers"
      more={ctrl.contexts.length > 0 || ctrl.runtime?.installed || ctrl.runtime?.can_install ? moreItems : undefined}
    >
      {#snippet badge()}
        <Badge tone="warn" label="Offline" dot title={ctrl.status?.socket_path} />
      {/snippet}
    </PageHeader>
    <LoadState
      variant="page"
      what="containers"
      errorTitle={`${engineLabel} isn’t running`}
      error={offlineDetail}
      empty
      onretry={() => void ctrl.refreshActiveTab()}
    >
      {#snippet errorActions()}
        {#if canStartKiri}
          <button
            type="button"
            class="btn primary"
            disabled={ctrl.runtimeBusy !== null}
            onclick={() => void ctrl.startRuntime()}
          >
            <Icon name="play" size={13} />
            {ctrl.runtimeBusy === 'start' ? 'Starting Kiri…' : 'Start Kiri runtime'}
          </button>
        {:else if canInstallKiri || isInstallingKiri}
          <button
            type="button"
            class="btn primary"
            disabled={ctrl.runtimeBusy !== null || isInstallingKiri}
            onclick={() => void ctrl.installRuntime(true)}
          >
            <Icon name="download" size={13} />
            {isInstallingKiri ? (ctrl.runtime?.install_progress || 'Installing Kiri…') : 'Install & Start Kiri'}
          </button>
        {/if}
        {#if reachableFallback}
          <button
            type="button"
            class="btn"
            class:primary={!hasOfflinePrimaryKiri}
            disabled={ctrl.switchingContext || ctrl.runtimeBusy !== null}
            onclick={() => void ctrl.handleSelectContext(reachableFallback)}
          >
            <Icon name="server" size={13} />
            Switch to {reachableFallback.name}
          </button>
        {/if}
      {/snippet}
    </LoadState>
  {:else}
    <PageHeader
      title={showPhoneDetail && selectedContainer ? selectedContainer.name : 'Containers'}
      subtitle={showPhoneDetail ? undefined : ctrl.status.active_context}
      more={moreItems}
    >
      {#snippet badge()}
        {#if !showPhoneDetail && ctrl.status}
          <Badge
            tone={vmAsleep ? 'info' : ctrl.status.containers_running ? 'ok' : 'neutral'}
            testid="container-count"
            label={badgeLabel}
            dot
            live={!vmAsleep && ctrl.status.containers_running > 0}
            title={badgeTitle}
          />
        {/if}
      {/snippet}

      {#snippet tabs()}
        {#if !showPhoneDetail}
          <div class="segmented" role="tablist" aria-label="Containers sections">
            <button
              type="button"
              role="tab"
              class:active={ctrl.activeTab === 'containers'}
              aria-selected={ctrl.activeTab === 'containers'}
              tabindex={ctrl.activeTab === 'containers' ? 0 : -1}
              onkeydown={onTabKey}
              onclick={() => ctrl.switchTab('containers')}
            >
              Containers
            </button>
            <button
              type="button"
              role="tab"
              class:active={ctrl.activeTab === 'images'}
              aria-selected={ctrl.activeTab === 'images'}
              tabindex={ctrl.activeTab === 'images' ? 0 : -1}
              onkeydown={onTabKey}
              onclick={() => ctrl.switchTab('images')}
            >
              Images
            </button>
            <button
              type="button"
              role="tab"
              class:active={ctrl.activeTab === 'volumes'}
              aria-selected={ctrl.activeTab === 'volumes'}
              tabindex={ctrl.activeTab === 'volumes' ? 0 : -1}
              onkeydown={onTabKey}
              onclick={() => ctrl.switchTab('volumes')}
            >
              Volumes
            </button>
            <button
              type="button"
              role="tab"
              class:active={ctrl.activeTab === 'networks'}
              aria-selected={ctrl.activeTab === 'networks'}
              tabindex={ctrl.activeTab === 'networks' ? 0 : -1}
              onkeydown={onTabKey}
              onclick={() => ctrl.switchTab('networks')}
            >
              Networks
            </button>
          </div>
        {/if}
      {/snippet}

      {#snippet actions()}
        <!-- The Containers tab's list pane carries Run and Refresh (one place each). -->
        {#if ctrl.activeTab !== 'containers'}
          <button
            type="button"
            class="icon-btn"
            data-overflow="-1"
            data-icon="refresh"
            aria-label="Refresh"
            title="Refresh"
            onclick={() => void ctrl.refreshActiveTab()}
          >
            <Icon name="refresh" size={14} />
          </button>
          <button type="button" class="btn small primary" onclick={() => openRunModal()}>
            <Icon name="play" size={12} /> Run…
          </button>
        {/if}
      {/snippet}
    </PageHeader>

    {#if ctrl.activeTab === 'containers'}
      <PageBody width="full" padded={false} fill>
        <LoadState
          variant="page"
          what="containers"
          loading={ctrl.containersLoading}
          error={ctrl.containersError}
          empty={ctrl.containers.length === 0}
          onretry={() => void ctrl.loadContainers()}
        >
          {#snippet emptyView()}
            <EmptyState
              variant="page"
              icon="box"
              title="No containers yet"
              body={`Run an image or start a Docker Compose project in ${engineLabel} to manage containers, logs, shells, and live stats here.`}
              actionLabel="Run container…"
              actionIcon="play"
              onaction={() => openRunModal()}
            />
          {/snippet}

          <ListDetail module="containers" name="Containers" open={phoneOpen} onback={() => ctrl.setPhoneDetailOpen(false)}>
            {#snippet list()}
              <ContainersList
                containers={ctrl.containers}
                truncated={ctrl.containersTruncated}
                selectedId={ctrl.selectedId}
                busyIds={ctrl.busyIds}
                busyStacks={ctrl.busyStacks}
                onselect={(id) => ctrl.selectContainer(id, viewport.navDrawer)}
                onopentab={(id, dt) => ctrl.selectContainer(id, viewport.navDrawer, dt)}
                onaction={(c, act) => void ctrl.handleContainerAction(c, act)}
                onstackaction={(proj, act) => void ctrl.handleStackAction(proj, act)}
                onopenrun={() => openRunModal()}
                onrefresh={() => void ctrl.refreshActiveTab()}
              />
            {/snippet}

            {#if selectedContainer}
              {#key ctrl.activeContextKey}
                <ContainerDetail
                  container={selectedContainer}
                  inventory={ctrl.containers}
                  contextKey={ctrl.activeContextKey}
                  tab={ctrl.detailTab}
                  busy={ctrl.busyIds.has(selectedContainer.id)}
                  dockerCliAvailable={ctrl.status.docker_cli_available}
                  refreshTick={ctrl.detailRefreshTick}
                  ontabchange={(t) => ctrl.setDetailTab(t)}
                  onaction={(c, act) => void ctrl.handleContainerAction(c, act)}
                />
              {/key}
            {/if}
          </ListDetail>
        </LoadState>
      </PageBody>
    {:else}
      <PageBody width="full">
        {#if ctrl.activeTab === 'images'}
          <LazyMount
            lazy={ImagesTab}
            what="images"
            variant="panel"
            props={{
              images: ctrl.images,
              usageUnknown: ctrl.imagesUsageUnknown,
              loading: ctrl.imagesLoading,
              error: ctrl.imagesError,
              pulling: ctrl.pulling,
              pullJob: ctrl.pullJob,
              contextKey: ctrl.activeContextKey,
              contextLabel: ctrl.activeContextLabel,
              onrefresh: () => void ctrl.loadImages(),
              onreview: () => ctrl.handleSystemPrune('images'),
              onpull: () => void ctrl.pullImagePrompt(),
              oncancelpull: () => ctrl.cancelImagePull(),
              onretrypull: (ref: string) => void ctrl.startImagePull(ref),
              ondismisspull: () => ctrl.dismissImagePull(),
              onrunimage: (ref: string) => openRunModal(ref),
            }}
          />
        {:else if ctrl.activeTab === 'volumes'}
          <LazyMount
            lazy={VolumesTab}
            what="volumes"
            variant="panel"
            props={{
              volumes: ctrl.volumes,
              loading: ctrl.volumesLoading,
              error: ctrl.volumesError,
              contextKey: ctrl.activeContextKey,
              contextLabel: ctrl.activeContextLabel,
              onrefresh: () => void ctrl.loadVolumes(),
              onreview: () => ctrl.handleSystemPrune('volumes'),
            }}
          />
        {:else if ctrl.activeTab === 'networks'}
          <LazyMount
            lazy={NetworksTab}
            what="networks"
            variant="panel"
            props={{
              networks: ctrl.networks,
              loading: ctrl.networksLoading,
              error: ctrl.networksError,
              contextKey: ctrl.activeContextKey,
              contextLabel: ctrl.activeContextLabel,
              onrefresh: () => void ctrl.loadNetworks(),
              onreview: () => ctrl.handleSystemPrune('networks'),
            }}
          />
        {/if}
      </PageBody>
    {/if}
  {/if}
</div>

{#if capacityOpen && ctrl.status?.available}
  <LazyMount
    lazy={EngineCapacityModal}
    what="engine capacity"
    quiet
    onerror={() => capacityOpen = false}
    props={{ st: ctrl.status, contextLabel: ctrl.activeContextLabel, onclose: () => capacityOpen = false }}
  />
{/if}

{#if ctrl.recovery}
  {@const recovery = ctrl.recovery}
  <Modal title={`Restore ${recovery.project}`} width={600} dismissable={!!recovery.failed} onclose={() => (ctrl.recovery = null)}>
    <p use:announceShown={{ text: recovery.stage, assertive: recovery.failed }}>{recovery.stage}</p>
    {#if recovery.failed}
      <h3>Before startup</h3>
      {#each Object.entries(recovery.logs) as [id, text]}
        <details>
          <summary>{ctrl.containers.find((c) => c.id === id)?.name || id}</summary>
          <pre class="ct-snapshot" dir="ltr">{text || 'No log output.'}</pre>
        </details>
      {/each}
    {/if}
    {#snippet footer()}
      {#if recovery.failed}
        <button type="button" class="btn" onclick={() => ctrl.recovery = null}>Close</button>
      {:else}
        <button type="button" class="btn" onclick={() => ctrl.cancelRecovery(recovery.project)}>Stop waiting</button>
      {/if}
    {/snippet}
  </Modal>
{/if}

{#if runModalOpen}
  <LazyMount
    lazy={RunContainerModal}
    what="the Run dialog"
    quiet
    onerror={closeRunModal}
    props={{ contextKey: runContextKey, engineArch: ctrl.status?.arch, initialImage: runInitialImage, onclose: closeRunModal, oncreated: onRunCreated }}
  />
{/if}

<style>
  .ct-snapshot { overflow: auto; max-block-size: 36vh; font-size: var(--fs-s); }
  .ct-page {
    block-size: 100%;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .ct-boot {
    padding: 18px 20px;
  }
</style>
