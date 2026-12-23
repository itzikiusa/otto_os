<script lang="ts">
  // GoLand-style Run / Debug configuration selector & execution cluster:
  // `[Config Selector ▾] [▶ Run] [🐞 Debug]`. While something runs or is being
  // debugged, Stop takes Run's place; the selector's menu still starts another. Launch
  // settings are in that menu too, Coverage in the IDE ⋯ menu. `compact` (the stacked phone layout) keeps only Run/Stop, as an icon:
  // Debug, Coverage and the configs move to ⋯ so the header stays one row.
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { GUTTER_TARGET_ID, ide, type IdeRunConfig } from '../ideStore.svelte';
  import { ideDevices } from '../devices/ideDevicesState.svelte';
  import { launchSelectorLabel } from '../store/ideLaunchTarget';
  import { ATTACH_ONLY_TITLE, UNITY_ATTACH_RUNNER, unityTargetLabel } from '../debug/ideUnityAttach';
  import { unityAttach } from '../debug/ideUnityState.svelte';
  import { ideLayout } from './ideLayout.svelte';
  import { ideShortcutLabel, type IdeShortcutId } from './ideShortcuts';
  import { api } from '../../../lib/api/client';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { stopChoices } from '../store/ideRunStop';
  import type { IdeRunState } from '../store/ideTypes';
  import { bridgeEnvCache } from './networkBridgeGuard.svelte';
  import { formatBridgeToolbarLabel } from './networkBridgeModel';

  const IdeRunConfigPopoverLazy = lazyComponent(() => import('./IdeRunConfigPopover.svelte'));

  // With several runs or debug sessions live, Stop lists them instead of picking the shown one.
  async function stopClick(e: MouseEvent): Promise<void> {
    const runs = await api.get<{ runs: IdeRunState[] }>(`/ide/runs?${ide.targetQuery()}`).then((r) => r.runs ?? [], () => []);
    const choices = stopChoices(runs, ide.debugHub.items);
    if (!choices) return void ide.stopActiveExecution();
    ctxMenu.show(e, choices.map((c) => ({
      label: c.label, icon: c.kind === 'debug' ? 'bug' : c.force ? 'zap' : 'stop',
      action: () => void (c.kind === 'debug' ? ide.debugHub.stop(c.id) : ide.stopRun(c.id, c.force)),
    })));
  }

  let { compact = false }: { compact?: boolean } = $props();

  let menuOpen = $state(false);
  let triggerEl = $state<HTMLButtonElement | undefined>(undefined);

  const isRunning = $derived(ide.activeRun?.status === 'running');
  /** Stop was pressed and the run or debug session is still ending: Stop again kills it. */
  const isKilling = $derived((isRunning && Boolean(ide.activeRun?.stopping)) || ide.debugStopping);
  /** The command's key in the chosen keymap, in brackets, or nothing when it has none. */
  function keyHint(id: IdeShortcutId): string {
    const key = ideShortcutLabel(id, ide.keymapPreset);
    return key ? ` (${key})` : '';
  }
  const stopTitle = $derived(isKilling ? 'Still stopping: kill it now' : `Stop active session${keyHint('stop')}; press again to kill`);
  const isDebugging = $derived(
    Boolean(ide.activeDebug && ide.activeDebug.state !== 'terminated' && ide.activeDebug.state !== 'error'),
  );
  const gutterTarget = $derived(ide.selectedConfigId === GUTTER_TARGET_ID ? ide.envState.gutterTarget : null);
  // No match (`current-file`, nothing picked yet) = the file being looked at;
  // never the first configuration by position.
  const selectedConfig = $derived<IdeRunConfig | null>(
    ide.runConfigs.find((c) => c.id === ide.selectedConfigId) ?? null,
  );
  const attachOnly = $derived(selectedConfig?.runner === UNITY_ATTACH_RUNNER);
  const selectorLabel = $derived(
    gutterTarget?.label.replace(/^Run /, '')
      || (attachOnly && selectedConfig ? unityTargetLabel(selectedConfig.name, unityAttach.editors) : launchSelectorLabel(selectedConfig, ide.activeTab)),
  );
  const bridgeLabel = $derived(
    ide.target.kind === 'local' ? formatBridgeToolbarLabel(ide.projectEnv?.network_bridge) : null,
  );
  const isProdBridge = $derived(
    ide.target.kind === 'local' && bridgeEnvCache.isProdBridge(ide.projectEnv?.network_bridge),
  );
  // Narrow tablets (iPad portrait 834 px, Android tablet 712 px) stay in workbench mode
  // but leave the device pill out so PageHeader stays uncluttered.
  const narrowWorkbench = $derived(ideLayout.width > 0 && ideLayout.width < 960);
  const mobileTarget = $derived(ideDevices.selectedDevice);
  const showDevicePill = $derived(!narrowWorkbench && ideDevices.hasMobileContext);

  $effect(() => {
    if (ide.target.kind === 'local' && ide.projectEnv?.network_bridge?.enabled) {
      void bridgeEnvCache.ensureLoaded(ide.target.workspace_id);
    }
  });
