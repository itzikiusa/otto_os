<script module lang="ts">
  import type { ArgoCdApp, ArgoCdAppDetail, ArgoCdRollout, ArgoCdTree } from '../../../lib/api/types';
  // Page memory per connection (DESIGN §11 "Return to the CI page"): the list
  // and the last application read, so a return paints at once and refreshes after.
  const memory = new Map<string, { apps: ArgoCdApp[]; app?: { key: string; detail: ArgoCdAppDetail; tree: ArgoCdTree; rollouts: ArgoCdRollout[] } }>();
</script>

<script lang="ts">
  import { safeJsonParse } from '../../../lib/safeJson';
  // The CI/CD page's Argo CD provider console (DESIGN §8, mockups 6, phone 9
  // and 10; ../providers.ts — the page shell CiPage owns which connection is
  // selected and its switcher). Applications pane (ArgoAppList) and one
  // application (ArgoAppPage); the header's one primary is Sync…, the rest of
  // the actions in ⋯ (a sheet on the phone). Kept state per connection and
  // window (argoViewState.ts). Reads repeat only while the page is visible:
  // the list every 60 s, the open application every 20 s (4 s while a sync
  // runs); the Argo CD watch stream is not proxied by the daemon.
  import { untrack, type Snippet } from 'svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { isProdEnv } from '../../../lib/confirmProd';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { pollWhileVisible, type Poller } from '../../../lib/poll';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import type { ArgoCdActionResult, ArgoCdConnection, ArgoCdHistoryEntry } from '../../../lib/api/types';
  import { appKey, appRows, landingApp, type AppChip } from './argoModel';
  import { appActionItems, runAppAction, runResourceAction, runRollback, type ArgoTarget } from './argoActions';
  import { getArgoViewState, selectArgoApp, setArgoViewState, toggleTreeNode, type ArgoTab } from './argoViewState';
  import { argoOpen } from './argoOpen.svelte';
  import { forgetArgoLinks } from './argoLinks';
  import ArgoAppList from './ArgoAppList.svelte';
  import RollbackReview from './RollbackReview.svelte';
  import { verify, traffic, type Watch } from './deployment';
  import ArgoAppPage from './ArgoAppPage.svelte';

  const SyncModal = lazyComponent(() => import('./ArgoSyncModal.svelte'));
  const ActionsSheet = lazyComponent(() => import('./ArgoActionsSheet.svelte'));

  interface Props {
    connections: ArgoCdConnection[];
    selected: string;
    onselect: (id: string) => void;
    onmanage: () => void;
    onedit?: () => void;
    switcher?: Snippet;
    connectionNotice?: Snippet;
    /** Every CI connection to switch to (CiPage): the phone's ⋯ "Connection" submenu. */
    phoneItems?: () => MenuItem[];
  }
  let { connections, selected, onselect, onmanage, onedit, switcher, phoneItems, connectionNotice }: Props = $props();

  const conn = $derived(connections.find((c) => c.id === selected) ?? connections[0]);
  const connId = $derived(conn.id);
  const prod = $derived(isProdEnv(conn.environment));
  const canEdit = $derived(auth.can('ci', 'edit'));

  let apps = $state.raw<ArgoCdApp[]>([]);
  let appsLoading = $state(true);
  let appsError = $state('');
  // Kept view (argoViewState), mirrored here for rendering.
  let q = $state('');
  let chip = $state<AppChip>('all');
  let folded = $state.raw<string[]>([]);
  let selKey = $state<string | null>(null);
  let tab = $state<ArgoTab>('resources');
  let closed = $state.raw<string[]>([]);
  let listScroll = $state(0);
  let tabScroll = $state.raw<Partial<Record<ArgoTab, number>>>({});
  let logPod = $state<string | null>(null);
  let phoneApp = $state(false);

  let detail = $state.raw<ArgoCdAppDetail | null>(null);
  let tree = $state.raw<ArgoCdTree | null>(null);
  let rollouts = $state.raw<ArgoCdRollout[]>([]);
  let detailError = $state('');
  let watches = $state<Record<string, Watch>>({});
  let review = $state.raw<{ key: string; current: ArgoCdHistoryEntry; entry: ArgoCdHistoryEntry }>();
  let syncOpen = $state(false);
  let sheetOpen = $state(false);

  const foldedSet = $derived(new Set(folded));
  const closedSet = $derived(new Set(closed));
  const selApp = $derived(selKey ? (apps.find((a) => appKey(a) === selKey) ?? null) : null);
  // A string first: a re-read list makes new app objects, and the open
  // application's poller must not restart for that.
  const refKey = $derived(selApp ? JSON.stringify([connId, selApp.name, selApp.app_namespace ?? '']) : null);
  const ref = $derived.by<ArgoAppRef | null>(() => {
    const parsed = safeJsonParse<string[] | null>(refKey, null);
    if (!Array.isArray(parsed) || parsed.length < 3) return null;
    const [connection, app, ns] = parsed;
    return { connection, app, ns: ns || undefined };
  });
  const watch = $derived(refKey ? watches[refKey] : undefined);
  const verification = $derived(watch && detail && tree ? verify(watch, detail, tree) : null);
  /** A sync or a rollout is moving: read the application more often. */
  const busy = $derived(
    (watch && verification?.state === 'waiting' && Date.now() - watch.accepted < 600000) ||
    detail?.operation?.phase === 'Running' || detail?.operation?.phase === 'Terminating' || detail?.health === 'Progressing',
  );

  let listPoller: Poller | null = null;
  let appPoller: Poller | null = null;

  // A connection switch (or the first mount) restores that connection's kept
  // view and paints from page memory, then reads the list.
  $effect(() => {
    const id = connId;
    untrack(() => {
      const v = getArgoViewState(id);
      q = v.q;
      chip = v.chip;
      folded = v.folded;
      tab = v.tab;
      listScroll = v.listScroll;
      tabScroll = v.tabScroll;
      logPod = v.logPod;
      phoneApp = v.phoneApp;
      selKey = v.app;
      closed = v.app ? (v.closed[v.app] ?? []) : [];
      const mem = memory.get(id);
      apps = mem?.apps ?? [];
      appsLoading = !mem;
      appsError = '';
      const warm = mem?.app && mem.app.key === v.app ? mem.app : null;
      detail = warm?.detail ?? null;
      tree = warm?.tree ?? null;
      rollouts = warm?.rollouts ?? [];
      detailError = '';
      review = undefined;
      syncOpen = false;
      sheetOpen = false;
    });
    listPoller = untrack(() => pollWhileVisible((signal) => loadApps(id, signal), { ms: 60_000 }));
    return () => {
      listPoller?.stop();
      listPoller = null;
    };
  });

  async function loadApps(id: string, signal?: AbortSignal): Promise<boolean> {
    try {
      const list = await argocdApi.apps(id, signal);
      if (id !== connId || signal?.aborted) return true;
      apps = list;
      appsError = '';
      memory.set(id, { ...memory.get(id), apps: list });
      land();
      return true;
    } catch (e) {
      if (id === connId && !signal?.aborted) appsError = loadErrorText(e);
      return false;
    } finally {
      if (id === connId && !signal?.aborted) appsLoading = false;
    }
  }

  /** Open the kept application, or the first the list shows. */
  function land(): void {
    const key = landingApp(appRows(apps, q, chip, foldedSet), apps, selKey);
    if (key !== selKey) pick(key, false);
  }

  function pick(key: string | null, push = true): void {
    if (key === selKey) {
      if (push) setPhone(true);
      return;
    }
    review = undefined;
    syncOpen = false;
    sheetOpen = false;
    selKey = key;
    detail = null;
    tree = null;
    rollouts = [];
    detailError = '';
    if (!key) return;
    const v = selectArgoApp(connId, key);
    closed = v.closed[key] ?? [];
    tabScroll = v.tabScroll;
    logPod = v.logPod;
    if (push) setPhone(true);
  }

  function setPhone(open: boolean): void {
    phoneApp = open;
    setArgoViewState(connId, { phoneApp: open });
  }

  // The open application: read now and while visible (faster while it moves).
  $effect(() => {
    const r = ref;
    if (!r) return;
    const key = appKey({ name: r.app, app_namespace: r.ns });
    const opts = {
      get ms() {
        return busy ? 4000 : 20_000;
      },
    };
    appPoller = untrack(() => pollWhileVisible((signal) => loadApp(r, key, signal), opts));
    appPoller.setPaused?.(!untrack(isPageActive));
    return () => {
      appPoller?.stop();
      appPoller = null;
    };
  });

  $effect(() => {
    const paused = !isPageActive();
    listPoller?.setPaused?.(paused);
    appPoller?.setPaused?.(paused);
  });

  async function loadApp(r: ArgoAppRef, key: string, signal: AbortSignal): Promise<boolean> {
    const still = () => !signal.aborted && r.connection === connId && key === selKey;
    try {
      const d = await argocdApi.app(r, signal);
      if (!still()) return true;
      const [t, ro] = await Promise.all([
        argocdApi.tree(r, signal),
        d.resources.some((x) => x.kind === 'Rollout') ? argocdApi.rollouts(r, signal) : Promise.resolve([]),
      ]);
      if (!still()) return true;
      if (watch && !watch.started && refKey && d.last_operation?.started_at && d.last_operation.started_at !== watch.previous && !d.last_operation.dry_run) {
        watches[refKey] = { ...watch, started: d.last_operation.started_at };
      }
      detail = d;
      tree = t;
      rollouts = ro;
      detailError = '';
      apps = apps.map((a) => (appKey(a) === key ? { ...a, sync: d.sync, health: d.health, revision: d.revision, images: d.images, operation: d.operation } : a));
      memory.set(r.connection, { apps, app: { key, detail: d, tree: t, rollouts: ro } });
      return true;
    } catch (e) {
      if (still() && !signal.aborted) detailError = loadErrorText(e);
      return false;
    }
  }

  // Someone asked for one application ("Open in Argo CD").
  $effect(() => {
    if (!argoOpen.pending) return;
    const id = connId;
    untrack(() => {
      const req = argoOpen.take(id);
      if (!req) return;
      const key = appKey({ name: req.app, app_namespace: req.ns });
      q = '';
      chip = 'all';
      setArgoViewState(id, { q: '', chip: 'all' });
      pick(key);
    });
  });

  /** After an action: read the application and the list again now. */
  function acted(res: ArgoCdActionResult | null, owner: string): void {
    if (!res) return;
    forgetArgoLinks();
    if (owner !== connId) return;
    if (res.app) apps = apps.map((a) => (appKey(a) === appKey(res.app!) ? res.app! : a));
    appPoller?.now();
  }

  function trackAction(action: Promise<ArgoCdActionResult | null>): void {
    const owner = connId;
    void action.then(res => acted(res, owner));
  }

  const appAction = (id: 'refresh' | 'hard_refresh' | 'stop') => ref && trackAction(runAppAction(conn, ref, id));
  function resourceAction(action: string, target: ArgoTarget) {
    const ro = rollouts.find(x => x.name === target.name && x.namespace === target.namespace && target.kind === 'Rollout');
    const weights = ro && ro.strategy === 'canary' && ['resume','promote-full','skip-current-step'].includes(action) ? traffic(ro, action === 'promote-full') : '';
    if (ref) trackAction(runResourceAction(conn, ref, action, target, weights));
  }
  function rollback(entry: ArgoCdHistoryEntry) {
    if (refKey && detail?.history[0]) review = { key:refKey, current:detail.history[0], entry };
  }
  const setTab = (t: ArgoTab) => {
    tab = t;
    setArgoViewState(connId, { tab: t });
  };

  const items = $derived(
    detail
      ? appActionItems({
          detail,
          rollouts,
          canEdit,
          onsync: () => (syncOpen = true),
          onapp: appAction,
          onrollback: () => setTab('history'),
          onresource: resourceAction,
        })
      : [],
  );

  const argoUrl = $derived(selApp ? `${conn.url}applications/${selApp.app_namespace ? `${encodeURIComponent(selApp.app_namespace)}/` : ''}${encodeURIComponent(selApp.name)}` : conn.url);

  function more(): MenuItem[] {
    const out: MenuItem[] = [];
    const toMenu = (it: (typeof items)[number]): MenuItem => ({ label: it.label, icon: it.icon, danger: it.danger, disabled: !!it.disabled, title: it.disabled, action: it.run });
    const groups = new Map<string, MenuItem[]>();
    for (const it of items) {
      if (it.id === 'sync') continue;
      if (!it.group) out.push(toMenu(it));
      else {
        const b = groups.get(it.group);
        if (b) b.push(toMenu(it)); else groups.set(it.group, [toMenu(it)]);
      }
    }
    for (const [label, children] of groups) out.push({ label, icon: 'layers', children });
    if (out.length) out.push({ separator: true });
    out.push({ label: 'Open in Argo CD', icon: 'external', action: () => void openExternal(argoUrl) });
    out.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(argoUrl, 'Link') });
    out.push({ separator: true });
    // The phone has no header switcher: every CI connection (Jenkins too) is here.
    if (viewport.navDrawer && phoneItems) out.push(...phoneItems());
    out.push({ label: 'Connections…', icon: 'helm', action: onmanage });
    return out;
  }

  const paneMenu = (): MenuItem[] => [{ label: 'Refresh list', icon: 'refresh', action: () => listPoller?.now() }];
