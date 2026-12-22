<script lang="ts" module>
  import { plural } from '../../lib/plural';
  /** When the previous drawer instance mounted. The workspace re-keys the
   *  drawer per target, so a mount right after another one is j/k navigation. */
  let lastMountAt = 0;
</script>

<script lang="ts">
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { actionOperation } from './permissions';
  import { untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ResourceViews from './ResourceViews.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { copyText, copyWithToast } from '../../lib/clipboard';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { isAbortError } from '../../lib/api/client';
  import { fetchResourceSections } from '../../lib/k8s/extApi';
  import { keepIfSame } from '../../lib/quietRead';
  import { followDrawer } from './drawerLive.svelte';
  import { resolveDrawerTab } from '../../lib/k8s/viewState';
  import { k8s, type K8sDrawerTab } from '../../lib/stores/k8s.svelte';
  import type { K8sEvent, K8sResourceDetail, K8sResourceKind, K8sRow } from '../../lib/api/types';
  import type { ActionDef } from './actions';
  import { actionsFor } from './actions';
  import { isPending, pendingActionLabel } from './actionPending.svelte';
  import { clusterContext, kubectlDescribeCmd, kubectlExecCmd, kubectlGetCmd, kubectlLogsCmd } from './cliSnippet';
  import { clipLongScalars, formatAge, formatBytes, formatMillicores, healthTone, kindDef, podContainers, rowAge } from './k8s-util';
  import { workloadKindFor } from './podHttp';
  import { resolveHttpWorkload, resolveRelatedResource, resolveWorkloadSelector, scaledDownPodStatus } from './resourceRelations';
  import { logsInstanceMismatchNote, parsePodDiagnostics, splitSelectorTerms } from './podDiagnostics';

  interface Props {
    clusterId: string;
    kind: K8sResourceKind;
    ns: string;
    name: string;
    /** The table row when it’s loaded (null while the list is still loading
     *  or the object vanished — the drawer then leans on the manifest). */
    row: K8sRow | null;
    tab: K8sDrawerTab;
    canEdit: boolean;
    /** Open the shell straight away (`s` shortcut). */
    autoExec?: boolean;
    /** The Terminal tab acted on `autoExec` — the owner clears it (one-shot
     *  per open, not per row: re-showing the tab must not open a new shell). */
    onautoexec?: () => void;
    ontab: (t: K8sDrawerTab) => void;
    onclose: () => void;
    onaction: (def: ActionDef, row: K8sRow) => void;
    /** Workloads: jump to one of this object’s pods (its own drawer). */
    onopenpod?: (ns: string, pod: string, tab?: K8sDrawerTab) => void;
    /** Jump to a related resource (e.g. Deployment ↔ Argo Rollout, HPA target). */
    onopenresource?: (kind: K8sResourceKind, ns: string, name: string) => void;
    /** Open the main Pods table filtered to this workload's namespace & selector. */
    onshowinpods?: (ns: string, selector: string, workloadName: string) => void;
    /** Bumped by the workspace after an action on this object (KS-4): the
     *  drawer re-reads its detail quietly. */
    reloadNonce?: number;
    /** Open this workload’s row in the Monitor view (K-2). */
    onmonitor?: (ns: string, workload: string) => void;
  }
  let { clusterId, kind, ns, name, row, tab, canEdit, autoExec = false, onautoexec, ontab, onclose, onaction, onopenpod, onopenresource, onshowinpods, reloadNonce = 0, onmonitor }: Props = $props();

  $effect(() => {
    void resourceAccess.load('k8s_cluster', clusterId);
    if (ns) void resourceAccess.load('k8s_cluster', clusterId, `namespace:${ns}`);
  });
  function canOperation(op: string): boolean {
    return resourceAccess.can('k8s_cluster', clusterId, op, 'kubernetes',
      ['exec', 'apply', 'scale', 'restart', 'delete'].includes(op) ? 'edit' : 'view', ns ? `namespace:${ns}` : undefined);
  }
  const canLogs = $derived(canOperation('logs'));
  const canExec = $derived(canOperation('exec'));
  const isPod = $derived(kind === 'pods');
  const def = $derived(kindDef(kind));
  const httpWorkload = $derived.by(() => resolveHttpWorkload(kind, name, detail?.manifest ?? null, row));
  const canHttp = $derived((isPod || !!workloadKindFor(kind)) && canOperation('workloads_view'));
  const selector = $derived.by(() => resolveWorkloadSelector(kind, row, detail?.manifest ?? null));
  const relatedResource = $derived(resolveRelatedResource(kind, row));
  const TABS = $derived<{ id: K8sDrawerTab; label: string }[]>([
    { id: 'overview' as const, label: 'Overview' },
    ...(selector
      ? [
          { id: 'pods' as const, label: 'Pods' },
          { id: 'logs' as const, label: 'Logs' },
        ]
      : []),
    { id: 'manifest' as const, label: 'Manifest' },
    { id: 'describe' as const, label: 'Describe' },
    { id: 'events' as const, label: 'Events' },
    ...(isPod
      ? [
          { id: 'logs' as const, label: 'Logs' },
          { id: 'terminal' as const, label: 'Terminal' },
          { id: 'metrics' as const, label: 'Metrics' },
        ]
      : []),
    ...(canHttp ? [{ id: 'http' as const, label: 'HTTP' }] : []),
  ].filter(t => t.id === 'logs' ? canLogs : t.id === 'terminal' ? canExec : t.id === 'metrics' ? canOperation('metrics') : true));
  /** Resolve the remembered tab against the current target & permissions so
   *  moving from e.g. a Pod Terminal to a Service falls back to Overview. */
  const activeTab = $derived(resolveDrawerTab(tab, TABS));
  let sheet = $state(false);
  let expanded = $state(false);
  const wideLogs = $derived(expanded && activeTab === 'logs' && !sheet);
  /** Container names across the workload’s pod template (Logs container filter). */
  const templateContainers = $derived.by(() => {
    if (isPod || !detail) return [];
    return podContainers((detail.manifest as { spec?: { template?: unknown } } | null)?.spec?.template);
  });

  let current: AbortController | null = null;
  let detail = $state.raw<K8sResourceDetail | null>(null);
  let detailError = $state('');
  let detailLoading = $state(false);
  // Lazy section state: Describe & Events only fetch when their tabs open
  // (never on Overview open), and carry their own independent error + Retry.
  let describeText = $state('');
  let describeLoaded = $state(false);
  let describeLoading = $state(false);
  let describeError = $state('');
  let describeAbort: AbortController | null = null;

  let eventsList = $state.raw<K8sEvent[]>([]);
  let eventsLoaded = $state(false);
  let eventsLoading = $state(false);
  let eventsError = $state('');
  let eventsAbort: AbortController | null = null;

  // Derived from the pod manifest `/resource` already returns (was a second
  // `/containers` call → another `kubectl get pod -o json` per open).
  const containers = $derived(isPod && detail ? podContainers(detail.manifest) : []);
  const podDiag = $derived(isPod && detail ? parsePodDiagnostics(detail.manifest) : null);
  const objectUid = $derived((detail?.manifest as { metadata?: { uid?: string } } | null)?.metadata?.uid ?? '');

  // One-shot Logs tab seed (from Monitor / WorkloadPods cross-links or Overview crash callout).
  const initialIntent = untrack(() => (isPod ? k8s.consumeLogsIntent(ns, name) : null));
  let logsSeed = $state<{ container: string; previous: boolean; expectedPodUid: string; expectedFinishedAt: string; seq: number }>({
    container: initialIntent?.container ?? '',
    previous: initialIntent?.previous === true,
    expectedPodUid: initialIntent?.expectedPodUid ?? '',
    expectedFinishedAt: initialIntent?.expectedFinishedAt ?? '',
    seq: 0,
  });
  function openPodLogs(container: string, previous: boolean): void {
    logsSeed = { container, previous, expectedPodUid: '', expectedFinishedAt: '', seq: logsSeed.seq + 1 };
    ontab('logs');
  }
  // Reset one-shot Previous-logs seed only after leaving Logs (or once access
  // confirms Logs is unavailable), never during the brief pre-RBAC Overview render.
  let sawLogsTab = false;
  $effect(() => {
    if (activeTab === 'logs') {
      sawLogsTab = true;
      return;
    }
    if ((sawLogsTab || (tab !== 'logs' && accessSettled)) && (logsSeed.previous || logsSeed.expectedPodUid || logsSeed.expectedFinishedAt)) {
      sawLogsTab = false;
      untrack(() => {
        logsSeed = { container: '', previous: false, expectedPodUid: '', expectedFinishedAt: '', seq: logsSeed.seq };
      });
    }
  });
  const waitingForPrevContainer = $derived(isPod && logsSeed.previous && !logsSeed.container && detailLoading);
  const resolvedLogsContainer = $derived(
    logsSeed.container || (logsSeed.previous ? (podDiag?.primaryPreviousIssue?.name ?? '') : ''),
  );
  const noPreviousLogsAvailable = $derived(
    isPod && logsSeed.previous && !logsSeed.container && !detailLoading && !!detail && !podDiag?.primaryPreviousIssue,
  );
  const logsInstanceNote = $derived.by((): string => {
    if (!isPod || !detail || !logsSeed.previous) return '';
    const target = resolvedLogsContainer ? podDiag?.containers.find((c) => c.name === resolvedLogsContainer) : podDiag?.primaryPreviousIssue;
    return logsInstanceMismatchNote({
      expectedPodUid: logsSeed.expectedPodUid,
      actualPodUid: objectUid,
      expectedFinishedAt: logsSeed.expectedFinishedAt,
      actualFinishedAt: target?.lastTerminated?.finishedAt ?? '',
    });
  });

  function applyLegacySections(d: K8sResourceDetail): void {
    // Backwards-compatible with older daemons that ignore `?sections=` and return all three.
    if (!d.sections) {
      describeText = d.describe ?? '';
      describeLoaded = true;
      describeError = d.describe_error ?? '';
      eventsList = d.events ?? [];
      eventsLoaded = true;
      eventsError = d.events_error ?? '';
    }
  }

  async function load(quiet = false): Promise<void> {
    const ac = new AbortController();
    current = ac;
    const sig = ac.signal;
    if (!quiet || !detail) {
      detail = null;
      detailLoading = true;
    }
    detailError = '';
    await fetchResourceSections(clusterId, kind, ns, name, ['manifest'], undefined, sig)
      .then((d) => {
        if (sig.aborted) return;
        detail = d;
        applyLegacySections(d);
      })
      .catch((e) => {
        if (!sig.aborted && !isAbortError(e)) detailError = loadErrorText(e);
      })
      .finally(() => {
        if (!sig.aborted) detailLoading = false;
      });
  }

  async function loadDescribe(force = false): Promise<void> {
    if (!force && (describeLoaded || describeLoading)) return;
    describeAbort?.abort();
    const ac = new AbortController();
    describeAbort = ac;
    describeLoading = true;
    describeError = '';
    try {
      const d = await fetchResourceSections(clusterId, kind, ns, name, ['describe'], undefined, ac.signal);
      if (ac.signal.aborted) return;
      if (d.describe_error) {
        describeError = d.describe_error;
        describeLoaded = false;
      } else {
        describeText = d.describe ?? '';
        describeLoaded = true;
      }
    } catch (e) {
      if (!ac.signal.aborted && !isAbortError(e)) describeError = loadErrorText(e);
    } finally {
      if (describeAbort === ac) describeLoading = false;
    }
  }

  async function loadEvents(force = false): Promise<void> {
    if (!force && (eventsLoaded || eventsLoading)) return;
    eventsAbort?.abort();
    const ac = new AbortController();
    eventsAbort = ac;
    eventsLoading = true;
    eventsError = '';
    try {
      const d = await fetchResourceSections(clusterId, kind, ns, name, ['events'], objectUid || undefined, ac.signal);
      if (ac.signal.aborted) return;
      if (d.events_error) {
        eventsError = d.events_error;
        eventsLoaded = false;
      } else {
        eventsList = d.events ?? [];
        eventsLoaded = true;
      }
    } catch (e) {
      if (!ac.signal.aborted && !isAbortError(e)) eventsError = loadErrorText(e);
    } finally {
      if (eventsAbort === ac) eventsLoading = false;
    }
  }

  function retry(): void {
    current?.abort();
    void load();
  }

  /** Header refresh button / `reloadNonce`: re-read without blanking the tab. */
  let refreshing = $state(false);
  async function refresh(): Promise<void> {
    current?.abort();
    refreshing = true;
    try {
      const tasks: Promise<void>[] = [load(true)];
      if (activeTab === 'describe') tasks.push(loadDescribe(true));
      else {
        describeAbort?.abort();
        describeLoading = false;
        describeLoaded = false;
        describeError = '';
      }
      if (activeTab === 'events') tasks.push(loadEvents(true));
      else {
        eventsAbort?.abort();
        eventsLoading = false;
        eventsLoaded = false;
        eventsError = '';
      }
      await Promise.all(tasks);
    } finally {
      refreshing = false;
    }
  }
  followDrawer({
    target: () => ({ clusterId, kind, ns, name, uid: objectUid }), tab: () => activeTab, row: () => row,
    busy: () => refreshing || detailLoading || describeLoading || eventsLoading,
    apply: (d) => {
      if (d.manifest && keepIfSame(detail?.manifest, d.manifest) !== detail?.manifest) [detail, detailError] = [d, ''];
      if (d.describe && !d.describe_error) [describeText, describeLoaded, describeError] = [d.describe, true, ''];
      if (activeTab === 'events' && d.events && !d.events_error) [eventsList, eventsLoaded, eventsError] = [keepIfSame(eventsList, d.events), true, ''];
    },
  });
  let seenNonce = untrack(() => reloadNonce);
  $effect(() => {
    const n = reloadNonce;
    if (n === seenNonce) return;
    seenNonce = n;
    untrack(() => void refresh());
  });

  // Rapid target changes (j/k with the drawer open — ~30 Hz on key repeat,
  // each re-keying this drawer) settle for 150 ms before the manifest GET
  // goes out; the overview renders from the row meanwhile.
  const target = $derived([clusterId, kind, ns, name].join('\n')); // a re-read cluster list is no new target
  $effect(() => {
    void target;
    let timer: ReturnType<typeof setTimeout> | undefined;
    untrack(() => {
      current?.abort();
      current = null;
      describeAbort?.abort();
      describeAbort = null;
      eventsAbort?.abort();
      eventsAbort = null;
      describeText = '';
      describeLoaded = false;
      describeLoading = false;
      describeError = '';
      eventsList = [];
      eventsLoaded = false;
      eventsLoading = false;
      eventsError = '';
      const now = performance.now();
      const rapid = now - lastMountAt < 400;
      lastMountAt = now;
      if (!rapid) {
        void load();
        return;
      }
      detail = null;
      detailError = '';
      detailLoading = true;
      timer = setTimeout(() => void load(), 150);
    });
    return () => {
      if (timer) clearTimeout(timer);
      current?.abort();
      describeAbort?.abort();
      eventsAbort?.abort();
    };
  });

  // Fetch Describe / Events lazily only when their tab is active.
  $effect(() => {
    const t = activeTab;
    if (t === 'describe') untrack(() => void loadDescribe());
    else if (t === 'events') untrack(() => void loadEvents());
  });

  // Keep the parent's remembered tab valid once both the manifest and the exact
  // RBAC scope used by canOperation() settle (legacy and enforced modes alike).
  const accessScope = $derived(ns ? `namespace:${ns}` : undefined);
  const accessSettled = $derived(!!resourceAccess.get('k8s_cluster', clusterId, accessScope));
  $effect(() => {
    if (activeTab !== tab && !detailLoading && accessSettled) {
      untrack(() => ontab(activeTab));
    }
  });

  // The tabs past Overview / Describe / Events (and the yaml serializer) load on
  // first open, so the cluster page does not carry logs, exec, metrics, the HTTP
  // client and CodeMirror until a drawer asks for them.
  const LogsLazy = lazyComponent(() => import('./LogsView.svelte'));
  const ExecLazy = lazyComponent(() => import('./ExecView.svelte'));
  const MetricsLazy = lazyComponent(() => import('./MetricsView.svelte'));
  const PodsLazy = lazyComponent(() => import('./WorkloadPods.svelte'));
  const HttpLazy = lazyComponent(() => import('./PodHttpPanel.svelte'));
  const PodDiagLazy = lazyComponent(() => import('./PodDiagnostics.svelte'));
  const EventsLazy = lazyComponent(() => import('./ResourceEventsList.svelte'));
  let toYaml = $state.raw<((v: unknown, o: { lineWidth: number }) => string) | null>(null);
  $effect(() => {
    // A chunk that won't load (offline, a deploy replaced it) shows JSON — valid YAML too — not an endless skeleton.
    if (activeTab === 'manifest' && !toYaml) void import('yaml')
        .then((m) => (toYaml = m.stringify))
        .catch(() => (toYaml = (v) => JSON.stringify(v, null, 2)));
  });

  function manifestText(manifest: unknown): string {
    if (!toYaml) return '';
    try {
      return toYaml(manifest, { lineWidth: 0 });
    } catch {
      return JSON.stringify(manifest, null, 2);
    }
  }
  // The view shows scalars clipped at 64 KiB (SC-19: a 1 MB one-line value
  // is one enormous highlighted line) and soft-wraps; Copy re-serializes the
  // full manifest on demand.
  const clippedManifest = $derived(detail ? clipLongScalars(detail.manifest) : { value: null, clipped: 0 });
  const yaml = $derived(detail ? manifestText(clippedManifest.value) : '');
  function copyManifest(): void {
    if (!detail) return;
    void copyOrSay(clippedManifest.clipped ? manifestText(detail.manifest) : yaml, 'manifest');
  }
  /** ux-6-07: a refused copy says what to do next (it was silent). */
  async function copyOrSay(text: string, what: string): Promise<void> {
    if (await copyText(text)) toasts.success(`Copied ${what}`);
    else toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
  }

  const cluster = $derived(k8s.clusters.find((c) => c.id === clusterId) ?? null);
  const context = $derived(clusterContext(cluster));
  const defaultContainer = $derived(containers.find((c) => !c.init)?.name ?? containers[0]?.name ?? '');

  function kubectlItems(): MenuItem[] {
    const getYaml = kubectlGetCmd({ kind, name, ns, context, output: 'yaml' });
    const describe = kubectlDescribeCmd({ kind, name, ns, context });
    const items: MenuItem[] = [
      ...(activeTab === 'logs' && !sheet ? [{ label: 'Refresh details', icon: 'refresh', disabled: refreshing, action: () => void refresh() }, { separator: true }] : []),
      {
        label: 'kubectl get -o yaml',
        icon: 'copy',
        action: () => void copyWithToast(getYaml, 'kubectl get command'),
      },
      {
        label: 'kubectl describe',
        icon: 'copy',
        action: () => void copyWithToast(describe, 'kubectl describe command'),
      },
    ];
    if (isPod) {
      const ctr = containers.length > 1 ? defaultContainer : undefined;
      const logsCmd = kubectlLogsCmd({ pod: name, ns, container: ctr, tail: 500, context });
      const execCmd = kubectlExecCmd({ pod: name, ns, container: ctr, context });
      items.push(
        { separator: true },
        {
          label: 'kubectl logs',
          icon: 'file',
          action: () => void copyWithToast(logsCmd, 'kubectl logs command'),
        },
        {
          label: 'kubectl exec',
          icon: 'terminal',
          action: () => void copyWithToast(execCmd, 'kubectl exec command'),
        },
      );
    } else if (selector) {
      const logsCmd = kubectlLogsCmd({ selector, ns, tail: 500, context });
      items.push(
        { separator: true },
        {
          label: 'kubectl logs (workload)',
          icon: 'file',
          action: () => void copyWithToast(logsCmd, 'kubectl logs command'),
        },
      );
    }
    return items;
  }

  const actions = $derived(row ? actionsFor(kind, row).filter(a => a.id.startsWith('argocd_') ? resourceAccess.can('k8s_cluster', clusterId, actionOperation(a.id), 'kubernetes', 'edit') : canOperation(actionOperation(a.id))) : []);

  /** Overview facts: normalized row fields first, then kind-specific extras. */
  const facts = $derived.by(() => {
    const out: [string, string][] = [];
    if (!row) return out;
    out.push(['Status', row.status]);
    if (row.ready) out.push(['Ready', row.ready]);
    if (row.restarts != null) out.push(['Restarts', String(row.restarts)]);
    out.push(['Age', formatAge(rowAge(row))]);
    if (row.node) out.push(['Node', row.node]);
    if (row.ip) out.push(['IP', row.ip]);
    if (row.cpu != null) out.push(['CPU', formatMillicores(row.cpu)]);
    if (row.mem != null) out.push(['Memory', formatBytes(row.mem)]);
    // Extras a fixed fact / section already covers.
    const skip = new Set(['ready', 'selector', 'phase', 'key_count']);
    for (const [k, v] of Object.entries(row.extra ?? {})) if (v && !skip.has(k)) out.push([k.replace(/_/g, ' '), v]);
    return out;
  });

  let runningReady = $state<number | null>(null);
  let refreshingList = false;
  const podStatus = $derived(activeTab === 'pods' ? scaledDownPodStatus(kind, row, runningReady) : null);
  const statusTone = $derived(podStatus || !row ? 'neutral' : healthTone(row.health, row.status));
  async function updateRunningPods(ready: number | null): Promise<void> {
    runningReady = ready;
    if (!podStatus || refreshingList || k8s.rowsLoading || k8s.clusterId !== clusterId || k8s.kind !== kind) return;
    refreshingList = true;
    try { await k8s.loadResources(true); } finally { refreshingList = false; }
  }
</script>

<!-- The shared Detail pane (inline beside the table while it keeps 480 px,
     else a right sheet; resizable, Esc, focus return): the tabs are its
     header, Refresh its one action, "Copy as kubectl" its ⋯. -->
<DetailPane open bind:sheet bind:maximized={() => wideLogs, (v) => expanded = v} minContent={wideLogs ? 0 : undefined} module="kubernetes" pane="resource" title="{def.singular} details" {onclose} menu={kubectlItems} legacy={{ w: 'otto_k8s_drawer_w' }} testid="k8s-drawer">
  {#snippet views()}
    <ResourceViews tabs={TABS} {activeTab} {ontab} />
  {/snippet}
  {#snippet action()}
    {#if activeTab === 'logs' && !sheet}
      <button class="icon-btn" aria-label={wideLogs ? 'Restore split view' : 'Expand logs'} title={wideLogs ? 'Restore split view' : 'Expand logs'} aria-pressed={wideLogs} onclick={() => (expanded = !expanded)}><Icon name="split" size={14} /></button>
    {:else}
      <button class="icon-btn" onclick={() => void refresh()} disabled={refreshing} aria-label="Refresh details" title="Refresh details" data-testid="k8s-drawer-refresh"><Icon name="refresh" size={14} /></button>
    {/if}
  {/snippet}
  <div class="dr-title">
    <span class="dr-kind">{def.singular}</span>
    <h2 class="dr-name" title={name}>{name}</h2>
    {#if row}<Badge tone={statusTone} label={podStatus ?? (kind === 'rollouts' && row.status === 'Healthy' ? 'Rollout Healthy' : row.status)} dot live={statusTone === 'info'} />{/if}
    {#if ns}<span class="dr-ns mono">{ns}</span>{/if}
  </div>

  <div class="dr-body" role="tabpanel" id="k8s-panel-{activeTab}" aria-labelledby="k8s-tab-{activeTab}">
    {#if activeTab === 'overview'}
      <div class="ov">
        {#if isPod && podDiag}
          <LazyMount lazy={PodDiagLazy} what="pod diagnostics" variant="panel" props={{
            diag: podDiag, canLogs, onopenlogs: openPodLogs,
            onopenwarnings: () => ontab('events'), oncopy: (text: string, what: string) => void copyOrSay(text, what),
          }} />
        {/if}
        {#if kind === 'deployments' && row?.extra?.managed_by_rollout}
          <div class="ro-note" data-testid="k8s-rollout-managed-note">
            <Icon name="info" size={13} />
            <span>Scale and restart on the owning Argo Rollout.</span>
          </div>
        {/if}
        {#if row}
          {#if isPod || selector || relatedResource || (canEdit && actions.length)}
            <div class="ov-actions">
              {#if isPod}
                <button class="btn small" disabled={!canLogs} title={canLogs ? undefined : "You don’t have permission to read logs in this namespace"} onclick={() => ontab('logs')}><Icon name="file" size={12} /> Logs</button>
                {#if canExec}<button class="btn small" onclick={() => ontab('terminal')}><Icon name="terminal" size={12} /> Shell</button>{/if}
              {:else if selector}
                <button class="btn small" onclick={() => ontab('pods')}><Icon name="box" size={12} /> Pods</button>
                <button class="btn small" disabled={!canLogs} title={canLogs ? undefined : "You don’t have permission to read logs in this namespace"} onclick={() => ontab('logs')}><Icon name="file" size={12} /> Logs</button>
              {/if}
              {#if onopenresource && relatedResource}
                <button class="btn ghost small ov-related" onclick={() => onopenresource(relatedResource.kind, ns, relatedResource.name)} title="{relatedResource.label}: {relatedResource.name}" data-testid="k8s-drawer-related"><Icon name="link" size={12} /> <span class="ell">{kind === 'deployments' ? `Rollout: ${relatedResource.name}` : relatedResource.label}</span></button>
              {/if}
              {#if onmonitor && httpWorkload}
                <button class="btn small" onclick={() => onmonitor(ns, httpWorkload.name)} title="Open {httpWorkload.name} in the Monitor (history, restarts, req/s)" data-testid="k8s-drawer-monitor"><Icon name="gauge" size={12} /> Monitor</button>
              {/if}
              {#if canEdit}
                {#each actions as a (a.id + a.label)}
                  {@const busy = isPending(clusterId, kind, row.namespace, row.name, a.id)}
                  <button class="btn small" class:danger={a.danger} disabled={busy} aria-busy={busy} onclick={() => onaction(a, row)}>
                    {#if a.icon}<Icon name={a.icon} size={12} />{/if}{busy ? pendingActionLabel(a) : a.label}
                  </button>
                {/each}
              {/if}
            </div>
          {/if}
          <dl class="dp-kv resource-facts">
            {#each facts as [k, v] (k)}
              <dt>{k}</dt>
              <dd class:mono={/ip|node|revision|repo|path|version|image/i.test(k)} title={v}>{v}</dd>
            {/each}
          </dl>
          {#if row.images?.length}
            <div class="sec">
              <div class="sec-title">Images</div>
              {#each row.images as im, i (i)}
                <div class="img-row">
                  <span class="mono small ell" title={im}>{im}</span>
                  <button type="button" class="icon-btn" onclick={() => void copyOrSay(im, 'image')} aria-label="Copy image {im}" title="Copy image"><Icon name="copy" size={12} /></button>
                </div>
              {/each}
            </div>
          {/if}
          {#if selector}
            <div class="sec">
              <div class="sec-title">Selector</div>
              <div class="labels">
                {#each splitSelectorTerms(selector) as kv, i (`${i}:${kv}`)}<button type="button" class="label-copy mono" title="Copy {kv}" onclick={() => void copyOrSay(kv, 'selector')}><Badge variant="outline" label={kv} /></button>{/each}
              </div>
            </div>
          {/if}
          {#if Object.keys(row.labels ?? {}).length}
            <div class="sec">
              <div class="sec-title">Labels</div>
              <div class="labels">
                {#each Object.entries(row.labels) as [k, v] (k)}<button type="button" class="label-copy mono" title="Copy {k}={v}" onclick={() => void copyOrSay(`${k}=${v}`, 'label')}><Badge variant="outline" label="{k}={v}" /></button>{/each}
              </div>
            </div>
          {/if}
        {:else if detailLoading}
          <Skeleton rows={4} height={22} />
        {:else if detailError}
          <LoadState what="this object" variant="compact" error={detailError} empty={true} onretry={retry} />
        {:else if !podDiag}
          <div class="dim">This object isn’t in the current list any more. The manifest / describe tabs show its last known state, if the API still has it.</div>
        {/if}
      </div>
    {:else if activeTab === 'manifest'}
      {#if detailLoading || !toYaml}<div class="pad"><Skeleton rows={8} height={16} /></div>
      {:else if detailError}<div class="pad"><LoadState what="this object" variant="compact" error={detailError} empty={true} onretry={retry} /></div>
      {:else}
        <div class="code-tools">
          <span class="dim">{kind === 'secrets' ? 'Secret values are redacted by the daemon.' : 'managedFields stripped.'}{clippedManifest.clipped ? ` ${plural(clippedManifest.clipped, 'long value')} shortened — Copy has the full manifest.` : ''}</span>
          <button class="btn small" onclick={copyManifest}><Icon name="copy" size={12} /> Copy</button>
        </div>
        <div class="code">
          {#key `${clusterId}/${kind}/${ns}/${name}`}
            <LazyCodeEditor path="manifest.yaml" root="" content={yaml} readOnly minimal wrap />
          {/key}
        </div>
      {/if}
    {:else if activeTab === 'describe'}
      {#if describeLoading}<div class="pad"><Skeleton rows={8} height={16} /></div>
      {:else if describeError}<div class="pad"><LoadState what="describe output" variant="compact" error={describeError} empty={true} onretry={() => void loadDescribe(true)} /></div>
      {:else}
        <div class="code-tools">
          <span class="dim mono">kubectl describe {def.singular.toLowerCase()} {name}</span>
          <button class="btn small" onclick={() => void copyOrSay(describeText, 'describe output')}><Icon name="copy" size={12} /> Copy</button>
        </div>
        <pre class="describe mono">{describeText}</pre>
      {/if}
    {:else if activeTab === 'events'}
      {#if eventsLoading}<div class="pad"><Skeleton rows={4} height={22} /></div>
      {:else if eventsError}<div class="pad"><LoadState what="events" variant="compact" error={eventsError} empty={true} onretry={() => void loadEvents(true)} /></div>
      {:else}
        <LazyMount lazy={EventsLazy} what="events" variant="panel" props={{
          events: eventsList, isWorkload: !isPod && !!selector, podIssue: podDiag?.primaryIssue ?? null, canLogs,
          onopenprevlogs: (ctr: string) => openPodLogs(ctr, true), onopenpods: selector ? () => ontab('pods') : undefined,
          oncopy: (text: string, what: string) => void copyOrSay(text, what),
        }} />
      {/if}
    {:else if activeTab === 'pods'}
      <LazyMount lazy={PodsLazy} what="the pods" variant="panel" props={{ clusterId, ns, selector, canEdit: canExec, onopenpod: (pod: string, t?: K8sDrawerTab) => onopenpod?.(ns, pod, t), onshowinpods: onshowinpods ? () => onshowinpods(ns, selector, name) : undefined, onrunningpods: kind === 'deployments' ? updateRunningPods : undefined }} />
    {:else if activeTab === 'logs' && !isPod && canLogs}
      <LazyMount lazy={LogsLazy} what="the logs" variant="panel" props={{ clusterId, ns, selector, title: name, containers: templateContainers, onopenpod: (pod: string) => onopenpod?.(ns, pod, 'logs') }} />
    {:else if activeTab === 'logs' && canLogs}
      {#if waitingForPrevContainer}
        <div class="pad"><Skeleton rows={4} height={22} /></div>
      {:else if noPreviousLogsAvailable}
        <div class="pad">
          <div class="dim">No previous terminated container logs are available for this pod yet (no container has a recorded restart or termination).</div>
          <div class="ov-actions"><button class="btn small" onclick={() => openPodLogs(podDiag?.primaryIssue?.name ?? '', false)}>View current logs</button></div>
        </div>
      {:else}
        {#key logsSeed.seq}
          <LazyMount lazy={LogsLazy} what="the logs" variant="panel" props={{ clusterId, ns, pod: name, containers, podRestarts: row?.restarts, initialContainer: resolvedLogsContainer, initialPrevious: logsSeed.previous, instanceNote: logsInstanceNote }} />
        {/key}
      {/if}
    {:else if activeTab === 'terminal' && canExec}
      <LazyMount lazy={ExecLazy} what="the terminal" variant="panel" props={{ clusterId, ns, pod: name, containers, autoOpen: autoExec, onautoopened: onautoexec }} />
    {:else if activeTab === 'metrics' && canOperation('metrics')}
      <LazyMount lazy={MetricsLazy} what="the metrics" variant="panel" props={{ clusterId, ns, pod: name, workload: httpWorkload?.name ?? '' }} />
    {:else if activeTab === 'http' && canHttp}
      {#if detailLoading && !detail}<div class="pad"><Skeleton rows={4} height={22} /></div>
      {:else}
        <LazyMount lazy={HttpLazy} what="the HTTP panel" variant="panel" props={{ clusterId, ns, pod: isPod ? name : undefined, workload: httpWorkload, manifest: detail?.manifest ?? null, canMutate: canEdit && canExec }} />
      {/if}
    {/if}
  </div>
</DetailPane>

<style>
  .dr-title {
    display: flex;
    padding: 12px 14px 8px;
    align-items: center;
    gap: 4px 8px;
    flex-wrap: wrap;
    border-block-end: 1px solid var(--separator);
  }
  .dr-kind { order: 1; color: var(--text-dim); font-size: var(--fs-s); }
  .dr-name {
    margin: 0; font-size: var(--fs-xl); font-weight: 600; line-height: 1.3;
    min-width: 0; overflow-wrap: anywhere; max-width: 100%;
  }
  .dr-ns { order: 1; color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .dr-title :global(.badge) { border-color: transparent; font-weight: 600; }
  .dr-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  .ov {
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .ov-actions {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .ov-related { max-inline-size: 100%; color: var(--accent-text); }
  .ov-related:hover .ell { text-decoration: underline; text-underline-offset: 2px; }
  .ov .resource-facts { gap: 0 12px; border-block-start: 1px solid var(--separator); font-variant-numeric: tabular-nums; }
  .resource-facts > :is(dt, dd) { padding-block: 6px; border-block-end: 1px solid var(--separator); }
  .sec-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
    margin-bottom: 4px;
  }
  .labels {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .label-copy {
    display: inline-flex;
    max-inline-size: 100%;
    border: 0;
    padding: 0;
    background: none;
    border-radius: 999px;
    cursor: pointer;
  }
  .label-copy:hover :global(.badge.outline.neutral) {
    border-color: var(--accent-text);
  }
  .img-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .img-row .ell {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .code-tools {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 10px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
  }
  .code {
    flex: 1;
    min-height: 240px;
  }
  .describe {
    margin: 0;
    padding: 10px 12px;
    font-size: var(--fs-s);
    line-height: 1.5;
    white-space: pre;
    overflow: auto;
    flex: 1;
  }
  .ro-note {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    border: 1px solid color-mix(in srgb, var(--info) 35%, var(--border));
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .pad {
    padding: 12px 14px;
  }
  .small {
    font-size: var(--fs-s);
  }
  .ell {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
