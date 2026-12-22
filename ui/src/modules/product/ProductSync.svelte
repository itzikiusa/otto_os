<script lang="ts">
  // Product follows changes made in another window, on a phone or by an agent:
  // one quiet re-read per burst (list, open story, open tab). An open story
  // that was deleted elsewhere gives way to its neighbour with a calm notice;
  // with text still unsaved in its tab it stays until the person closes it.
  import { product } from '../../lib/stores/product.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { cueSource } from '../../lib/liveCues';
  import Notice from '../../lib/components/Notice.svelte';
  import { nextStoryAfterDelete } from './storySelection';
  import type { ProductStory } from './types';

  interface Props {
    /** The list in the order the tree shows it. */
    order: () => ProductStory[];
    onopen: (story: ProductStory) => void;
  }
  let { order, onopen }: Props = $props();

  const isPageActive = usePageActive();
  let gone = $state<{ id: string; title: string } | null>(null);
  const stillOpen = $derived(!!gone && gone.id === product.selectedId);

  function leave(next: ProductStory | null | undefined): void {
    if (!gone) return;
    product.closeDeleted(gone.id);
    if (next && product.stories.some((x) => x.id === next.id)) onopen(next);
  }

  async function sync(): Promise<void> {
    if (!ws.currentId) return;
    const open = product.detail?.story;
    const next = open ? nextStoryAfterDelete(order(), open.id) : null;
    const { deleted } = await product.syncOpen();
    if (!deleted || !open || product.selectedId !== open.id) return;
    gone = { id: open.id, title: open.title };
    if (!product.hasUnsavedDraft()) leave(next);
  }

  useResourceSync({
    kinds: ['product_story', 'product_learning'],
    source: cueSource({ product_changed: 'product_story' }),
    ignoreOwn: true,
    active: isPageActive,
    refetch: sync,
  });

  function close(): void {
    leave(order().find((s) => s.id !== gone?.id));
    gone = null;
  }
</script>

{#if gone}
  <Notice
    title={`“${gone.title}” was deleted in another window.`}
    testid="product-story-deleted"
    action={stillOpen ? { label: 'Close story', onclick: close } : undefined}
    ondismiss={stillOpen ? undefined : () => (gone = null)}
    dismissLabel="Dismiss the deleted story notice"
  >{#if stillOpen}Copy the text you still need, then close it.{/if}</Notice>
{/if}
