<script lang="ts">
  // Local desktop recovery controls are needed only while ottod is unavailable.
  // The host continues to own the supervisor subscription and reconnect loop.
  import { onMount, type Snippet } from 'svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { daemonSupervisor, installFailed, offlineDetail, supervisorErrorText, type DaemonReport } from './daemonState';

  let { daemonReport = $bindable(), children }: { daemonReport: DaemonReport | null; children: Snippet } = $props();
  const daemonDetail = $derived(offlineDetail(daemonReport));

  // The first ~15 s offline is a normal first launch ("starting…"); past that
  // the daemon is probably not coming up on its own, so say so and point at
  // the log instead of promising a start forever.
  const OFFLINE_GIVE_UP_MS = 15_000;
  let offlineLong = $state(false);
  onMount(() => {
    // The boot lines below are inserted with their text, which VoiceOver
    // doesn't read: speak each edge through the announcer instead.
    announce('Starting the Otto daemon…');
    const t = setTimeout(() => {
      offlineLong = true;
      announce(`Otto can’t reach the daemon at ${daemonOrigin()}. Check the daemon log, then retry.`, { assertive: true });
    }, OFFLINE_GIVE_UP_MS);
    return () => clearTimeout(t);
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
      // The old diagnosis no longer applies; a new one arrives as an event.
      daemonReport = null;
      await auth.boot(true);
    } catch (e) {
      const detail = supervisorErrorText(e);
      daemonActionError = `${kind === 'restart' ? 'Restart' : 'Reinstall'} failed: ${detail}`;
    } finally {
      daemonAction = null;
    }
  }
</script>

{#if offlineLong}
  <div class="boot-sub">Otto can’t reach the daemon at <bdi dir="ltr">{daemonOrigin()}</bdi>.</div>
  <div class="boot-hint">
    Check the daemon log at <span class="mono">~/Library/Logs/Otto/ottod.log.YYYY-MM-DD</span>, then retry. Otto keeps trying in the background.
  </div>
{:else}
  <div class="boot-sub">
    Starting the Otto daemon — first launch can take a few seconds…
  </div>
{/if}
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
    max-width: 420px;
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
