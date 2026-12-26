<script lang="ts">
  // Lazy-loaded Launch target selector popover for `IdeRunToolbar.svelte`.
  import { tick, untrack } from 'svelte';
  import { effectiveCssZoom, placeAnchored, type AnchorPlacement } from '../../../lib/anchorPlace';
  import { dialogFocus } from '../../../lib/dialogFocus';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { GUTTER_TARGET_ID, ide, ideBasename, type IdeRunConfig } from '../ideStore.svelte';
  import {
    CURRENT_FILE_CONFIG_ID, currentFileRunnable, orderDetectedForLanguage, saveLaunchMemory,
  } from '../store/ideLaunchTarget';
  import { UNITY_ATTACH_RUNNER, unityTargetLabel } from '../debug/ideUnityAttach';
  import { refreshUnityEditors, unityAttach } from '../debug/ideUnityState.svelte';
  import { attachDialog } from '../debug/ideAttachState.svelte';
  import { openRunOnMac } from '../../../lib/remoteWork/runOnMacDialog.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';

  interface Props {
    triggerEl: HTMLButtonElement | undefined;
    selectedConfig: IdeRunConfig | null;
    onclose: () => void;
  }

  let { triggerEl, selectedConfig, onclose }: Props = $props();

  let filter = $state('');
  let popEl = $state<HTMLDivElement | undefined>(undefined);
  let filterEl = $state<HTMLInputElement | undefined>(undefined);
  let width = $state(360);
  let pos = $state.raw<AnchorPlacement>({ left: 12, top: 48, maxH: 400 });

  const savedConfigs = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    return ide.runConfigs.filter((c) => !c.auto_detected && (!q || c.name.toLowerCase().includes(q) || c.runner.toLowerCase().includes(q)));
  });

  // The active file's ecosystem first: a Python file lists its Python targets
  // before Go/Maven/Shell ones.
  const detectedConfigs = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const hits = ide.runConfigs.filter((c) => Boolean(c.auto_detected) && (!q || c.name.toLowerCase().includes(q) || c.runner.toLowerCase().includes(q)));
    return orderDetectedForLanguage(hits, ide.activeTab?.language);
  });

  /** Something runs: the toolbar shows Stop, so starting another lives here. */
  const busy = $derived(
    ide.activeRun?.status === 'running' || Boolean(ide.activeDebug && ide.activeDebug.state !== 'terminated' && ide.activeDebug.state !== 'error'),
  );

  const currentFile = $derived(currentFileRunnable(ide.activeTab));
  const currentFileActive = $derived(!selectedConfig && ide.selectedConfigId !== GUTTER_TARGET_ID);

  const repoSuites = $derived.by(() => {
    const roots =
      ide.projectRoots.length > 0
        ? ide.projectFolders
        : ide.target.root
          ? [{ path: ide.target.root, name: ideBasename(ide.target.root), is_primary: true }]
          : [];
    const q = filter.trim().toLowerCase();
    return roots.filter(
      (r) => !q || r.name.toLowerCase().includes(q) || r.path.toLowerCase().includes(q),
    );
  });

  function closePopover(restoreFocus = true): void {
    onclose();
    if (restoreFocus && triggerEl?.isConnected) {
      queueMicrotask(() => triggerEl?.focus({ preventScroll: true }));
    }
  }

  function clampPosition(): void {
    if (typeof window === 'undefined' || !triggerEl) return;
    const z = effectiveCssZoom(popEl ?? triggerEl);
    width = Math.max(250, Math.min(400, window.innerWidth / z - 16));
    if (popEl) {
      pos = placeAnchored(triggerEl, popEl, { prefer: 'below', align: 'end', zoom: z });
    }
  }

  $effect(() => {
    clampPosition();
    void tick().then(() => {
      clampPosition();
      if (filterEl) filterEl.focus();
      else popEl?.focus();
    });
  });

  $effect(() => {
    void savedConfigs.length;
    void detectedConfigs.length;
    void repoSuites.length;
    void tick().then(clampPosition);
  });

  $effect(() => {
    const onResize = (): void => clampPosition();
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('resize', onResize);
    };
  });

  // A project opens on the fast read, which has no detected targets: this menu
  // is where they are looked for, so opening it asks for the full read (once).
  let askedFull = false;
  $effect(() => {
    if (askedFull || !ide.target.root || ide.envLoading || ide.envState.envFullLoaded) return;
    askedFull = true;
    untrack(() => void ide.loadEnvironments());
  });

  // "Attach to Unity Editor · … · running": one cheap daemon file read per open.
  const hasUnity = $derived(ide.runConfigs.some((c) => c.runner === UNITY_ATTACH_RUNNER));
  $effect(() => {
    if (!hasUnity) return;
    untrack(() => {
      const unity = ide.runConfigs.find((c) => c.runner === UNITY_ATTACH_RUNNER);
      void refreshUnityEditors(ide.targetPayload, unity?.cwd);
    });
  });

  function selectTarget(id: string): void {
    ide.selectedConfigId = id;
    if (id !== GUTTER_TARGET_ID) saveLaunchMemory(ide.target, { selected: id });
    closePopover(true);
  }
