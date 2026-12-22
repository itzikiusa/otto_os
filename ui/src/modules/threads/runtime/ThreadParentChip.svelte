<script lang="ts">
  import type { Session } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { threadsChrome } from '../threadsChrome.svelte';
  import { threads } from '../threadsStore.svelte';
  import { openFlowThread } from '../../factory/flows/flowNav';
  import { threadParentId } from '../threadOrigins';
  import { knownThread } from '../threadReveal';
  import { childOf } from './childThreads';
  import { councilOf } from './council';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import RuntimeSubagentOf from './RuntimeSubagentOf.svelte';

  let { session }: { session: Session } = $props();

  const parentId = $derived(threadParentId(session));
  const parent = $derived(parentId ? knownThread(parentId) : undefined);
  const child = $derived(childOf(runtimeThreads.get(session.id)));
  const besideRoot = $derived(parent && councilOf(runtimeThreads.get(session.id)) &&
    !viewport.isPhone && !viewport.isShort && !threadsChrome.zoomedPaneId && threads.paneIds.includes(parent.id));
</script>

{#if child && (!parentId || child.id === parentId)}
  <RuntimeSubagentOf threadId={session.id} breadcrumb onopenparent={(id) => void openFlowThread(id)} />
{:else if parent && !besideRoot}
  {@const id = parent.id}
  <div class="tp-back-bar">
    <button type="button" class="btn small ghost tp-back" title="Back to {parent.title}" data-testid="threads-back-to-parent"
      onclick={() => void openFlowThread(id)}>
      <Icon name="chevronLeft" size={12} /><span class="ellipsis" dir="auto">Back to <bdi>{parent.title}</bdi></span>
    </button>
  </div>
{/if}

<style>
  .tp-back-bar {
    flex: none;
    min-inline-size: 0;
    padding: var(--sp-1) var(--sp-4);
    border-block-end: 1px solid var(--border);
  }
  .tp-back {
    max-inline-size: 100%;
    min-inline-size: 0;
    color: var(--text-dim);
  }
  @media (pointer: coarse) {
    .tp-back { min-block-size: 36px; }
  }
</style>
