<script lang="ts">
  const K8S_TIME_FMT = getDateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtLoadedAt = (ms: number | null): string => { if (!ms || !Number.isFinite(ms)) return ''; const d = new Date(ms); return Number.isNaN(d.getTime()) ? '' : K8S_TIME_FMT.format(d); };
  import { rightPanel } from '../../lib/stores/rightPanel.svelte'; import { getDateTimeFormat } from '../../lib/intlCache';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { actionOperation, readOperation } from './permissions';
  // Cluster, resource kind and selected row are routed. Filters and the row
  // cache live in the store, and ListDetail adapts the workspace for phones.
  import { untrack } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import type { K8sDrawerTab } from '../../lib/stores/k8s.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import CustomizeViewButton, { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { clusterViewPrefs } from './clusterViewPrefs';
  import { toasts } from '../../lib/toast.svelte';
  import { keyContext } from '../../lib/keys';
  import { api } from '../../lib/api/client';
  import { k8sApi } from '../../lib/api/k8s';
  import type { K8sCluster, K8sResourceKind, K8sRow } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import NamespacePicker from './NamespacePicker.svelte';
  import ResourceTable from './ResourceTable.svelte';
  import type { ActionDef } from './actions';
  import { actionsFor, isActionPending, runAction } from './actions';
  import { chooseK9sMode, k9sModeItems, type K9sMode } from './k9sLaunch';
  import { formatAge, kindDef, visibleKinds, type KindDef } from './k8s-util';
  import { buildRowMenuItems } from './resourceRelations';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import K8sViewSwitch from './K8sViewSwitch.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import SideSection from '../../lib/components/side/SideSection.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { monitorPath } from '../../lib/k8s/viewState';
  import { SINGLE_KEYS, SINGLE_KEYS_PREF, inWorkspace } from './workspaceKeys';
  import { lsGet, lsSet } from '../../lib/storage';
  import { now } from '../../lib/stores/now.svelte';
  import SettingToggle from '../settings/SettingToggle.svelte';

  const ScaleDialogLazy = lazyComponent(() => import('./ScaleDialog.svelte'));
  const SyncDialogLazy = lazyComponent(() => import('./SyncDialog.svelte'));
  const InstallPanelLazy = lazyComponent(() => import('./InstallPanel.svelte'));
  const ResourceDrawerLazy = lazyComponent(() => import('./ResourceDrawer.svelte'));

  interface Props {
    cluster: K8sCluster;
  }
  let { cluster }: Props = $props();

  function can(operation: string, ns = k8s.selected?.ns || k8s.namespace): boolean {
    const cap = ['exec', 'apply', 'scale', 'restart', 'delete', 'k9s'].includes(operation) ? 'edit' : 'view';
    if (ns) {
      const child = `namespace:${ns}`;
      if (resourceAccess.get('k8s_cluster', cluster.id, child)) {
        return resourceAccess.can('k8s_cluster', cluster.id, operation, 'kubernetes', cap, child);
      }
      // In legacy mode cluster scope governs every namespace without per-namespace RBAC fetches.
      if (resourceAccess.get('k8s_cluster', cluster.id)?.mode === 'legacy') {
        return resourceAccess.can('k8s_cluster', cluster.id, operation, 'kubernetes', cap);
      }
    }
    return resourceAccess.can('k8s_cluster', cluster.id, operation, 'kubernetes', cap, ns ? `namespace:${ns}` : undefined);
  }
  function canAction(action: ActionDef, row: K8sRow): boolean {
    const ns = action.id.startsWith('argocd_') ? '' : row.namespace;
    return can(actionOperation(action.id), ns);
  }
  const canEdit = $derived(['exec', 'apply', 'scale', 'restart', 'delete'].some(op => can(op)));
  const canK9s = $derived(resourceAccess.can('k8s_cluster', cluster.id, 'k9s', 'kubernetes', 'edit'));
  // Load only cluster scope + active selected namespace + currently inspected
  // row namespace on demand (never fan out 50–300 per-namespace RBAC checks
  // across every row in `k8s.rows`).
  $effect(() => {
    void resourceAccess.load('k8s_cluster', cluster.id);
    if (k8s.namespace) void resourceAccess.load('k8s_cluster', cluster.id, `namespace:${k8s.namespace}`);
    if (k8s.selected?.ns && k8s.selected.ns !== k8s.namespace) {
      void resourceAccess.load('k8s_cluster', cluster.id, `namespace:${k8s.selected.ns}`);
    }
  });
  $effect(() => {
    const access = resourceAccess.get('k8s_cluster', cluster.id);
    if (access?.mode === 'enforced' && !k8s.namespace && k8s.namespaces.length && !can(readOperation(k8s.kind), '')) {
      const linked = k8s.selected?.ns;
      const target = linked && k8s.namespaces.some((n) => n.name === linked) ? linked : k8s.namespaces[0].name;
      untrack(() => k8s.setNamespace(target, !!linked && linked === target));
    }
  });
  const isAdmin = $derived(auth.can('kubernetes', 'admin'));
  const kinds = $derived(visibleKinds(k8s.caps));
  const kind = $derived(k8s.kind);
  const def = $derived(kindDef(kind));
  const clusterScoped = $derived(!!def.clusterScoped);
  const allNs = $derived(k8s.namespace === '' && !clusterScoped);
  const sel = $derived(k8s.selected);
  const selRow = $derived(k8s.selectedRow);
  const rowsForKey = $derived(k8s.rowsKey === k8s.currentKey ? k8s.rows : []);

  rightPanel.inspect('kubernetes', () => ({
    kind: 'pod', cluster: cluster.name,
    pod: !activeK9s && kind === 'pods' && cluster.id === k8s.clusterId && k8s.rowsKey === k8s.currentKey ? selRow : null,
  }));
  let filterEl = $state<HTMLInputElement | null>(null);
  let nsPicker = $state<NamespacePicker | null>(null);
  let resourceTable = $state<ResourceTable | null>(null);
  let hintsOpen = $state(false);
  /** The workspace root: shortcuts act only while focus is inside it. */
  let wspEl: HTMLDivElement | undefined = $state();
  /** Single-key shortcuts on/off (per device; the ? sheet has the switch). */
  let singleKeys = $state(lsGet(SINGLE_KEYS_PREF) !== '0');
  let k9sInstallOpen = $state(false);
  let k9sOpening = $state(false);
  let scaleFor = $state<{ row: K8sRow; def: ActionDef; kind: K8sResourceKind } | null>(null);
  let scaleBusy = $state(false);
  let syncFor = $state<{ row: K8sRow; def: ActionDef; kind: K8sResourceKind } | null>(null);
  let syncBusy = $state(false);
  /** Set by the `s` shortcut so the drawer's Terminal tab opens the shell at once. */
  let autoExec = $state(false);

  // The cluster opens on its resource table; Back reveals the kinds on phones.
  let phoneOpen = $state(true);

  // --- routing helpers ----------------------------------------------------------
  const base = $derived(`kubernetes/${encodeURIComponent(cluster.id)}`);
  function goKind(k: K8sResourceKind): void {
    autoExec = false;
    phoneOpen = true;
    router.go(`${base}/${k}`);
  }
  /** `exec` = open the pod's shell straight away (the `s` key / "Shell" menu
   *  item). One-shot: every other open clears it, so moving through rows with
   *  j/k while the drawer sits on Terminal never opens a shell unasked. */
  function openRow(r: K8sRow, tab?: K8sDrawerTab, exec = false): void { autoExec = exec;
    inspected = null;
    k8s.transientDrawerTab = null;
    // A single click can change the selection without changing the URL.
    // Switch the drawer target before any tab action, even on a same-hash open.
    k8s.select({ ns: r.namespace, name: r.name }, tab);
    router.go(`${base}/${kind}/${encodeURIComponent(r.namespace || '-')}/${encodeURIComponent(r.name)}`);
  }
  function openPod(podNs: string, pod: string, tab?: K8sDrawerTab): void {
    openResource('pods', podNs, pod, tab);
  }
  function openResource(targetKind: K8sResourceKind, targetNs: string, targetName: string, tab: K8sDrawerTab = 'overview'): void {
    autoExec = false;
    k8s.setTransientTab(tab, { ns: targetNs, name: targetName });
    if (targetNs && targetNs !== k8s.namespace && k8s.namespace !== '') k8s.setNamespace(targetNs);
    router.go(`${base}/${targetKind}/${encodeURIComponent(targetNs || '-')}/${encodeURIComponent(targetName)}`);
  }
  function showInPods(targetNs: string, selector: string, workloadName: string): void {
    autoExec = false;
    if (targetNs && targetNs !== k8s.namespace) k8s.setNamespace(targetNs);
    k8s.presetFilter(cluster.id, 'pods', selector ? `label:${selector}` : workloadName);
    router.go(`${base}/pods`);
  }
  function closeDrawer(): void {
    autoExec = false;
    // A single click selects WITHOUT touching the URL, so navigating to the
    // kind route alone is a no-op when nothing deeper was ever routed to —
    // clear the selection explicitly as well.
    k8s.select(null);
    router.go(`${base}/${kind}`);
  }
  /** Console → Monitor with this workload's row expanded (K-2). */
  function openInMonitor(wlNs: string, workload: string): void {
    k8s.saveMonitorUi(cluster.id, { expanded: `${wlNs}/${workload}`, filter: workload });
    router.go(monitorPath(cluster.id));
  }
  // KS-4: re-read drawer detail shortly after an action lands.
  let drawerNonce = $state(0);
  let drawerTimer: ReturnType<typeof setTimeout> | null = null;
  function afterAction(): void {
    void k8s.loadResources(true);
    if (drawerTimer) clearTimeout(drawerTimer);
    drawerTimer = setTimeout(() => { drawerTimer = null; drawerNonce += 1; }, 1500);
  }
  $effect(() => () => {
    if (drawerTimer) clearTimeout(drawerTimer);
  });
  // K-1: the filter + drawer tab are remembered per cluster (and per kind for
  // the filter), so they survive a module switch, the Monitor and a reload.
  $effect(() => {
    void k8s.filter;
    void k8s.drawerTab;
    untrack(() => k8s.rememberConsoleUi());
  });
  function switchCluster(id: string): void {
    if (id && id !== cluster.id) router.go(`kubernetes/${encodeURIComponent(id)}`);
  }
  /** The cluster switcher: the header's menu button (redesign.md "HeaderChrome"). */
  function pickCluster(e: MouseEvent): void {
    ctxMenu.show(e, k8s.clusters.map((c) => ({ label: c.name, checked: c.id === cluster.id, action: () => switchCluster(c.id) })), { filter: k8s.clusters.length > 8, filterPlaceholder: 'Find a cluster' });
  }

  // --- data loading ---------------------------------------------------------------
  // Reload whenever (cluster, kind, namespace) changes; the load itself is
  // untracked so store writes during the fetch can't re-trigger it.
  $effect(() => {
    void k8s.currentKey;
    if (!k8s.clusterId) return;
    untrack(() => void k8s.loadResources());
  });
  $effect(() => {
    void k8s.autoRefresh;
    untrack(() => k8s.startAutoRefresh());
    return () => k8s.stopAutoRefresh();
  });
  // Kinds that need a capability that's gone (or a CRD kind on a cluster
  // without it) fall back to pods.
  $effect(() => {
    const ks = kinds;
    const k = kind;
    if (k8s.caps && !ks.some((x) => x.id === k)) untrack(() => goKind('pods'));
  });

  // --- actions --------------------------------------------------------------------
  async function doAction(a: ActionDef, r: K8sRow): Promise<void> {
    if (!canAction(a, r)) return;
    if (a.needs === 'scale') {
      scaleFor = { row: r, def: a, kind };
      return;
    }
    if (a.needs === 'sync') {
      syncFor = { row: r, def: a, kind };
      return;
    }
    const resp = await runAction(cluster.id, kind, r, a);
    if (resp?.output && a.id === 'rollout_status') toasts.info('Rollout status', resp.output);
    if (resp) afterAction();
  }

  function rowMenu(e: MouseEvent | KeyboardEvent, r: K8sRow): void {
    if (r.namespace) void resourceAccess.load('k8s_cluster', cluster.id, `namespace:${r.namespace}`);
    ctxMenu.show(e, buildRowMenuItems({
      kind,
      row: r,
      can,
      actions: actionsFor(kind, r).filter((a) => canAction(a, r)),
      isBusy: (id) => isActionPending(cluster.id, kind, r.namespace, r.name, id),
      onOpenRow: (tab, exec = false) => openRow(r, tab, exec),
      onOpenResource: openResource,
      onAction: (a) => void doAction(a, r),
    }));
  }
  // --- k9s -------------------------------------------------------------------------
  const activeK9s = $derived(
    k8s.k9sSession && k8s.k9sSession.clusterId === cluster.id ? k8s.k9sSession : null,
  );
  let k9sLaunchSeq = 0;

  async function openK9s(mode: K9sMode = {}): Promise<void> {
    if (!canK9s || k9sOpening) return;
    if (!k8s.status?.k9s.installed) {
      if (isAdmin) k9sInstallOpen = true;
      else toasts.warn('k9s is not installed', 'Ask an Otto admin to install it from the Kubernetes overview.');
      return;
    }
    const wsId = ws.currentId;
    if (!wsId) {
      toasts.error(NO_WORKSPACE, 'The k9s session is attached to a workspace.');
      return;
    }
    const targetClusterId = cluster.id;
    const targetNamespace = k8s.namespace;
    const accessRev = k8s.accessRevision;
    const launchSeq = ++k9sLaunchSeq;
    k9sOpening = true;
    try {
      const s = await k8sApi.k9s(targetClusterId, { workspace_id: wsId, ns: targetNamespace || null, ...mode });
      // UX #89: if the user switched clusters (or access changed) while k9s
      // was starting, tear down the orphaned session instead of displaying it
      // under the new cluster's label.
      if (
        launchSeq !== k9sLaunchSeq ||
        cluster.id !== targetClusterId ||
        k8s.clusterId !== targetClusterId ||
        k8s.accessRevision !== accessRev
      ) {
        void api.del(`/sessions/${encodeURIComponent(s.id)}`).catch(() => {});
        return;
      }
      k8s.k9sSession = { id: s.id, clusterId: targetClusterId, namespace: targetNamespace };
    } catch (e) {
      if (launchSeq === k9sLaunchSeq && cluster.id === targetClusterId && k8s.clusterId === targetClusterId) {
        toastError('Couldn’t start k9s', e);
      }
    } finally {
      if (launchSeq === k9sLaunchSeq) k9sOpening = false;
    }
  }
  async function closeK9s(): Promise<void> {
    const id = activeK9s?.id ?? k8s.k9sSession?.id ?? null;
    k8s.k9sSession = null;
    if (!id) return;
    // The auto-refresh skipped its ticks while k9s covered the table.
    void k8s.loadResources(true);
    try {
      await api.del(`/sessions/${encodeURIComponent(id)}`);
    } catch {
      /* best-effort */
    }
  }
  $effect(() => {
    void cluster.id;
    untrack(() => {
      k9sLaunchSeq++;
      k9sOpening = false;
    });
  });

  // --- keyboard (k9s muscle memory) ---------------------------------------------------
  function isTyping(t: EventTarget | null): boolean {
    const el = t as HTMLElement | null;
    if (!el) return false;
    const tag = el.tagName;
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || el.isContentEditable;
  }
  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (keyContext.terminalFocused || ui.modalCount > 0 || ctxMenu.open || k8s.k9sSessionId) return;
      // Only while focus is in the workspace (or on nothing): a letter typed
      // in the sidebar or another pane is not a workspace command.
      if (!inWorkspace(e.target, wspEl)) return;
      if (!singleKeys && SINGLE_KEYS.has(e.key)) return;
      if (e.key === 'Escape') {
        // The open namespace combobox owns Escape and preserves its focus.
        if ((e.target as HTMLElement | null)?.closest('[role="combobox"][aria-expanded="true"]')) return;
        if (isTyping(e.target)) {
          (e.target as HTMLElement).blur();
          return;
        }
        if (k8s.selected) {
          e.preventDefault();
          closeDrawer();
        }
        return;
      }
      if (isTyping(e.target)) return;
      const rows = resourceTable?.orderedRows() ?? k8s.filteredRows;
      const row = k8s.selectedRow ?? (k8s.selected ? null : rows[0] ?? null);
      switch (e.key) {
        case '/':
          e.preventDefault();
          filterEl?.focus();
          filterEl?.select();
          break;
        case '?':
          // The shell binds `?` too (global cheat-sheet). We listen in the
          // capture phase and stop propagation so only the module sheet opens.
          e.preventDefault();
          e.stopPropagation();
          hintsOpen = !hintsOpen;
          break;
        case 'n':
          e.preventDefault();
          nsPicker?.focus();
          break;
        case 'r':
          e.preventDefault();
          void k8s.loadResources();
          break;
        case 'l':
          if (row && (kind === 'pods' || !!row.extra?.selector) && can('logs', row.namespace)) {
            e.preventDefault();
            openRow(row, 'logs');
          }
          break;
        case 's':
          if (kind === 'pods' && row && can('exec', row.namespace)) {
            e.preventDefault();
            openRow(row, 'terminal', true);
          }
          break;
        case 'd':
          if (row) {
            e.preventDefault();
            openRow(row, 'describe');
          }
          break;
        case 'y':
          if (row) {
            e.preventDefault();
            openRow(row, 'manifest');
          }
          break;
        case 'j':
        case 'k': {
          if (!rows.length) break;
          e.preventDefault();
          const i = k8s.selectedRow ? rows.indexOf(k8s.selectedRow) : -1;
          const j = e.key === 'j' ? Math.min(rows.length - 1, i + 1) : Math.max(0, i - 1);
          const next = rows[j];
          if (next) {
            if (inspecting) selectRow(next);
            else if (k8s.selected) openRow(next);
            else k8s.select({ ns: next.namespace, name: next.name });
          }
          break;
        }
        case 'Enter':
          // Native controls own Enter; the workspace shortcut is for the table.
          if ((e.target as HTMLElement | null)?.closest('button, a[href], summary, [role="button"], [role="tab"], [role="option"]')) return;
          if (row) {
            e.preventDefault();
            openRow(row);
          }
          break;
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });

  const lastLoaded = $derived(k8s.rowsLoadedAt ? formatAge(Math.max(0, Math.floor((now() - k8s.rowsLoadedAt) / 1000))) : '');
  // While inspecting pods, a single selection updates the shared inspector.
  // Enter and double-click still open all resource controls. Closing the
  // inspector must not immediately replace it with the resource sheet.
  const inspecting = $derived(kind === 'pods' && ui.rightOpenNow && rightPanel.shown === 'page:selection');
  let inspected = $state.raw<typeof k8s.selected>(null);
  function selectRow(r: K8sRow): void {
    autoExec = false;
    k8s.transientDrawerTab = null;
    k8s.select({ ns: r.namespace, name: r.name });
    inspected = inspecting ? k8s.selected : null;
  }
  const drawerOpen = $derived(!!sel && sel !== inspected);
  const pinnedActions = $derived(pagePrefs.pinnedActions(clusterViewPrefs.pageId, clusterViewPrefs.defaultActions));
  const refresh = () => void k8s.loadResources(true);
  const toggleAutoRefresh = () => k8s.setAutoRefresh(!k8s.autoRefresh);
  function headerMenu(): MenuItem[] {
    const kindsList = viewport.navDrawer && !!pageNav.listPage;
    return [
      ...(viewport.navDrawer ? [{ label: 'All clusters', icon: 'chevronLeft' as const, action: () => router.go('kubernetes') }] : []),
      ...(kindsList || !pinnedActions.includes('refresh') ? [{ label: 'Refresh', icon: 'refresh' as const, action: refresh }] : []),
      ...(kindsList || !pinnedActions.includes('autorefresh') ? [{ label: 'Auto-refresh every 10 s', checked: k8s.autoRefresh, action: toggleAutoRefresh }] : []),
      ...(canK9s && (kindsList || !pinnedActions.includes('k9s')) ? k9sModeItems(cluster, (mode) => void openK9s(mode)).map((item) => ({ ...item, disabled: k9sOpening })) : []),
      ...(kindsList ? [{ label: 'Monitor', icon: 'chart' as const, action: () => router.go(monitorPath(cluster.id)) },
        { label: 'Customize view', icon: 'sliders' as const, children: customizeViewItems(clusterViewPrefs) }] : []),
      { label: 'Keyboard shortcuts', icon: 'command', action: () => (hintsOpen = true) },
    ];
  }