</script>

<div class="run-backdrop" role="presentation" onclick={() => closePopover(true)}></div>
<div
  bind:this={popEl}
  class="run-popover"
  role="dialog"
  aria-modal="true"
  aria-label="Launch targets"
  tabindex="-1"
  use:dialogFocus={() => closePopover(true)}
  style:left="{pos.left}px"
  style:top="{pos.top}px"
  style:inline-size="{width}px"
  style:max-block-size="{pos.maxH}px"
  data-testid="ide-run-config-popover"
>
  {#if ide.runConfigs.length + ide.projectRoots.length > 4}
    <div class="run-filter-row">
      <Icon name="search" size={12} />
      <input
        bind:this={filterEl}
        class="run-filter-in"
        type="search"
        dir="ltr"
        aria-label="Filter launch targets"
        placeholder="Filter targets…"
        bind:value={filter}
      />
    </div>
  {/if}

  <div class="run-list">
    <button
      type="button"
      class="run-item"
      class:is-active={currentFileActive}
      aria-current={currentFileActive ? 'true' : undefined}
      disabled={!currentFile.ok}
      title={currentFile.ok ? `Run or debug ${ide.activeTab?.name ?? 'the active file'}` : (currentFile.reason ?? undefined)}
      onclick={() => selectTarget(CURRENT_FILE_CONFIG_ID)}
      data-testid="ide-run-target-current-file"
    >
      <span class="run-item-name" dir="ltr">
        Current file{#if ide.activeTab}<span class="run-item-sub">{` — ${ide.activeTab.name}`}</span>{/if}
      </span>
      {#if !currentFile.ok}<span class="run-item-why">{currentFile.reason}</span>{/if}
    </button>

    {#if ide.envState.gutterTarget}
      {@const item = ide.envState.gutterTarget}
      {@const active = ide.selectedConfigId === GUTTER_TARGET_ID}
      <div class="run-sec">From the editor</div>
      <button type="button" class="run-item" class:is-active={active} aria-current={active ? 'true' : undefined} onclick={() => selectTarget(GUTTER_TARGET_ID)} data-testid="ide-run-gutter-target">
        <span class="run-item-name" dir="ltr">{item.label.replace(/^Run /, '')}</span>
        <Badge tone="neutral" variant="outline" label={ideBasename(item.run_spec.target_path || item.run_spec.cwd || '')} />
      </button>
    {/if}

    {#if savedConfigs.length > 0}
      <div class="run-sec">Saved configurations</div>
      {#each savedConfigs as cfg (cfg.id)}
        {@const active = selectedConfig?.id === cfg.id}
        <button type="button" class="run-item" class:is-active={active} aria-current={active ? 'true' : undefined} onclick={() => selectTarget(cfg.id)}>
          <span class="run-item-name" dir="ltr">{cfg.name}</span>
          <Badge tone="neutral" variant="outline" label={cfg.runner} />
        </button>
      {/each}
    {/if}

    {#if detectedConfigs.length > 0}
      <div class="run-sec">Auto-detected</div>
      {#each detectedConfigs as cfg (cfg.id)}
        {@const active = selectedConfig?.id === cfg.id}
        <button type="button" class="run-item" class:is-active={active} aria-current={active ? 'true' : undefined} onclick={() => selectTarget(cfg.id)}>
          <span class="run-item-name" dir="ltr">{cfg.runner === UNITY_ATTACH_RUNNER ? unityTargetLabel(cfg.name, unityAttach.editors) : cfg.name}</span>
          <Badge tone="info" variant="outline" label="auto" />
        </button>
      {/each}
    {/if}

    {#if repoSuites.length > 0}
      <div class="run-sec">Repository test suites</div>
      {#each repoSuites as repo (repo.path)}
        <div class="run-repo-row" data-testid="ide-repo-test-suite-row">
          <span class="run-item-name" dir="ltr" title={repo.path}>{repo.name}</span>
          <div class="run-repo-actions">
            <button
              type="button"
              class="icon-btn"
              aria-label={`Run all tests in ${repo.name}`}
              title={`Run all tests in ${repo.name}`}
              onclick={() => {
                closePopover(false);
                void ide.runRepoTests(repo.path, 'run');
              }}
              data-testid="ide-repo-run-tests-btn"
            >
              <Icon name="play" size={12} />
            </button>
            <button
              type="button"
              class="icon-btn"
              aria-label={`Run all tests with coverage in ${repo.name}`}
              title={`Run all tests with coverage in ${repo.name}`}
              onclick={() => {
                closePopover(false);
                void ide.runRepoTests(repo.path, 'coverage');
              }}
              data-testid="ide-repo-coverage-tests-btn"
            >
              <Icon name="shield" size={12} />
            </button>
            <button
              type="button"
              class="icon-btn"
              aria-label={`Debug all tests in ${repo.name}`}
              title={`Debug all tests in ${repo.name}`}
              onclick={() => {
                closePopover(false);
                void ide.runRepoTests(repo.path, 'debug');
              }}
              data-testid="ide-repo-debug-tests-btn"
            >
              <Icon name="bug" size={12} />
            </button>
          </div>
        </div>
      {/each}
    {/if}

    {#if savedConfigs.length === 0 && detectedConfigs.length === 0 && repoSuites.length === 0}
      <div class="run-empty">Create a named configuration below to run something other than the active file.</div>
    {/if}
  </div>

  <div class="run-footer">
    {#if busy && selectedConfig?.runner !== UNITY_ATTACH_RUNNER}
      <button type="button" class="btn small" title="Run the selected target beside the one running" onclick={() => { closePopover(true); void ide.startRun(); }} data-testid="ide-run-another-btn">
        <Icon name="play" size={12} />
        <span>Run another</span>
      </button>
    {/if}
    <button type="button" class="btn small" onclick={() => { onclose(); ide.openEnvironmentsModal('configs'); }} data-testid="ide-edit-configs-btn">
      <Icon name="gear" size={12} />
      <span>Edit configurations…</span>
    </button>
    {#if ide.target.kind === 'local' && auth.isRoot}
      <button type="button" class="btn small" onclick={() => { onclose(); attachDialog.open = true; }} data-testid="ide-attach-open">
        <Icon name="bug" size={12} />
        <span>Attach to process…</span>
      </button>
      <button type="button" class="btn small" title="Run a command of this project on another Mac" onclick={() => { onclose(); openRunOnMac(ide.target.root, selectedConfig); }} data-testid="ide-run-on-mac">
        <Icon name="external" size={12} />
        <span>Run on another Mac…</span>
      </button>
    {/if}
    <button type="button" class="btn small" onclick={() => { onclose(); ide.openSettings('build.env'); }}>
      <Icon name="terminal" size={12} />
      <span>Shell env &amp; vars…</span>
    </button>
    <button type="button" class="btn small" onclick={() => { onclose(); ide.openSettings('project.sdks'); }}>
      <Icon name="box" size={12} />
      <span>SDKs…</span>
    </button>
  </div>
</div>

<style>
  .run-backdrop { position: fixed; inset: 0; z-index: var(--z-popover-backdrop); }
  .run-popover {
    position: fixed; z-index: var(--z-popover); display: flex; flex-direction: column;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius-m); box-shadow: var(--glass-shadow); overflow: hidden;
  }
  .run-filter-row { display: flex; align-items: center; gap: 6px; padding-block: 6px; padding-inline: 10px; border-block-end: 1px solid var(--border); background: var(--surface-2); color: var(--text-dim); }
  .run-filter-row:focus-within { border-color: var(--accent); box-shadow: inset 0 -1px 0 var(--accent); }
  .run-filter-in { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font-size: var(--fs-xs); outline: none; }
  .run-list { flex: 1; min-block-size: 0; overflow-y: auto; padding: 6px; display: flex; flex-direction: column; gap: 2px; }
  .run-sec { padding-block: 4px 2px; padding-inline: 6px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .run-empty { padding: 8px 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .run-item {
    display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-block: 6px; padding-inline: 8px;
    border: 1px solid transparent; border-radius: var(--radius-s); background: transparent; color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer;
  }
  .run-item:hover { background: var(--hover); }
  .run-item.is-active { background: var(--sel-fill); box-shadow: var(--sel-edge); font-weight: 600; }
  .run-item:disabled { cursor: default; color: var(--text-dim); }
  .run-item:disabled:hover { background: transparent; }
  .run-item-sub { font-weight: 400; color: var(--text-dim); }
  .run-item.is-active .run-item-sub { color: inherit; }
  .run-item-why { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-xs); color: var(--text-dim); }
  .run-item-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .run-repo-row {
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
    padding-block: 4px; padding-inline: 8px; border-radius: var(--radius-s);
    color: var(--text); font-size: var(--fs-xs);
  }
  .run-repo-row:hover { background: var(--hover); }
  .run-repo-actions { display: inline-flex; align-items: center; gap: 2px; flex-shrink: 0; }
  .run-footer { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 6px; border-block-start: 1px solid var(--border); background: var(--surface-2); }
</style>
