<!--
  The first line inside a subagent (Orca's "Task from coordinator", T3
  Code's ProviderSubagentBar "Open parent"): "Subagent of <parent>", its
  task in one line, and Open parent. Fixed — shown whether or not the parent
  is on screen.
-->
<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { knownThread } from '../threadReveal';
  import { threads } from '../threadsStore.svelte';
  import { threadsChrome } from '../threadsChrome.svelte';
  import { isEnginePrompt } from '../../../lib/flowWords';
  import { childOf, firstLine } from './childThreads';
  import { councilOf } from './council';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { messageAttribution } from './timeline';

  let { threadId, onopenparent, breadcrumb = false }: {
    threadId: string;
    onopenparent?: (parentId: string) => void;
    breadcrumb?: boolean;
  } = $props();

  const me = $derived(runtimeThreads.get(threadId));
  /** A compared thread counts as a subagent of the first one. */
  const compared = $derived(!childOf(me) && !!councilOf(me) && !!me?.parent_id);
  const of = $derived(childOf(me) ?? (compared && me?.parent_id ? { id: me.parent_id } : null));
  const parent = $derived(of ? knownThread(of.id) : undefined);
  /** Back to the parent: shown in a tab or sheet, that closes first. */
  function openParent(pid: string): void {
    if (onopenparent) {
      onopenparent(pid);
      return;
    }
    if (threadsChrome.subagentId === threadId) {
      threadsChrome.closeSurface('subagent');
      threadsChrome.subagentId = null;
      if (threads.inspectorCompact) threads.setInspectorOpen(false);
    }
    threads.selectThread(pid);
  }

  /** Its task: the first message, without the delegation header. */
  const task = $derived.by(() => {
    const first = runtimeViews.projections[threadId]?.items.find((i) => i.type === 'user_message');
    if (first?.type !== 'user_message') return '';
    // A run's agent is already named by its title.
    if (isEnginePrompt(first.text)) return null;
    return firstLine(messageAttribution(first.text)?.body ?? first.text);
  });
</script>

{#if of}
  <div class="so" data-testid="runtime-subagent-of">
    <Icon name="people" size={13} />
    <span class="so-text ellipsis" dir="auto">
      {compared ? 'Compared with' : 'Subagent of'} <strong>{parent?.title ?? 'a closed thread'}</strong>{#if task}&nbsp;·&nbsp;<span class="so-task">{task}</span>{/if}
    </span>
    {#if parent}
      {@const pid = parent.id}
      <button type="button" class="btn small ghost so-open" title={`Back to ${parent.title}`} data-testid="threads-back-to-parent" onclick={() => openParent(pid)}>
        {#if breadcrumb}<Icon name="chevronLeft" size={12} />{/if}
        <span class="ellipsis">{#if breadcrumb}Back to <bdi>{parent.title}</bdi>{:else}Open parent{/if}</span>
      </button>
    {/if}
  </div>
{/if}

<style>
  .so {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    padding: 6px 12px;
    border-block-end: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .so-text {
    flex: 1;
    min-inline-size: 0;
  }
  .so-text strong {
    color: var(--text);
    font-weight: 600;
  }
  .so-open { min-inline-size: 0; max-inline-size: 65%; }
  @media (pointer: coarse) {
    .so-open {
      min-block-size: 44px;
    }
  }
</style>
