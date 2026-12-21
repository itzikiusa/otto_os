<script lang="ts">
  // Relayed "From / Reply from / Task from" message row with source-link
  // navigation (OT-03.08, OT-03.29) and reviewer clarification action (OT-03.22).
  import type { TurnItem } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { parseThreadSourceLink } from '../childQuoteRelay';
  import { reviewClarifications } from './reviewClarificationStore.svelte';
  import { requestReviewClarification, threadLinkClicks } from './runtimeMessageActions';
  import { formatMessageClock, formatMessageTooltip } from './timeline';

  interface Props {
    sessionId: string;
    item: Extract<TurnItem, { type: 'user_message' }>;
    attribution: { from: string; body: string; reply?: boolean; task?: boolean };
    foldable: boolean;
    folded: boolean;
    ontogglefold: () => void;
  }
  let { sessionId, item, attribution: a, foldable, folded, ontogglefold }: Props = $props();

  const peerIso = $derived(item.started_at ?? item.updated_at);
  const peerClock = $derived(formatMessageClock(peerIso));
  const quotedSrc = $derived.by(() => {
    const m = /otto:\/\/thread\/[A-Za-z0-9._~%-]+(?:\?turn=[A-Za-z0-9._~%-]+)?/i.exec(a.body);
    const parsed = m ? parseThreadSourceLink(m[0]) : null;
    return { threadId: parsed?.threadId ?? sessionId, turnId: parsed?.turnId ?? 'latest' };
  });
  const clarList = $derived(reviewClarifications.forSource(quotedSrc.threadId, quotedSrc.turnId));
</script>

<div class="rt-from" class:reply={a.reply} data-testid="rt-from" data-reply={a.reply ? 'true' : undefined} data-rt-msg={item.id} data-rt-turn={item.turn_id ?? undefined} use:threadLinkClicks>
  <span class="rt-from-h">
    <Icon name="send" size={12} /> {a.reply ? 'Reply from' : a.task ? 'Task from' : 'From'} {a.from}
    {#if peerClock && peerIso}
      <time class="rt-msg-time" datetime={peerIso} title={formatMessageTooltip(peerIso)}>{peerClock}</time>
    {/if}
  </span>
  <div class="rt-from-body" class:folded><Markdown md={a.body} /></div>
  <div class="rt-from-acts">
    {#if foldable}
      <button type="button" class="rt-more" aria-expanded={!folded} onclick={ontogglefold}>{folded ? 'More' : 'Less'}</button>
    {/if}
    <button
      type="button"
      class="rt-msg-act"
      data-testid="runtime-request-clarification"
      onclick={() => void requestReviewClarification({ currentThreadId: sessionId, sourceThreadId: quotedSrc.threadId, sourceTurnId: quotedSrc.turnId, quotedResult: a.body })}
    >
      <Icon name="comment" size={12} /><span>Clarify</span>
    </button>
    {#each clarList as cl (cl.id)}
      <span class="rt-clar-badge" class:answered={cl.status === 'answered'} data-testid="runtime-clarification-status">
        {cl.status === 'answered' ? `Clarified: ${cl.answerExcerpt ?? 'answered'}` : 'Clarification pending'}
      </span>
    {/each}
  </div>
</div>

<style>
  .rt-from { margin-block: 12px; padding: 8px 12px; border-inline-start: 3px solid var(--accent-solid); border-radius: var(--radius-m); background: var(--surface-2); min-inline-size: 0; }
  .rt-from-h { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-s); font-weight: 600; color: var(--accent-text); }
  .rt-from-h > .rt-msg-time { color: var(--text-dim); font-size: var(--fs-xs); font-weight: 400; font-variant-numeric: tabular-nums; margin-inline-start: 4px; }
  .rt-from-body.folded { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; }
  .rt-from-acts { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-block-start: 4px; }
  .rt-more, .rt-msg-act { display: inline-flex; align-items: center; gap: 4px; padding: 2px 6px; border: 0; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .rt-more:hover, .rt-msg-act:hover { background: var(--hover); color: var(--text); }
  .rt-more:focus-visible, .rt-msg-act:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .rt-clar-badge { font-size: var(--fs-xs); padding: 1px 6px; border-radius: 999px; background: var(--warning-soft); color: var(--warning); }
  .rt-clar-badge.answered { background: var(--success-soft); color: var(--success); }
</style>
