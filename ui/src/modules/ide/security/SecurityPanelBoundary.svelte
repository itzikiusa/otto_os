<script lang="ts">
  // A panel opened from the Security header that throws while rendering would
  // otherwise mount nothing at all: the button reads as open and the page
  // looks unchanged. Catch the failure and say so in the panel's place, with
  // Retry. The fallback carries the panel's `data-security-panel` marker, so
  // `revealPanel` brings the error to the reader exactly like the panel.
  // Retry reloads the page's data first (`reload`): a panel that failed on
  // the data it was given fails again on the same data.
  import type { Snippet } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { panelFailureText } from './reportReturn';

  let { panel, what, reload, children }: {
    panel: 'settings' | 'routes'; what: string; reload?: () => Promise<unknown>; children: Snippet;
  } = $props();
  let retrying = $state(false);

  async function retry(reset: () => void) {
    if (retrying) return;
    retrying = true;
    try { await reload?.(); } finally { retrying = false; reset(); }
  }
</script>

<svelte:boundary onerror={(error) => console.error(`[security] ${what} failed to render`, error)}>
  {@render children()}
  {#snippet failed(error, reset)}
    <div class="sec-panel-failed" data-security-panel={panel} data-testid="security-panel-failed">
      <LoadState {what} errorTitle={`Couldn’t show ${what}`} error={retrying ? null : panelFailureText(error)} loading={retrying} empty onretry={() => void retry(reset)} />
    </div>
  {/snippet}
</svelte:boundary>

<style>
  .sec-panel-failed { scroll-margin-block-start: var(--sp-6); }
</style>
