<script lang="ts">
  // Services: every run configuration of the open project, one row each, with Run, Debug,
  // Stop and Restart (JetBrains' Services tool window). Live ones (running, debugging,
  // stopping) sit in "Running" at the top, the rest alphabetical per project folder. Stop
  // asks the program to end; pressed again (the button turns into Kill) it kills the whole
  // process group at once; the same for Restart. A row with a run shows its output in the
  // Run panel, a debugging one its session. Filter, selection, scroll and collapsed groups
  // are kept per project.
  import { getContext, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { ide, ideBasename, ideTargetKey, type IdeRunConfig } from '../ideStore.svelte';
  import { findContainingRoot } from '../shell/ideProjectHelpers';
  import { useDebugSessionSync } from '../store/ideLiveSync.svelte';
  import { debugService, restartDebugSession, selectDebugSession, serviceDebugSessions, stopDebugSession } from './ideServiceDebug';
  import { ideServicesLive } from './ideServicesLive.svelte';
  import { loadServicesView, saveServicesView, serviceItems, serviceRows, stateLabel, type ServiceRow } from './ideServicesModel';

  const dockVisible = getContext<(() => boolean) | undefined>('ide-dock-visible');
  const phone = $derived(viewport.navDrawer);

  const projectKey = $derived(ideTargetKey(ide.target));
  let viewKey = untrack(() => projectKey);
  let view = $state(loadServicesView(viewKey));
  let listEl = $state<HTMLDivElement | undefined>();
  let scrollRestored = false;

  // Another project: its own filter, selection, folds and scroll.
  $effect(() => {
    const k = projectKey;
    if (k === viewKey) return;
    viewKey = k;
    view = loadServicesView(k);
    scrollRestored = false;
  });
  $effect(() => {
    const v = $state.snapshot(view);
    untrack(() => saveServicesView(viewKey, v));
  });

  // One live stream while the list is on screen.
  $effect(() => {
    const on = (dockVisible?.() ?? true) && Boolean(ide.target.root) && !ide.collabIsGuest;
    void ide.target.kind; void ide.target.connection_id;
    if (!on) return;
    // After a reload the debug sessions are followed from here too, so their rows say Debugging.
    const ctl = new AbortController();
    const unfollow = untrack(() => ideServicesLive.follow(ide.targetQuery()));
    untrack(() => void ide.debugHub.followLive(ctl.signal));
    return () => { ctl.abort(); unfollow(); };
  });
  useDebugSessionSync(() => (dockVisible?.() ?? true) && !ide.collabIsGuest);
  // The detected configurations come with the full environment load: once per project
  // (a failed one shows Retry instead of trying again by itself).
  let envAskedFor = '';
  $effect(() => {
    const k = projectKey;
    if (!ide.target.root || k === envAskedFor || ide.envState.envFullLoaded || ide.envLoading) return;
    envAskedFor = k;
    untrack(() => void ide.loadEnvironments());
  });

  function groupOf(cfg: IdeRunConfig): string {
    // `/tmp` ≡ `/private/tmp`: the daemon answers canonical paths, a picked folder may not be.
    const p = cfg.cwd || cfg.target_path;
    return (p && findContainingRoot(p, ide.projectRoots)?.path) || ide.target.root;
  }
  function groupLabel(path: string): string {
    return ide.projectRoots.find((r) => r.path === path)?.name || ideBasename(path) || path;
  }

  const rows = $derived(serviceRows(ide.runConfigs, ideServicesLive.runs, serviceDebugSessions(), groupOf));
  const items = $derived(serviceItems(rows, view.filter, view.collapsed, groupLabel));
  const liveCount = $derived(rows.filter((r) => r.live).length);

  $effect(() => {
    // After the detected configurations and the first live frame: rows they add above
    // would shift the list.
    if (scrollRestored || !listEl || items.length === 0 || ideServicesLive.loading) return;
    if (ide.envLoading || !(ide.envState.envFullLoaded || ide.envError)) return;
    scrollRestored = true;
    listEl.scrollTop = view.scrollTop;
  });
  let scrollTimer: ReturnType<typeof setTimeout> | undefined;
  function onScroll(): void {
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      scrollTimer = undefined;
      if (listEl) view.scrollTop = Math.round(listEl.scrollTop);
    }, 200);
  }
  $effect(() => () => {
    clearTimeout(scrollTimer);
    scrollTimer = undefined;
  });

  function toggleGroup(id: string): void {
    view.collapsed = view.collapsed.includes(id) ? view.collapsed.filter((g) => g !== id) : [...view.collapsed, id];
  }

  const runIt = (row: ServiceRow): void => void ide.startRun({ configId: row.cfg.id, stayOnTab: true });
  const debugIt = (row: ServiceRow): void => void debugService(row.cfg.id);

  async function stopIt(row: ServiceRow): Promise<void> {
    if (row.debug) return stopDebugSession(row.debug.id);
    if (row.run?.status !== 'running') return;
    const r = await ide.stopRun(row.run.id, Boolean(row.run.stopping));
    if (r) ideServicesLive.patch(r);
  }
  function restartIt(row: ServiceRow): void {
    if (row.debug) { void restartDebugSession(row.debug); return; }
    if (row.run?.status !== 'running') { runIt(row); return; }
    void ide.restartRun(row.run.id, () => ide.startRun({ configId: row.cfg.id, stayOnTab: true }));
  }
  function openRow(row: ServiceRow): void {
    view.selected = row.cfg.id;
    if (row.debug) selectDebugSession(row.debug.id);
    else if (row.run) void ide.showRun(row.run.id);
  }
  const killing = (row: ServiceRow): boolean => row.state === 'stopping';

  function rowMenu(e: MouseEvent, row: ServiceRow): void {
    view.selected = row.cfg.id;
    const items: MenuItem[] = row.live
      ? [
          { label: killing(row) ? 'Kill now' : 'Stop', icon: killing(row) ? 'zap' : 'stop', action: () => void stopIt(row) },
          { label: killing(row) ? 'Kill and restart' : 'Restart', icon: 'refresh', action: () => restartIt(row) },
        ]
      : [
          { label: 'Run', icon: 'play', action: () => runIt(row) },
          { label: 'Debug', icon: 'bug', action: () => debugIt(row) },
        ];
    if (row.run || row.debug) items.push({ label: row.debug ? 'Show debug session' : 'Show output', icon: 'terminal', action: () => openRow(row) });
    items.push({ separator: true });
    if (row.cfg.auto_detected) {
      items.push({ label: 'Save configuration', icon: 'pin', action: () => void ide.saveRunConfig({ ...row.cfg }) });
    }
    items.push({ label: 'Edit configurations…', icon: 'gear', action: () => ide.openEnvironmentsModal('configs') });
    ctxMenu.show(e, items);
  }
