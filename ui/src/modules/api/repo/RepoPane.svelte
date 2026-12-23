<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const view = lazyComponent(() => import('./RepoView.svelte'));
</script>

<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import type RepoView from './RepoView.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';

  let props: ComponentProps<typeof RepoView> = $props();
</script>

<LazyMount lazy={view} {props} what="the repository view" variant="panel" />
