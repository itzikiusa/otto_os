<script lang="ts">
  // OT-03.15: Pin one assistant answer beside/above the composer while drafting
  // follow-ups. Strictly scoped per `sessionId` so sibling threads keep
  // independent pins and late replies never unpin or trigger sends.
  import Icon from '../../../lib/components/Icon.svelte';
  import { pinnedAnswers } from './pinnedAnswer.svelte';
  import { quotePinnedAnswerIntoDraft } from './pinnedAnswerModel';

  interface Props {
    sessionId: string;
    draftText: string;
    oninsert: (nextText: string) => void;
    onjump?: (itemId: string) => void;
  }
  let { sessionId, draftText, oninsert, onjump }: Props = $props();
  const pin = $derived(pinnedAnswers.forThread(sessionId));

  function quoteIntoDraft(): void {
    const res = quotePinnedAnswerIntoDraft(pin, sessionId, draftText);
    if (res.applied) oninsert(res.nextText);
  }
</script>

{#if pin}
  <aside
    class="rt-pin"
    aria-label="Pinned reference answer"
    data-testid="runtime-pinned-ref"
    data-thread-id={pin.threadId}
  >
    <div class="rt-pin-head">
      <Icon name="pin" size={12} />
      <span class="rt-pin-title ellipsis" dir="auto">
        Pinned · {pin.agentLabel}{#if pin.turnNumber != null} · turn #{pin.turnNumber}{/if}
      </span>
      <div class="rt-pin-actions">
        <button
          type="button"
          class="btn small ghost"
          title="Quote pinned answer into draft"
          data-testid="runtime-pin-quote"
          onclick={quoteIntoDraft}
        >
          Quote
        </button>
        {#if onjump}
          <button
            type="button"
            class="btn small ghost"
            title="Jump to pinned answer"
            data-testid="runtime-pin-jump"
            onclick={() => onjump?.(pin.itemId)}
          >
            Jump
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn"
          aria-label={pin.collapsed ? 'Expand pinned answer' : 'Collapse pinned answer'}
          title={pin.collapsed ? 'Expand pinned answer' : 'Collapse pinned answer'}
          aria-expanded={!pin.collapsed}
          onclick={() => pinnedAnswers.toggleCollapse(sessionId)}
        >
          <Icon name={pin.collapsed ? 'chevronDown' : 'chevronUp'} size={12} />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label="Unpin answer"
          title="Unpin answer"
          data-testid="runtime-pin-clear"
          onclick={() => pinnedAnswers.unpin(sessionId)}
        >
          <Icon name="x" size={12} />
        </button>
      </div>
    </div>
    {#if !pin.collapsed}
      <p class="rt-pin-body" dir="auto">{pin.excerpt}</p>
    {/if}
  </aside>
{/if}

<style>
  .rt-pin {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 6px;
    padding-inline: 10px;
    border: 1px solid color-mix(in srgb, var(--accent-solid) 32%, var(--border));
    border-inline-start: 3px solid var(--accent-solid);
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--accent-soft) 35%, var(--surface));
    font-size: var(--fs-s);
  }
  .rt-pin-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .rt-pin-title {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--accent-text);
  }
  .rt-pin-actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }
  .rt-pin-body {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-block-size: 6lh;
    overflow-y: auto;
  }
</style>
