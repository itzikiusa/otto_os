<script lang="ts">
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import { onMount } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { ScratchMockup } from '../../../lib/api/types';
  import { router } from '../../../lib/router.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import Modal from '../../../lib/components/Modal.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { onScratches, openScratches } from '../shell/ideScratches.svelte';
  import { closeMockups, mockupLocation, reviewRoute } from './openMockup';
  import { base, leaf } from '../../../lib/scratches/mockupFiles';
  import MockupLibrary from './MockupLibrary.svelte';
  import MockupReview from './MockupReview.svelte';

  const address = $derived(mockupLocation());
  const path = $derived(address?.path ?? '');
  let manifest = $state.raw<ScratchMockup | null>(null);
  let error = $state('');
  let attempt = $state(0);
  onMount(() => {
    if (!onScratches()) void openScratches();
  });
  $effect(() => {
    void attempt;
    const controller = new AbortController();
    const file = path;
    manifest = null;
    error = '';
    if (file) {
      void api.get<ScratchMockup>(base + '/manifest?' + new URLSearchParams({ path: file }), controller.signal).then(m => {
        if (!controller.signal.aborted) manifest = m;
      }).catch(e => {
        if (!controller.signal.aborted) error = loadErrorText(e);
      });
    }
    return () => controller.abort();
  });
</script>

{#if address}
  {#if !path}
    <MockupLibrary />
  {:else if manifest && manifest.path === path}
    {#key path}
      <MockupReview item={manifest} {address} onreload={() => attempt++} />
    {/key}
  {:else}
    <Modal title={'Preview ' + leaf(path)} onclose={closeMockups}>
      {#if error}
        <EmptyState icon="warning" tone="error" title="Couldn’t open this mockup" body={error} actionLabel="Retry" onaction={() => attempt++}>
          <button type="button" class="btn ghost" onclick={() => router.replace(reviewRoute())}>Browse mockups</button>
        </EmptyState>
      {:else}
        <Skeleton label="mockup" />
      {/if}
    </Modal>
  {/if}
{/if}
