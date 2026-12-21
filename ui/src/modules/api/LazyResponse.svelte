<script module lang="ts">
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const viewer = lazyComponent(() => import('./ResponseViewer.svelte'));
  // Once mounted, keep the viewer observing tab closures so it can release
  // cached response bodies and diff snapshots, even on a new blank tab.
  let started = $state(false);
</script>

<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import type ResponseViewer from './ResponseViewer.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { isTouchFirst } from '../../lib/enterSends';
  import { apiClient } from '../../lib/stores/apiClient.svelte';

  let { compact = false, ...props }: Omit<ComponentProps<typeof ResponseViewer>, 'empty'> = $props();
  $effect(() => {
    if (started) return;
    const kind = apiClient.draft.kind;
    if (kind === 'sse' || kind === 'websocket' || apiClient.sending || apiClient.lastResponse || apiClient.lastError) {
      started = true;
    }
  });
</script>

{#snippet empty()}
  <EmptyState variant="panel" icon="send" title="No response yet"
    body={compact ? undefined : apiClient.draft.kind === 'grpc' ? 'Choose Invoke to see the gRPC response.'
      : isTouchFirst() ? 'Tap Send to see the status, timing, headers and body.' : 'Press ⌘↵ or click Send. You’ll see the status, timing, headers and body.'} />
{/snippet}

{#if started}
  <LazyMount lazy={viewer} what="the response viewer" variant="panel" props={{ ...props, compact, empty }} />
{:else}
  <div class="response-empty">{@render empty()}</div>
{/if}

<style>
  .response-empty { height: 100%; display: flex; flex-direction: column; justify-content: safe center; overflow: auto; text-align: center; }
</style>
