<script lang="ts">
  // Local desktop recovery controls are needed only while ottod is unavailable.
  // The host continues to own the supervisor subscription and reconnect loop.
  import { type Snippet } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import { daemonSupervisor, installFailed, offlineDetail, supervisorErrorText, type DaemonReport } from './daemonState';

  let { daemonReport, children, onretry }: { daemonReport: DaemonReport | null; children: Snippet; onretry: () => Promise<void> } = $props();
  const daemonDetail = $derived(offlineDetail(daemonReport));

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
  Check the daemon logs in <span class="mono" dir="ltr">~/Library/Logs/Otto/</span>: crashes and startup refusals are in <span class="mono" dir="ltr">ottod.stderr.log</span>, everything else in <span class="mono" dir="ltr">ottod.log.YYYY-MM-DD</span>. Then retry. Otto keeps trying in the background.
</div>
{#if daemonDetail}
  <div class="boot-hint mono">{daemonDetail}</div>
{/if}
{#if daemonActionError}
  <div class="boot-hint boot-error" use:announceShown={{ text: daemonActionError, assertive: true }}>{daemonActionError}</div>
{/if}
<div class="boot-actions">
  {@render children()}
  <button class="btn" onclick={() => void runDaemonAction('restart')} disabled={daemonAction !== null}>
    {daemonAction === 'restart' ? 'Restarting…' : 'Restart daemon'}
  </button>
  {#if installFailed(daemonReport)}
    <button class="btn" onclick={() => void runDaemonAction('reinstall')} disabled={daemonAction !== null}>
      {daemonAction === 'reinstall' ? 'Reinstalling…' : 'Reinstall daemon'}
    </button>
  {/if}
</div>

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
    max-width: min(100%, 420px);
    overflow-wrap: anywhere;
    padding-inline: 24px;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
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
</style>