</script>

{#if !compact}
  <div class="run-cluster" class:is-narrow={narrowWorkbench} data-keep role="group" aria-label="Launch controls">
    {#if showDevicePill}
      <button
        type="button"
        class="run-device-btn"
        class:is-booted={mobileTarget?.state === 'booted'}
        title={mobileTarget
          ? `Mobile target: ${mobileTarget.name} (${mobileTarget.state}) — click to manage devices`
          : 'Manage mobile simulators & emulators'}
        onclick={() => ide.openBottomTab('devices')}
        data-testid="ide-run-device-pill"
      >
        <Icon name="phone" size={12} />
        <span class="run-cfg-label" dir="ltr">{mobileTarget ? mobileTarget.name : 'Devices'}</span>
      </button>
    {/if}
    {#if bridgeLabel}
      <button
        type="button"
        class="run-bridge-btn"
        class:is-prod={isProdBridge}
        title={isProdBridge
          ? 'Active PRODUCTION cluster / SSH network bridge — click to configure'
          : 'Active cluster / SSH network bridge — click to configure'}
        onclick={() => ide.openEnvironmentsModal('env')}
        data-testid="ide-netbridge-toolbar-pill"
      >
        <Icon name="helm" size={12} />
        {#if isProdBridge}
          <span class="run-bridge-prod">PROD</span>
        {/if}
        <span class="run-cfg-label" dir="ltr">{bridgeLabel}</span>
      </button>
    {/if}
    <button
      bind:this={triggerEl}
      type="button"
      class="run-cfg-btn"
      aria-label={`Launch target: ${selectorLabel}`}
      title={`Launch target: ${selectorLabel}`}
      aria-haspopup="dialog"
      aria-expanded={menuOpen}
      onclick={() => (menuOpen = !menuOpen)}
      onpointerenter={() => IdeRunConfigPopoverLazy.prefetch()}
      data-testid="ide-run-config-select"
    >
      <span class="run-cfg-label" dir="ltr">{selectorLabel}</span>
      <Icon name="chevronDown" size={12} />
    </button>

    {#if isRunning || isDebugging}
      <button
        type="button"
        class="btn small run-stop-btn"
        aria-label={isKilling ? 'Kill active session now' : `Stop active session${keyHint('stop')}`}
        title={stopTitle}
        onclick={(e) => void stopClick(e)}
        data-testid="ide-stop-btn"
      >
        <Icon name={isKilling ? 'zap' : 'stop'} size={12} />
        {isKilling ? 'Kill now' : 'Stop'}
      </button>
    {:else}
      <button
        type="button"
        class="btn small"
        class:primary={!attachOnly}
        disabled={attachOnly}
        onclick={() => void ide.startRun()}
        title={attachOnly ? ATTACH_ONLY_TITLE : `Run selected target${keyHint('run')}`}
        data-testid="ide-run-btn"
      >
        <Icon name="play" size={12} />
        Run
      </button>
    {/if}

    <button
      type="button"
      class="icon-btn"
      aria-label={`Debug selected target${keyHint('debug')}`}
      title={`Debug selected target${keyHint('debug')}`}
      onclick={() => void ide.startDebug()}
      data-testid="ide-debug-btn"
    >
      <Icon name="bug" size={14} />
    </button>

    <!-- Inside the cluster, not beside it: a direct child of the page header's
         actions row is an "action" its overflow fitter can collapse (it hid
         this popover at 1280 px). Fixed positioning keeps it anchored. -->
    {#if menuOpen}
      <LazyMount
        lazy={IdeRunConfigPopoverLazy}
        what="launch targets"
        quiet
        props={{ triggerEl, selectedConfig, onclose: () => (menuOpen = false) }}
        onerror={() => (menuOpen = false)}
      />
    {/if}
  </div>
{:else}
  {#if bridgeLabel && isProdBridge}
    <button
      type="button"
      class="run-bridge-btn is-prod is-compact"
      data-keep
      title="Active PRODUCTION cluster / SSH network bridge — click to configure"
      onclick={() => ide.openEnvironmentsModal('env')}
      data-testid="ide-netbridge-toolbar-pill"
    >
      <span class="run-bridge-prod">PROD</span>
    </button>
  {/if}
  <!-- The phone header row holds icon actions only (one 46 px row): Run / Stop is an
       icon with its name for assistive tech, coloured as the primary action. -->
  {#if isRunning || isDebugging}
    <button
      type="button"
      class="icon-btn run-compact is-stop"
      data-keep
      aria-label={isKilling ? 'Kill now' : 'Stop'}
      onclick={(e) => void stopClick(e)}
      title={stopTitle}
      data-testid="ide-stop-btn"
    >
      <Icon name={isKilling ? 'zap' : 'stop'} size={16} />
    </button>
  {:else}
    <button
      type="button"
      class="icon-btn run-compact"
      data-keep
      aria-label="Run"
      disabled={attachOnly}
      onclick={() => void ide.startRun()}
      title={attachOnly ? ATTACH_ONLY_TITLE : 'Run selected target'}
      data-testid="ide-run-btn"
    >
      <Icon name="play" size={16} />
    </button>
  {/if}
{/if}

<style>
  .run-cluster { display: inline-flex; align-items: center; gap: 4px; min-inline-size: 0; }
  .run-cfg-btn {
    display: inline-flex; align-items: center; gap: 6px; max-inline-size: 170px;
    min-inline-size: 0; block-size: 26px; padding-inline: 8px; background: var(--surface-2);
    color: var(--text); border: 1px solid var(--border); border-radius: var(--radius-s);
    font-size: var(--fs-s); font-weight: 500; cursor: pointer;
  }
  .run-stop-btn { color: var(--danger); background: var(--danger-soft); }
  .run-cfg-btn:hover { border-color: var(--border-strong); background: var(--hover); }
  .run-bridge-btn {
    display: inline-flex; align-items: center; gap: 4px; max-inline-size: 168px;
    min-inline-size: 0; block-size: 26px; padding-inline: 8px; background: var(--accent-soft);
    color: var(--accent-text); border: 1px solid var(--accent-line); border-radius: var(--radius-s);
    font-size: var(--fs-xs); font-weight: 500; cursor: pointer;
  }
  .run-bridge-btn:hover { background: var(--hover); }
  .run-bridge-btn.is-prod {
    background: var(--danger-soft);
    color: var(--danger);
    border-color: color-mix(in srgb, var(--danger) 35%, transparent);
  }
  .run-bridge-btn.is-compact { padding-inline: 6px; flex-shrink: 0; }
  .run-bridge-prod { font-weight: 600; letter-spacing: 0.06em; flex-shrink: 0; }
  .run-cfg-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .run-device-btn {
    display: inline-flex; align-items: center; gap: 4px; max-inline-size: 148px;
    min-inline-size: 0; block-size: 26px; padding-inline: 8px; background: var(--surface-2);
    color: var(--text-dim); border: 1px solid var(--border); border-radius: var(--radius-s);
    font-size: var(--fs-xs); font-weight: 500; cursor: pointer;
  }
  .run-device-btn:hover { border-color: var(--border-strong); color: var(--text); background: var(--hover); }
  .run-device-btn.is-booted { color: var(--success); border-color: color-mix(in srgb, var(--success) 35%, transparent); background: var(--success-soft); }
  .run-cluster.is-narrow .run-cfg-btn { max-inline-size: 124px; }
  .run-compact { color: var(--accent-text); }
  .run-compact.is-stop { color: var(--danger); }
  @media (max-width: 1024px) {
    .run-cfg-btn { max-inline-size: 150px; }
    .run-bridge-btn { max-inline-size: 136px; }
  }
</style>
