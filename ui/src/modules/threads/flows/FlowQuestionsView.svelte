<script lang="ts">
  // Flow Monitor › Questions: open clarifications first, each answerable inline
  // (an option, or your own words) or dismissable; answered ones show who
  // answered — the AI conductor when the flow delegates questions.
  import type { FlowRunSnapshot, ThreadFlowQuestion } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { toastError } from '../../../lib/toastError';
  import FlowBadge from './FlowBadge.svelte';
  import { questionMeta } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const open = $derived(snap.questions.filter((q) => q.status === 'open'));
  const closed = $derived(snap.questions.filter((q) => q.status !== 'open'));
  let text = $state<Record<string, string>>({});
  let busy = $state<string | null>(null);

  async function send(q: ThreadFlowQuestion, answer: string, dismiss = false): Promise<void> {
    if (busy || (!dismiss && !answer.trim())) return;
    busy = q.id;
    try {
      await threadFlows.answer(snap.run.id, q.id, answer.trim(), dismiss);
      text = { ...text, [q.id]: '' };
    } catch (e) {
      toastError('Couldn’t send the answer', e);
    } finally {
      busy = null;
    }
  }
</script>

{#if snap.questions.length === 0}
  <EmptyState icon="help" title="No questions" body={snap.run.config.delegate_questions_to_ai ? 'The conductor answers clarifying questions for this flow; they show here when asked.' : 'Agents ask here when they need a decision from you.'} />
{:else}
  <ul class="fqv" data-testid="flow-questions">
    {#each [...open, ...closed] as q (q.id)}
      <li class="fqv-card" class:open={q.status === 'open'} data-testid="flow-question-{q.id}">
        <div class="fqv-top">
          <strong class="fqv-q" dir="auto">{q.question}</strong>
          <FlowBadge meta={questionMeta(q.status)} />
        </div>
        {#if q.context}<p class="fqv-ctx" dir="auto">{q.context}</p>{/if}
        {#if q.status === 'open'}
          {#if q.options.length > 0}
            <div class="fqv-opts">
              {#each q.options as o (o)}
                <button type="button" class="btn small" disabled={busy === q.id} onclick={() => void send(q, o)}>{o}</button>
              {/each}
            </div>
          {/if}
          <form class="fqv-form" onsubmit={(e) => { e.preventDefault(); void send(q, text[q.id] ?? ''); }}>
            <input class="input fqv-input" dir="auto" placeholder="Your answer" aria-label="Answer: {q.question}" value={text[q.id] ?? ''} oninput={(e) => (text = { ...text, [q.id]: e.currentTarget.value })} data-testid="flow-question-input-{q.id}" />
            <button type="submit" class="btn small primary" disabled={busy === q.id || !(text[q.id] ?? '').trim()} data-testid="flow-question-send-{q.id}">Answer</button>
            {#if !q.blocking}<button type="button" class="btn small ghost" disabled={busy === q.id} onclick={() => void send(q, '', true)}>Dismiss</button>{/if}
          </form>
        {:else if q.answer}
          <p class="fqv-answer" dir="auto"><span class="fqv-by">{q.status === 'answered_ai' ? 'AI conductor' : (q.answered_by ?? 'You')}:</span> {q.answer}</p>
        {/if}
      </li>
    {/each}
  </ul>
{/if}

<style>
  .fqv {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .fqv-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .fqv-card.open {
    border-color: var(--warning);
  }
  .fqv-top {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .fqv-q {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-s);
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .fqv-ctx,
  .fqv-answer {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fqv-answer {
    color: var(--text);
  }
  .fqv-by {
    color: var(--accent-text);
    font-weight: 500;
  }
  .fqv-opts,
  .fqv-form {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fqv-opts :global(.btn) {
    white-space: normal;
    text-align: start;
    block-size: auto;
    min-block-size: 28px;
    padding-block: 4px;
  }
  .fqv-input {
    flex: 1 1 160px;
  }
  @media (max-width: 1024px) {
    .fqv-input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
