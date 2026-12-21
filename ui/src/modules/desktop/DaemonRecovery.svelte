<script lang="ts">
  // Local desktop recovery controls are needed only while ottod is unavailable.
  // The host continues to own the supervisor subscription and reconnect loop.
  import { onMount, type Snippet } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import DesktopReliabilityPanel from './DesktopReliabilityPanel.svelte';
  import { desktopStartup, type StartupSummary } from './startupTracker';
  import {
    apiIncompatible,
    daemonSupervisor,
    hasStaleSidecar,
    installFailed,
    lockDiagnosisDetail,
    offlineDetail,
    staleSidecarDetail,
    supervisorErrorText,
    versionMismatchDetail,
    type DaemonReport,
  } from './daemonState';

  let {
    daemonReport,
    startupDelay = null,
    children,
    onretry,
  }: {
    daemonReport: DaemonReport | null;
    startupDelay?: string | null;
    children: Snippet;
    onretry: () => Promise<void>;
  } = $props();
  let liveStartup = $state.raw<StartupSummary | null>(null);
  let showDiagnostics = $state(false);

  const daemonDetail = $derived(offlineDetail(daemonReport));
  const mismatchDetail = $derived(versionMismatchDetail(daemonReport));
  const lockDetail = $derived(lockDiagnosisDetail(daemonReport));
  const sidecarDetail = $derived(staleSidecarDetail(daemonReport));
  const effectiveStartupDelay = $derived(startupDelay ?? liveStartup?.delayed_reason ?? null);

  onMount(() => {
    let active = true;
    void desktopStartup
      .summary()
      .then((summary) => {
        if (active && summary) liveStartup = summary;
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  });

  // Restart replaces a live but wedged daemon (`launchctl kickstart -k`; a
  // reinstall when the job isn't loaded) — the case quitting and reopening
  // Otto never fixes. Reinstall is offered after a failed install. Either one
  // then re-probes at once; the 2 s poll keeps running while offline.
  let daemonAction = $state<'restart' | 'reinstall' | null>(null);
  let daemonActionError = $state('');
  async function runDaemonAction(kind: 'restart' | 'reinstall'): Promise<void> {
    if (daemonAction) return;
    daemonAction = kind;
    daemonActionError = '';
    try {
      if (kind === 'restart') await daemonSupervisor.restart();
      else await daemonSupervisor.reinstall();
      await onretry();
    } catch (e) {
      const detail = supervisorErrorText(e);
      daemonActionError = `${kind === 'restart' ? 'Restart' : 'Reinstall'} failed: ${detail}`;
    } finally {
      daemonAction = null;
    }
  }
</script>

<div class="boot-sub" use:announceShown={{ text: 'Otto can’t reach its background service. Check the daemon log, then retry.', assertive: true }}>
  Otto can’t reach the daemon at <bdi dir="ltr">{daemonOrigin()}</bdi>.
</div>
<div class="boot-hint">
  Check the daemon log at <span class="mono">~/Library/Logs/Otto/ottod.log.YYYY-MM-DD</span>, then retry. Otto keeps trying in the background.
</div>
{#if daemonDetail}
  <div class="boot-hint mono">{daemonDetail}</div>
{/if}
{#if effectiveStartupDelay}
  <div class="boot-hint">Startup delay: {effectiveStartupDelay}</div>
{/if}
{#if lockDetail}
  <div class="boot-hint boot-warn" use:announceShown={{ text: lockDetail }}>{lockDetail}</div>
{/if}
{#if sidecarDetail}
  <div class="boot-hint boot-warn" use:announceShown={{ text: sidecarDetail, assertive: true }}>{sidecarDetail}</div>
{/if}
{#if mismatchDetail}
  <div class="boot-hint boot-warn" use:announceShown={{ text: mismatchDetail, assertive: true }}>{mismatchDetail}</div>
{/if}
{#if daemonActionError}
  <div class="boot-hint boot-error" use:announceShown={{ text: daemonActionError, assertive: true }}>{daemonActionError}</div>
{/if}
<div class="boot-actions">
  {@render children()}
  <button class="btn" onclick={() => void runDaemonAction('restart')} disabled={daemonAction !== null}>
    {daemonAction === 'restart' ? 'Restarting…' : 'Restart daemon'}
  </button>
  {#if installFailed(daemonReport) || apiIncompatible(daemonReport) || hasStaleSidecar(daemonReport)}
    <button class="btn" onclick={() => void runDaemonAction('reinstall')} disabled={daemonAction !== null}>
      {daemonAction === 'reinstall' ? 'Reinstalling…' : 'Reinstall daemon'}
    </button>
  {/if}
  <button
    class="btn ghost"
    type="button"
    aria-expanded={showDiagnostics}
    onclick={() => (showDiagnostics = !showDiagnostics)}
  >
    {showDiagnostics ? 'Hide diagnostics' : 'Diagnostics'}
  </button>
</div>
{#if showDiagnostics}
  <div class="boot-diag">
    <DesktopReliabilityPanel
      {daemonReport}
      startupSummary={liveStartup}
    />
  </div>
{/if}

<style>
  .boot-sub {
    font-size: var(--fs-m);
    color: var(--text-dim);
    max-inline-size: 100%;
    padding-inline: 16px;
    text-align: center;
    overflow-wrap: anywhere;
  }
  .boot-hint {
    max-inline-size: min(100%, 420px);
    overflow-wrap: anywhere;
    padding-inline: 24px;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .boot-warn {
    color: var(--warning);
  }
  .boot-error {
    color: var(--danger);
  }
  .boot-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
  }
  .boot-diag {
    inline-size: min(100%, 760px);
    padding-inline: 16px;
    margin-block-start: 8px;
  }
</style>
