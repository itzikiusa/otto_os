<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';
  import { router } from '../lib/router.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { clearLightOrigin, currentRoute, rememberLightOrigin } from './lightOrigin';

  let returning = $state(false);
  $effect(() => {
    const parts = router.parts;
    if (lightMode.visit && !lightMode.allowsVisit(parts)) untrack(() => lightMode.endVisit());
    if (!lightMode.chosen) { clearLightOrigin(); return; }
    if (lightMode.active && lightRouteAllowed(parts[0]?.split('?')[0] ?? '')) {
      return rememberLightOrigin(currentRoute(), ws.currentId);
    }
  });
  onDestroy(() => { lightMode.visit = null; clearLightOrigin(); });
</script>

{#if lightMode.visit?.returnToOrigin && !lightMode.active}
  <div class="visit">
    <button class="btn ghost" type="button" disabled={returning} onclick={async () => {
      returning = true;
      try { await lightMode.set(true); } finally { returning = false; }
    }}>Return to light version</button>
  </div>
{/if}

<style>
  .visit { flex: none; padding-inline: var(--sp-3); background: var(--surface-2); }
  .visit button { min-block-size: 44px; }
</style>
