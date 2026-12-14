<script lang="ts">
  // Only the IDE's review handoff consumes this port. Register it for both
  // normal and guest IDE mounts without shipping Git's preload map at boot.
  import IdePage from '../modules/ide/IdePage.svelte';
  import { setPrComposer } from '../lib/prComposer';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  setPrComposer(lazyComponent(() => import('../modules/git/CreatePr.svelte')));
</script>

<IdePage />