</script>

<div class="argo" class:prod data-testid="argocd-console">
  <PageHeader title="CI/CD" icon="pipeline" class="argo-topbar" {more}>
    {#snippet badge()}
      {#if !viewport.navDrawer}{@render switcher?.()}{/if}
      <EnvBadge env={conn.environment} />
    {/snippet}
    {#snippet actions()}
      {#if canEdit && detail && !viewport.navDrawer}
        <button type="button" class="btn primary" onclick={() => (syncOpen = true)} data-testid="argo-sync-btn">Sync…</button>
      {/if}
    {/snippet}
  </PageHeader>
  {@render connectionNotice?.()}
  <PageBody fill padded={false}>
    {#if apps.length === 0 && (appsLoading || appsError)}
      <LoadState variant="page" empty what="the applications on {conn.name}" loading={appsLoading} error={appsError} onretry={() => listPoller?.now()}>
        {#snippet errorActions()}{#if onedit}<button type="button" class="btn ci-edit" onclick={onedit}>Edit connection…</button>{/if}{/snippet}
      </LoadState>
    {:else}
      <ListDetail module="ci" pane="argocd" name="Apps" open={phoneApp} onback={() => setPhone(false)} empty={apps.length === 0} title={selApp?.name}>
        {#snippet list()}
          <ArgoAppList
            {apps}
            {q}
            {chip}
            folded={foldedSet}
            selected={selKey}
            scroll={listScroll}
            error={appsError}
            menu={paneMenu}
            onq={(v) => {
              q = v;
              setArgoViewState(connId, { q: v });
            }}
            onchip={(c) => {
              chip = c;
              setArgoViewState(connId, { chip: c });
            }}
            onfold={(p) => {
              folded = foldedSet.has(p) ? folded.filter((x) => x !== p) : [...folded, p];
              setArgoViewState(connId, { folded });
            }}
            onselect={(k) => pick(k)}
            onscroll={(top) => setArgoViewState(connId, { listScroll: top })}
            onretry={() => listPoller?.now()}
          />
        {/snippet}

        {#if apps.length === 0}
          <EmptyState
            variant="page"
            icon="helm"
            title="No applications on {conn.name}"
            body="Argo CD shows this account no applications. Create one in Argo CD, or connect with an account that can see them."
            actionLabel="Open in Argo CD"
            actionKind="secondary"
            onaction={() => void openExternal(conn.url)}
          />
        {:else if selApp && ref}
          {#key refKey}
            <ArgoAppPage
              {conn}
              {ref}
              app={selApp}
              {detail}
              {tree}
              {rollouts}
              {verification}
              ondismiss={() => { if (refKey) delete watches[refKey]; }}
              error={detailError}
              {canEdit}
              {tab}
              closed={closedSet}
              {tabScroll}
              {logPod}
              ontab={setTab}
              ontoggle={(uid) => (closed = toggleTreeNode(connId, selKey!, uid))}
              onscroll={(t, top) => {
                tabScroll = { ...tabScroll, [t]: top };
                setArgoViewState(connId, { tabScroll });
              }}
              onlogpod={(p) => {
                logPod = p;
                setArgoViewState(connId, { logPod: p });
              }}
              onretry={() => appPoller?.now()}
              onsync={() => (syncOpen = true)}
              onrefresh={() => appAction('refresh')}
              onactions={() => (sheetOpen = true)}
              onrollback={rollback}
              onresource={resourceAction}
            />
          {/key}
        {:else}
          <LoadState variant="page" empty what="the application" loading />
        {/if}
      </ListDetail>
    {/if}
  </PageBody>
</div>

{#if review && review.key === refKey && ref && review.current.id === detail?.history[0]?.id && !detail?.auto_sync}
  <RollbackReview {apps} current={review.current} entry={review.entry} r={ref}
    onclose={() => review = undefined}
    onreview={(sequence) => {
      if (review && ref) trackAction(runRollback(conn, ref, review.entry, sequence, review.current));
      review = undefined;
    }} />
{/if}
{#if syncOpen && detail && ref && SyncModal.component}
  <SyncModal.component
    {conn}
    r={ref}
    {detail}
    onclose={() => (syncOpen = false)}
    ondone={(res: ArgoCdActionResult, target: ArgoAppRef, tracking?: Watch) => {
      if (tracking) watches[JSON.stringify([target.connection, target.app, target.ns ?? ''])] = tracking;
      if (ref === target) syncOpen = false;
      acted(res, target.connection);
    }}
  />
{/if}
{#if sheetOpen && selApp && ActionsSheet.component}
  <ActionsSheet.component {conn} app={selApp.name} {items} onclose={() => (sheetOpen = false)} />
{/if}

<style>
  .argo {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .argo.prod :global(.argo-topbar) {
    box-shadow: inset 0 -2px 0 color-mix(in srgb, var(--danger) 60%, transparent);
  }
</style>