</script>

<div class="wsp" data-testid="k8s-workspace" bind:this={wspEl}>
  <PageHeader title={cluster.name} class="k8s-topbar" tabsPlacement={viewport.navDrawer ? 'below' : 'inline'} more={headerMenu}>
  {#snippet leading()}
    <!-- A phone's header already holds the list's ‹ Back: "All clusters" is under ⋯ there. -->
    {#if !viewport.navDrawer}<button class="icon-btn" onclick={() => router.go('kubernetes')} title="All clusters" aria-label="Back to clusters"><Icon name="chevronLeft" size={14} /></button>{/if}
    <span class="dot" style="background:{cluster.color || 'var(--accent)'}"></span>
  {/snippet}
  {#snippet titleContent()}
    <button type="button" class="btn small ghost cluster-sel" aria-haspopup="menu" aria-label="Cluster: {cluster.name}" title="Switch cluster" data-value={cluster.id} onclick={pickCluster} data-testid="k8s-cluster-switcher">
      <span class="cluster-name" dir="auto">{cluster.name}</span><Icon name="chevronDown" size={12} />
    </button>
  {/snippet}
  {#snippet badge()}
    <EnvBadge env={cluster.environment} />
    {#if !viewport.navDrawer && k8s.caps?.server_version}<span class="ver mono" title="Server version">{k8s.caps.server_version}</span>{/if}
  {/snippet}
  {#snippet tabs()}
    <K8sViewSwitch clusterId={cluster.id} view="resources" />
  {/snippet}
  {#snippet actions()}
    {#if pinnedActions.includes('refresh')}<button class="icon-btn" onclick={refresh} title="Refresh (r)" aria-label="Refresh" data-icon="refresh" data-label="Refresh" data-overflow="2"><Icon name="refresh" size={14} /></button>{/if}
    {#if canK9s && pinnedActions.includes('k9s')}
      <button class="btn small" onclick={(e) => chooseK9sMode(e, cluster, (m) => void openK9s(m))} disabled={k9sOpening} title="Open k9s with cluster-wide access (read-only on production)" data-testid="k8s-k9s-btn" data-icon="terminal" data-label="Open k9s">
        <Icon name="terminal" size={12} /> k9s
      </button>
    {/if}
    {#if pinnedActions.includes('autorefresh')}<button class="pill-toggle refresh-toggle" class:on={k8s.autoRefresh} data-overflow="-2" data-icon="clock" data-label={k8s.autoRefresh ? 'Stop auto-refresh' : 'Auto-refresh every 10 s'} onclick={toggleAutoRefresh} aria-pressed={k8s.autoRefresh} title="Auto-refresh every 10 s">
      <Icon name="clock" size={12} /> Auto
    </button>{/if}
    {#if pinnedActions.includes('monitor')}<button class="icon-btn" onclick={() => router.go(monitorPath(cluster.id))} title="Open Monitor" aria-label="Open Monitor" data-icon="chart" data-overflow="1"><Icon name="chart" size={14} /></button>{/if}
    <CustomizeViewButton {...clusterViewPrefs} />
  {/snippet}
  </PageHeader>

  <PageBody fill padded={false}>
  {#if activeK9s}
    <div class="k9s">
      <div class="k9s-bar">
        <Icon name="terminal" size={13} />
        <span>k9s · {cluster.name}{activeK9s.namespace ? ` · ${activeK9s.namespace}` : ''}</span>
        <span class="spacer"></span>
        <button class="btn small" onclick={() => void closeK9s()}>Close k9s</button>
      </div>
      <div class="k9s-term">
        {#key activeK9s.id}
          <LazyTerminal sessionId={activeK9s.id} preferDom autoFocus forceDark />
        {/key}
      </div>
    </div>
  {:else}
    <!-- 220: kind names are short; the table and the Detail pane get the room. -->
    <ListDetail module="kubernetes" pane="kinds" name="Resources" open={phoneOpen} onback={() => (phoneOpen = false)} defaultWidth={220}>
      {#snippet list()}
        <ListPane count={kinds.length} testid="k8s-kinds">
          {#each kinds.filter((x) => !x.requires) as k (k.id)}
            {@render kindRow(k)}
          {/each}
          {#if kinds.some((x) => x.requires)}
            <SideSection title="Custom resources" foldable={false}>
              {#each kinds.filter((x) => x.requires) as k (k.id)}
                {@render kindRow(k)}
              {/each}
            </SideSection>
          {/if}
        </ListPane>
      {/snippet}
      {#snippet detail()}
        {#if drawerOpen && sel}
          {#key `${cluster.id}/${kind}/${sel.ns}/${sel.name}`}
            <LazyMount lazy={ResourceDrawerLazy} what="resource details" variant="panel" props={{
              clusterId: cluster.id, kind, ns: sel.ns, name: sel.name, row: selRow,
              tab: k8s.drawerTabFor(sel), canEdit, autoExec, onautoexec: () => (autoExec = false),
              onclose: closeDrawer, onopenpod: openPod,
              ontab: (t: K8sDrawerTab) => { autoExec = false; k8s.transientDrawerTab = null; k8s.drawerTab = t; },
              onopenresource: openResource, onshowinpods: showInPods, reloadNonce: drawerNonce,
              onaction: (a: ActionDef, r: K8sRow) => void doAction(a, r), onmonitor: openInMonitor,
            }} />
          {/key}
        {/if}
      {/snippet}

      <div class="center">
        <!-- Table toolbar: scope + filter + freshness belong to the table, not the page header. -->
        <div class="tbl-bar" role="toolbar" aria-label="Resource table">
          <span class="ns-keep"><NamespacePicker allowAll={can(readOperation(kind), '')} bind:this={nsPicker} value={k8s.namespace} namespaces={k8s.namespaces} error={k8s.namespacesError} partial={k8s.namespacesPartial} disabled={clusterScoped} onchange={(ns) => k8s.setNamespace(ns)} /></span>
          {@render filterBox()}
          <span class="meta dim" role="status" title={fmtLoadedAt(k8s.rowsLoadedAt)}>
            {#if !k8s.rowsLoading && lastLoaded}{k8s.filteredRows.length}{k8s.filter ? `/${rowsForKey.length}` : ''} · {lastLoaded} ago{/if}
          </span>
        </div>
        <ResourceTable
          bind:this={resourceTable}
          {kind}
          rows={k8s.filteredRows}
          total={rowsForKey.length}
          hasMetrics={k8s.hasMetrics}
          allNamespaces={allNs}
          loading={k8s.rowsLoading}
          error={k8s.rowsError}
          selected={sel}
          onselect={selectRow}
          onopen={(r) => openRow(r)}
          onmenu={rowMenu}
          onretry={() => void k8s.loadResources()} filter={k8s.filter} onclearfilter={() => { k8s.filter = ''; filterEl?.focus(); }}
          scrollKey={k8s.currentKey}
          initialScroll={(key) => k8s.scrollFor(key)}
          onscrolled={(key, top) => k8s.saveScroll(key, top)}
        />
      </div>

    </ListDetail>
  {/if}
  </PageBody>
</div>

{#if scaleFor}
  <LazyMount
    lazy={ScaleDialogLazy}
    what="the scale dialog"
    quiet
    onerror={() => { if (!scaleBusy) scaleFor = null; }}
    props={{
      row: scaleFor.row,
      kindLabel: kindDef(scaleFor.kind).singular,
      busy: scaleBusy,
      onclose: () => { if (!scaleBusy) scaleFor = null; },
      onsubmit: async (n: number) => {
        const f = scaleFor;
        if (!f || scaleBusy) return;
        scaleBusy = true;
        try {
          const r = await runAction(cluster.id, f.kind, f.row, f.def, { replicas: n });
          if (r) {
            scaleFor = null;
            afterAction();
          }
        } finally {
          scaleBusy = false;
        }
      },
    }}
  />
{/if}
{#if syncFor}
  <LazyMount
    lazy={SyncDialogLazy}
    what="the sync dialog"
    quiet
    onerror={() => { if (!syncBusy) syncFor = null; }}
    props={{
      row: syncFor.row,
      busy: syncBusy,
      onclose: () => { if (!syncBusy) syncFor = null; },
      onsubmit: async (p: { revision?: string; prune: boolean }) => {
        const f = syncFor;
        if (!f || syncBusy) return;
        syncBusy = true;
        try {
          const r = await runAction(cluster.id, f.kind, f.row, f.def, p);
          if (r) {
            syncFor = null;
            afterAction();
          }
        } finally {
          syncBusy = false;
        }
      },
    }}
  />
{/if}
{#if k9sInstallOpen}
  <Modal title="Install k9s" width={520} onclose={() => (k9sInstallOpen = false)}>
    <LazyMount lazy={InstallPanelLazy} what="the k9s setup guide" props={{ tool: 'k9s', compact: true }} />
    {#snippet footer()}
      <button class="btn" onclick={() => (k9sInstallOpen = false)}>Close</button>
      <button class="btn primary" disabled={!k8s.status?.k9s.installed} onclick={() => { k9sInstallOpen = false; void openK9s(); }}>Open k9s</button>
    {/snippet}
  </Modal>
{/if}
{#if hintsOpen}
  <Modal title="Keyboard shortcuts" width={420} onclose={() => (hintsOpen = false)}>
    <dl class="hints">
      <dt><kbd>/</kbd></dt><dd>Focus the filter</dd>
      <dt><kbd>n</kbd></dt><dd>Pick a namespace</dd>
      <dt><kbd>j</kbd> / <kbd>k</kbd></dt><dd>Next / previous row</dd>
      <dt><kbd>Enter</kbd></dt><dd>Open details for the selected row</dd>
      <dt><kbd>d</kbd></dt><dd>Describe</dd>
      <dt><kbd>y</kbd></dt><dd>Manifest (YAML)</dd>
      <dt><kbd>l</kbd></dt><dd>Logs (pods &amp; workloads)</dd>
      <dt><kbd>s</kbd></dt><dd>Shell into the pod (edit)</dd>
      <dt><kbd>r</kbd></dt><dd>Refresh</dd>
      <dt><kbd>Esc</kbd></dt><dd>Close details / leave the filter</dd>
      <dt><kbd>?</kbd></dt><dd>This list</dd>
    </dl>
    <p class="hints-scope">They work while focus is in this workspace, not in the sidebar or other panes.</p>
    <SettingToggle
      label="Single-key shortcuts"
      hint="Turn off if you use a screen reader or speech input, or type into the page with letter keys. Enter and Esc keep working."
      checked={singleKeys}
      onchange={(v) => {
        singleKeys = v;
        lsSet(SINGLE_KEYS_PREF, v ? '1' : '0');
      }}
      testid="k8s-single-keys"
    />
    {#snippet footer()}
      <button class="btn" onclick={() => (hintsOpen = false)}>Close</button>
    {/snippet}
  </Modal>
{/if}

{#snippet kindRow(k: KindDef)}
  <SideRow title={k.label} selected={k.id === kind} onclick={() => goKind(k.id)}>
    {#snippet trailing()}{#if k.id === kind && !k8s.rowsLoading && !(k8s.rowsError && !rowsForKey.length)}<span class="mono num">{rowsForKey.length}</span>{/if}{/snippet}
  </SideRow>
{/snippet}

{#snippet filterBox()}
  <div class="input-group">
    <Icon name="search" size={12} />
    <input dir="ltr" bind:this={filterEl} placeholder="Filter rows…" bind:value={k8s.filter} aria-label="Filter rows" aria-keyshortcuts="/" title="Filter rows (/)" data-testid="k8s-filter" />
    {#if k8s.filter}<button class="icon-btn" onclick={() => { k8s.filter = ''; filterEl?.focus(); }} aria-label="Clear filter" title="Clear filter"><Icon name="x" size={12} /></button>{/if}
  </div>
{/snippet}

<style>
  .wsp {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .wsp :global(.k8s-topbar.phone-top .ph-title-block) { flex: 0 1 auto; }
  .refresh-toggle[aria-pressed='true'] { background: var(--sel-fill); border-color: var(--sel-edge); color: var(--text); }
  .ns-keep {
    display: inline-flex;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex-shrink: 0;
  }
  .cluster-sel {
    max-width: 240px;
    font-weight: 600;
  }
  .cluster-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ver {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spacer {
    flex: 1;
  }
  .meta {
    font-size: var(--fs-xs);
    white-space: nowrap;
    min-inline-size: 112px;
    font-variant-numeric: tabular-nums;
  }
  .tbl-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 6px 10px;
    border-block-end: 1px solid var(--separator);
    flex-shrink: 0;
  }
  .tbl-bar :global(.input-group) {
    flex: 0 1 280px;
  }
  .center {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .k9s {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .k9s-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 10px;
    font-size: var(--fs-s);
    border-bottom: 1px solid var(--border);
  }
  .k9s-term {
    flex: 1;
    min-height: 0;
    background: var(--term-bg);
  }
  .hints {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 14px;
    margin: 0;
    font-size: var(--fs-m);
  }
  .hints dt {
    text-align: end;
  }
  .hints dd {
    margin: 0;
  }
  kbd {
    display: inline-block;
    min-width: 18px;
    padding: 1px 4px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    text-align: center;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .hints-scope {
    margin-block: 12px 4px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
