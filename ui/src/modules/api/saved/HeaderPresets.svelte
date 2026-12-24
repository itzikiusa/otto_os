<script lang="ts" module>
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const SavedLinks = lazyComponent(() => import('./SavedLinks.svelte'));
  const actions = () => import('./savedActions');
</script>

<script lang="ts">
  // Header presets around the request's own headers: the ones in use above
  // them, as they are sent first, and the buttons below.
  import type { Snippet } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { toastError } from '../../../lib/toastError';

  let { some, children }: { /** The request has headers of its own. */ some: boolean; children: Snippet } = $props();
  const failed = (e: unknown): void => void toastError('Couldn’t open the presets', e);
</script>

{#if apiClient.draft.saved?.headers}<LazyMount lazy={SavedLinks} what="the presets" variant="compact" props={{ slot: 'headers' }} />{/if}
{@render children()}
<div class="tools">
  <button type="button" class="btn small ghost" aria-haspopup="menu" onpointerenter={() => void actions().catch(() => {})}
    onclick={(e) => { const el = e.currentTarget; actions().then((a) => a.addMenu(el, 'headers')).catch(failed); }}>Use a preset<Icon name="chevronDown" size={12} /></button>
  {#if some && apiClient.home.canEdit}<button type="button" class="btn small ghost" onclick={() => actions().then((a) => a.saveHeaders()).catch(failed)}>Save as preset…</button>{/if}
</div>

<style>
  .tools { display: flex; flex-wrap: wrap; gap: 4px; }
  @media (max-width: 640px), (pointer: coarse) { button { min-block-size: 44px; } }
</style>
