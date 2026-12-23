<script lang="ts">
  // Where the Navigator's Now block goes. The block (rows, styles) is its own
  // chunk, loaded only once something needs the person or runs — a calm
  // window never fetches it. The approvals poll starts here, since pending
  // approvals are what can make the block appear.
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { workingNow } from '../lib/workingNow';
  import { needsNow } from './needsNow';
  import { triage } from './triage.svelte';

  const NavNow = lazyComponent(() => import('./NavNow.svelte'));
  triage.watchApprovals();
</script>

{#if needsNow().text || workingNow().total > 0}<LazyMount lazy={NavNow} what="the Now block" quiet />{/if}
