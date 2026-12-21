<script lang="ts">
  // "This window is running Otto X; the daemon is Y." — the ONE version-skew
  // strip (audit VS-01/VS-03). Statically imported by the shell: when the
  // daemon was updated under this tab, its lazy chunks may already be gone.
  // Reactive on `auth.meta.version`, which is re-read on connect and on every
  // daemon restart (a new `boot_id`, events.svelte.ts `noteBoot`).
  import { auth } from '../lib/stores/auth.svelte';
  import { isEmbedded } from '../lib/desktop';
  import { toasts } from '../lib/toast.svelte';
  import { bannerState, dismissPair, hardReload, markReloaded } from '../lib/versionSkew';
  import { daemonSupervisor, healthyWarning, supervisorErrorText } from '../modules/desktop/daemonState';

  const UI_VERSION = typeof __OTTO_UI_VERSION__ === 'string' ? __OTTO_UI_VERSION__ : '';
  const UI_BUILD = typeof __OTTO_UI_BUILD__ === 'string' ? __OTTO_UI_BUILD__ : '';
  // The in-memory mock API reports a made-up version: nothing to compare.
  const mock = import.meta.env.VITE_OTTO_MOCK === '1';

  const session = typeof sessionStorage === 'undefined' ? null : sessionStorage;
  const local = typeof localStorage === 'undefined' ? null : localStorage;

  let dismissed = $state(0); // bumps re-derive after a dismiss
  const banner = $derived.by(() => {
    void dismissed;
    return mock ? null : bannerState(UI_VERSION, auth.meta?.version, session, local);
  });

  // In the desktop shell, the supervisor's own reason (e.g. "install failed:
  // …") when it flagged the running daemon (VS-01).
  let supervisorNote = $state<string | null>(null);
  $effect(() => {
    if (!banner) return;
    void daemonSupervisor.status().then(
      (r) => (supervisorNote = healthyWarning(r)),
      () => {},
    );
  });

  let busy = $state(false);
  function reload(): void {
    if (!banner || busy) return;
    busy = true;
    markReloaded(session, banner.ui, banner.daemon);
    void hardReload();
  }
  async function restartDaemon(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await daemonSupervisor.restart();
    } catch (e) {
      toasts.error('Couldn’t restart the daemon', supervisorErrorText(e));
    } finally {
      busy = false;
    }
  }
  function dismiss(): void {
    if (!banner) return;
    dismissPair(local, banner.ui, banner.daemon);
    dismissed++;
  }
  const inDesktop = typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;
</script>

<!-- One always-mounted status region (announced when the text arrives);
     an empty, zero-height div while the versions match. -->
<div class="skew-region" role="status">
{#if banner && !isEmbedded}
  <div class="skew-banner" class:stuck={banner.mode === 'stuck'} data-testid="version-skew-banner" title={UI_BUILD ? `UI build ${UI_BUILD}` : undefined}>
    <div class="skew-text">
      <span>{banner.text}</span>
      {#if banner.advice}<span class="skew-advice">{banner.advice}</span>{/if}
      {#if supervisorNote}<span class="skew-advice">{supervisorNote}</span>{/if}
    </div>
    <div class="skew-actions">
      {#if banner.mode === 'stuck' && banner.skew === 'daemon-older' && inDesktop}
        <button class="btn small" onclick={restartDaemon} disabled={busy}>Restart daemon</button>
      {/if}
      <button class="btn small" onclick={reload} disabled={busy}>Reload</button>
      {#if banner.dismissible}
        <button class="btn small" onclick={dismiss} title="Hide until the versions change" aria-label="Dismiss the version notice">Dismiss</button>
      {/if}
    </div>
  </div>
{/if}
</div>

<style>

  .skew-banner {
    flex-shrink: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 6px 12px;
    border-block-start: 1px solid var(--info);
    background: var(--info-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .skew-banner.stuck {
    border-block-start-color: var(--warning);
    background: var(--warning-soft);
  }
  .skew-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1 1 240px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .skew-advice {
    color: var(--text-dim);
  }
  .skew-actions {
    display: flex;
    gap: 6px;
    flex-shrink: 0;
  }
</style>
