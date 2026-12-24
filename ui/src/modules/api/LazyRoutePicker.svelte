<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const picker = lazyComponent(() => import('./KubernetesRoutePicker.svelte'));
  /** Warm the picker while the person is on the menu that opens it. */
  export const preloadRoutePicker = (): void => picker.prefetch();
</script>

<script lang="ts">
  // The Kubernetes choices, downloaded when a request or an environment uses
  // them. The slot has the height of the four rows, so nothing below it moves.
  import type { ComponentProps } from 'svelte';
  import type KubernetesRoutePicker from './KubernetesRoutePicker.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';

  let props: ComponentProps<typeof KubernetesRoutePicker> = $props();
</script>

<div class="slot"><LazyMount lazy={picker} {props} what="the Kubernetes choices" variant="compact" /></div>

<style>
  .slot { min-inline-size: 0; min-block-size: 126px; }
  @media (max-width: 640px) {
    .slot { min-block-size: 194px; }
  }
</style>
