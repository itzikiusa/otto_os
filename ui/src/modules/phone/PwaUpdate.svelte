<script lang="ts">
  import { onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import { collectPendingLocalEdits } from '../../lib/pwaEdits';
  import { checkUpdate, createUpdateReview, storedWork } from './pwaUpdate';

  let compact = $state(false);
  let stored = storedWork();
  function snapshot() {
    const panes = document.querySelectorAll<HTMLIFrameElement>('[data-testid="side-pane"] iframe');
    return checkUpdate(collectPendingLocalEdits(window, panes), stored);
  }
  let status = $state.raw(snapshot());
  function refresh() {
    const next = snapshot();
    if (status.summary !== next.summary || status.safe !== next.safe) status = next;
  }
  function refreshStored() {
    stored = storedWork();
    refresh();
  }
  const apply = createUpdateReview(() => {
    refreshStored();
    return status;
  }, () => location.reload());

  // Stop watching during deferral. Review and Reload also sample synchronously.
  $effect(() => {
    if (compact) return;
    const poller = pollWhileVisible(refresh, { ms: 500, floorMs: 500, immediate: false });
    return () => poller.stop();
  });
  onMount(() => {
    window.addEventListener('storage', refreshStored);
    window.addEventListener('focus', refreshStored);
    return () => {
      window.removeEventListener('storage', refreshStored);
      window.removeEventListener('focus', refreshStored);
    };
  });
</script>

<aside aria-label="Otto update" class:compact>
  {#if compact}
    <button type="button" class="btn update-action" onclick={() => { refreshStored(); compact = false; }}>Review update</button>
  {:else}
    <div use:announceShown={`Otto update ready. ${status.summary}`}>
      <strong>Otto update ready</strong>
      <p dir="auto">{status.summary}</p>
    </div>
    <div class="actions">
      <button type="button" class="btn update-action" onclick={() => (compact = true)}>{status.safe ? 'Later' : 'Keep working'}</button>
      <button type="button" class="btn primary update-action" disabled={!status.safe} onclick={() => apply()}>Reload</button>
    </div>
  {/if}
</aside>

<style>
  aside {
    position: fixed;
    z-index: var(--z-toast);
    inset-block-start: calc(var(--safe-top) + var(--sp-4));
    inset-inline-end: calc(var(--safe-end) + var(--sp-4));
    box-sizing: border-box;
    inline-size: min(360px, calc(100% - var(--safe-start) - var(--safe-end) - 2 * var(--sp-4)));
    max-block-size: calc(var(--app-h, 100dvh) - var(--safe-top) - var(--safe-bottom) - 2 * var(--sp-4));
    overflow: auto;
    overflow-wrap: anywhere;
    padding: var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-card);
    font-size: var(--fs-m);
  }
  aside.compact {
    inset-block-start: auto;
    inset-block-end: calc(var(--safe-bottom) + var(--kb-h) + var(--mobile-bottomnav-h) + var(--sp-4));
    inline-size: fit-content;
    padding: 0;
  }
  p { margin-block: var(--sp-2) var(--sp-4); line-height: 1.45; }
  .actions { display: flex; gap: var(--sp-3); flex-wrap: wrap; justify-content: flex-end; }
  .update-action { min-block-size: 44px; }
</style>
