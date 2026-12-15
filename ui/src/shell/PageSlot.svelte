<script lang="ts">
  import { setPageActive } from '../lib/pageActive.svelte';
  import type { KeptPageComponent } from './keepAlive.svelte';

  let { component: Page, active, pageKey }: { component: KeptPageComponent; active: boolean; pageKey: string } = $props();
  setPageActive(() => active);
</script>

<div class="page-slot" data-page-slot={pageKey} hidden={!active} inert={!active || undefined}><Page /></div>
