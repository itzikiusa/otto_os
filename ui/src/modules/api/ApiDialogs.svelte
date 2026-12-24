<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { preloadImport } from './LazyImport.svelte';
  const GitSync = lazyComponent(() => import('./GitSyncDialog.svelte'));
  const QuickLook = lazyComponent(() => import('./EnvQuickLookModal.svelte'));
  export const EnvironmentsLazy = lazyComponent(() => import('./EnvironmentsView.svelte'));

  /** What a toolbar button opens, warmed while the person is on it. */
  export const warm: Partial<Record<string, () => void>> = {
    environments: EnvironmentsLazy.prefetch,
    git: GitSync.prefetch,
    import: preloadImport,
    'quick-look': QuickLook.prefetch,
  };
</script>

<script lang="ts">
  // The API page's own dialogs, each downloaded when it is first opened.
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import type { Id } from '../../lib/api/types';
  import ImportDialog from './LazyImport.svelte';

  interface Props {
    importOpen: boolean;
    gitOpen: boolean;
    quickLookOpen: boolean;
    onimported: () => void;
    onmanage: (envId: Id | null) => void;
  }
  let {
    importOpen = $bindable(), gitOpen = $bindable(), quickLookOpen = $bindable(), onimported, onmanage,
  }: Props = $props();
</script>

{#if importOpen}<ImportDialog initial="curl" onclose={() => (importOpen = false)} {onimported} />{/if}
{#if gitOpen}
  <LazyMount lazy={GitSync} what="the Git sync dialog" quiet onerror={() => (gitOpen = false)} props={{ onclose: () => (gitOpen = false) }} />
{/if}
{#if quickLookOpen}
  <LazyMount lazy={QuickLook} what="the quick look" quiet onerror={() => (quickLookOpen = false)}
    props={{ onclose: () => (quickLookOpen = false), onmanage }} />
{/if}