</script>

<section class="svc" class:phone aria-label="Services" data-testid="ide-services">
  <div class="svc-bar">
    <div class="input-group svc-filter">
      <Icon name="search" size={12} />
      <input type="search" dir="ltr" aria-label="Filter services" placeholder="Filter services…" bind:value={view.filter} data-testid="ide-services-filter" />
    </div>
    <span class="svc-count dim" aria-live="polite">{liveCount > 0 ? `${liveCount} running · ` : ''}{rows.length}</span>
    <button type="button" class="icon-btn" aria-label="Add a run configuration" title="Add a run configuration" onclick={() => ide.openEnvironmentsModal('configs')}><Icon name="plus" size={13} /></button>
  </div>

  <LoadState what="live run states" variant="compact" error={ideServicesLive.error} onretry={() => ideServicesLive.retry()} />

  {#if !ide.hasTarget}
    <EmptyState icon="server" title="No project open" body="Open a project to see its services." />
  {:else}
    <LoadState
      what="run configurations"
      loading={ide.envLoading}
      error={ide.runConfigs.length === 0 ? ide.envError : null}
      empty={ide.runConfigs.length === 0}
      onretry={() => void ide.loadEnvironments()}
    >
      {#snippet emptyView()}
        <EmptyState icon="server" title="No run configurations" body="Services lists the project’s run configurations." actionLabel="Add configuration" onaction={() => ide.openEnvironmentsModal('configs')} />
      {/snippet}
      <div class="svc-list" role="list" bind:this={listEl} onscroll={onScroll} data-testid="ide-services-list">
        {#each items as it (it.kind === 'group' ? `g:${it.id}` : it.row.cfg.id)}
          {#if it.kind === 'group'}
            <button type="button" class="svc-group" aria-expanded={!it.collapsed} onclick={() => toggleGroup(it.id)}>
              <Icon name={it.collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
              <span class="ellipsis" dir="auto">{it.label}</span>
              <span class="dim">{it.count}</span>
            </button>
          {:else}
            {@const row = it.row}
            <div class="svc-row" class:is-selected={view.selected === row.cfg.id} role="listitem" oncontextmenu={(e) => { e.preventDefault(); rowMenu(e, row); }}>
              <button type="button" class="svc-main" title={row.run || row.debug ? `${row.cfg.name}: show ${row.debug ? 'the debug session' : 'its output'}` : row.cfg.name} onclick={() => openRow(row)}>
                <span class="svc-dot" data-state={row.state} aria-hidden="true"></span>
                <span class="svc-name ellipsis" dir="auto">{it.name}</span>
                {#if !phone}<span class="svc-kind dim ellipsis" dir="ltr">{row.cfg.runner.replaceAll('_', ' ')}</span>{/if}
                <span class="svc-state" data-state={row.state}>{stateLabel(row)}</span>
              </button>
              {#if row.live}
                <button type="button" class="svc-act" class:is-kill={killing(row)} aria-label={killing(row) ? `Kill ${row.cfg.name} now` : `Stop ${row.cfg.name}`} title={killing(row) ? 'Still stopping: kill it now' : 'Stop (press again to kill)'} onclick={() => void stopIt(row)} data-testid="ide-services-stop">
                  <Icon name={killing(row) ? 'zap' : 'stop'} size={13} />{#if killing(row)}<span>Kill</span>{/if}
                </button>
                {#if !phone}
                  <button type="button" class="svc-act" aria-label={killing(row) ? `Kill and restart ${row.cfg.name}` : `Restart ${row.cfg.name}`} title={killing(row) ? 'Kill it now and start it again' : 'Restart (press again to kill and start)'} onclick={() => restartIt(row)} data-testid="ide-services-restart"><Icon name="refresh" size={13} /></button>
                {/if}
              {:else}
                <button type="button" class="svc-act" aria-label={`Run ${row.cfg.name}`} title="Run" onclick={() => runIt(row)} data-testid="ide-services-run"><Icon name="play" size={13} /></button>
                {#if !phone}
                  <button type="button" class="svc-act" aria-label={`Debug ${row.cfg.name}`} title="Debug" onclick={() => debugIt(row)} data-testid="ide-services-debug"><Icon name="bug" size={13} /></button>
                {/if}
              {/if}
              <button type="button" class="svc-act" aria-label={`More for ${row.cfg.name}`} title="More" onclick={(e) => rowMenu(e, row)}><Icon name="more" size={13} /></button>
            </div>
          {/if}
        {:else}
          <p class="svc-none dim">No services match “{view.filter}”.</p>
        {/each}
      </div>
    </LoadState>
  {/if}
</section>

<style>
  .svc { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; }
  .svc-bar { display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-1) var(--sp-2); border-block-end: 1px solid var(--border); }
  .svc-filter { flex: 1; min-inline-size: 0; }
  .svc-count { font-size: var(--fs-xs); white-space: nowrap; }
  .svc-list { flex: 1; min-block-size: 0; overflow-y: auto; overflow-x: hidden; }
  .svc-group {
    display: flex; align-items: center; gap: var(--sp-1); inline-size: 100%; padding: var(--sp-1) var(--sp-2);
    background: var(--surface-2); border: 0; border-block-end: 1px solid var(--border); color: var(--text-dim);
    font-size: var(--fs-xs); font-weight: 600; text-align: start; cursor: pointer;
  }
  .svc-group:hover { color: var(--text); }
  /* Rows off screen skip layout and paint: 100+ services stay cheap. */
  .svc-row { display: flex; align-items: center; gap: 2px; padding-inline-end: var(--sp-1); content-visibility: auto; contain-intrinsic-size: auto 30px; }
  .svc-row:hover { background: var(--hover); }
  .svc-row.is-selected { background: var(--sel-fill); box-shadow: var(--sel-edge); font-weight: 600; }
  .svc-main {
    flex: 1; min-inline-size: 0; display: flex; align-items: center; gap: var(--sp-2); min-block-size: 30px;
    padding-inline: var(--sp-3) var(--sp-1); background: none; border: 0; color: var(--text); font-size: var(--fs-s); text-align: start; cursor: pointer;
  }
  .svc-name { flex: 0 1 auto; min-inline-size: 0; }
  .svc-kind { flex: 1 1 0; min-inline-size: 0; font-size: var(--fs-xs); }
  .svc-state { margin-inline-start: auto; font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .svc-state[data-state='running'], .svc-state[data-state='debugging'] { color: var(--success); }
  .svc-state[data-state='paused'], .svc-state[data-state='stopping'] { color: var(--warning); }
  .svc-state[data-state='exited'] { color: var(--danger); }
  .svc-dot { flex: none; inline-size: 8px; block-size: 8px; border-radius: 50%; background: var(--border-strong); }
  .svc-dot[data-state='running'] { background: var(--success); }
  .svc-dot[data-state='debugging'] { background: var(--info); }
  .svc-dot[data-state='paused'], .svc-dot[data-state='stopping'] { background: var(--warning); }
  .svc-dot[data-state='exited'] { background: var(--danger); }
  .svc-act {
    flex: none; display: inline-flex; align-items: center; gap: 4px; min-inline-size: 26px; block-size: 26px; justify-content: center;
    padding-inline: 4px; background: none; border: 0; border-radius: var(--radius-s); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer;
  }
  .svc-act:hover { background: var(--hover); color: var(--text); }
  .svc-act.is-kill { color: var(--danger); background: var(--danger-soft); font-weight: 600; padding-inline: 8px; }
  .svc-none { padding: var(--sp-3); font-size: var(--fs-s); }
  @media (pointer: coarse) {
    .svc-main, .svc-group { min-block-size: 44px; }
    .svc-act { min-inline-size: 44px; block-size: 44px; }
    .svc-row { contain-intrinsic-size: auto 44px; }
  }
  /* A phone gets touch-size rows even when it reports a fine pointer. */
  .phone :is(.svc-main, .svc-group) { min-block-size: 44px; }
  .phone .svc-act { min-inline-size: 44px; block-size: 44px; }
  .phone .svc-row { contain-intrinsic-size: auto 44px; }
</style>
