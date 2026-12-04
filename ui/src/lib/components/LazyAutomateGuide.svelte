<script lang="ts">
  // Lazy wrapper for AutomateGuide so pages that only show the chooser in an
  // empty state (Workflows, Scheduled Tasks, Personal Agents) don't bundle the
  // guide table into their initial chunk.
  import LazyMount from './LazyMount.svelte';
  import { lazyComponent } from '../lazy-component.svelte';
  import type { AutomateModule } from './AutomateGuide.svelte';

  const GuideLazy = lazyComponent(() => import('./AutomateGuide.svelte'));

  let {
    current,
    open = false,
    titled = true,
    onnavigate,
  }: {
    current: AutomateModule;
    open?: boolean;
    titled?: boolean;
    onnavigate?: () => void;
  } = $props();
</script>

<LazyMount lazy={GuideLazy} what="the Automate guide" variant="compact" props={{ current, open, titled, onnavigate }} />
