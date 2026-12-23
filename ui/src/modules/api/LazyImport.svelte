<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const dialog = lazyComponent(() => import('./ImportDialog.svelte'));
  /** Warm the dialog while the person is on what opens it. */
  export const preloadImport = (): void => dialog.prefetch();
</script>

<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import type ImportDialog from './ImportDialog.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';

  let props: ComponentProps<typeof ImportDialog> = $props();
</script>

<LazyMount lazy={dialog} {props} what="request import" />
