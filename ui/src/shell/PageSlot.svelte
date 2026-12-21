<script lang="ts">
  import { setPageActive } from '../lib/pageActive.svelte';
  import PageErrorBoundary from '../lib/components/PageErrorBoundary.svelte';
  import type { KeptPageComponent } from './keepAlive.svelte';

  let { component: Page, active, pageKey }: { component: KeptPageComponent; active: boolean; pageKey: string } = $props();
  setPageActive(() => active);
</script>

<div class="page-slot" class:inactive={!active} data-page-slot={pageKey} aria-hidden={!active || undefined} inert={!active || undefined}><PageErrorBoundary resetKey={pageKey}><Page /></PageErrorBoundary></div>
