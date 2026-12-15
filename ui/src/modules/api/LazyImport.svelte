<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const dialog = lazyComponent(() => import('./ImportDialog.svelte'));
</script>

<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import type ImportDialog from './ImportDialog.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';

  let props: ComponentProps<typeof ImportDialog> = $props();
</script>

<LazyMount lazy={dialog} {props} what="request import" />
