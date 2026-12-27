<script lang="ts">
  import { delegated as delegatedToAi } from './factoryModel';
  // Flow Monitor › Questions: open clarifications first, each answerable inline
  // (an option, or your own words — Enter sends, Shift+Enter is a new line) or
  // dismissable; answered ones show who answered — the AI conductor when the
  // flow delegates questions. A half-typed answer is kept per run + question.
  import type { FlowRunSnapshot, ThreadFlowQuestion } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { toastError } from '../../../lib/toastError';
  import { canEditIn } from '../factoryAccess';
  import FlowBadge from './FlowBadge.svelte';
  import FlowWaits from './FlowWaits.svelte';
  import { asksYou } from './flowWaits';
  import { questionMeta } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';
  import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const pageActive = usePageActive();
  const open = $derived(snap.questions.filter((q) => q.status === 'open'));
  const closed = $derived(snap.questions.filter((q) => q.status !== 'open'));
  const BLOCKING = { label: 'Blocking', tone: 'danger' } as const;
  let busy = $state<string | null>(null);
  const draft = (q: ThreadFlowQuestion): string => threadFlows.answerDraft(snap.run.id, q.id);

  async function send(q: ThreadFlowQuestion, answer: string, dismiss = false): Promise<void> {
    if (busy || (!dismiss && !answer.trim())) return;
    busy = q.id;
    try {
      await threadFlows.answer(snap.run.id, q.id, answer.trim(), dismiss);
      threadFlows.setAnswerDraft(snap.run.id, q.id, '');
    } catch (e) {
      toastError('Couldn’t send the answer', e);
    } finally {
      busy = null;
    }
  }

  /** Grow with the answer, up to a cap (then it scrolls); also on mount (`use:`), so a kept draft shows whole. */
  function grow(el: HTMLTextAreaElement): void {
    el.style.blockSize = 'auto';
    el.style.blockSize = `${Math.min(el.scrollHeight + 2, 160)}px`;
  }

  function onKey(e: KeyboardEvent, q: ThreadFlowQuestion): void {
    if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
    e.preventDefault();
    void send(q, draft(q));
  }

  /** The clock the auto-answer countdowns read; ticks while a deadline is open. */
  let now = $state(Date.now());
  $effect(() => {
    if (!open.some((q) => q.auto_answer_at)) return;
    const ticker = pagePollWhileVisible(() => { now = Date.now(); }, { ms: 15_000 }, pageActive);
    return () => ticker.stop();
  });
  /** "Auto-answers in 8 min with “64 MiB”", "Waits for your answer" for a
   *  blocking question without a deadline (the default), else null. */
  function countdown(q: ThreadFlowQuestion): string | null {
    if (q.status !== 'open') return null;
    if (!q.auto_answer_at) return q.blocking && !delegatedToAi(snap, q) ? 'Waits for your answer' : null;
    const mins = Math.max(0, Math.ceil((Date.parse(q.auto_answer_at) - now) / 60_000));
    const rec = q.recommended ? ` with “${q.recommended}”` : ' with the lead’s recommendation';
    return mins > 0 ? `Auto-answers in ${mins} min${rec}` : `Auto-answering now${rec}`;
  }

  const who = (q: ThreadFlowQuestion): string =>
    q.status === 'answered_ai' ? 'AI conductor' : !q.answered_by || q.answered_by === auth.me?.id ? 'You' : q.answered_by;
</script>

<FlowWaits runId={snap.run.id} waits={snap.run.waits} canEdit={canEditIn(snap.run.workspace_id)} asking />
{#if snap.questions.length === 0 && snap.run.waits?.some(asksYou)}
  <!-- The decision above is all there is. -->
{:else if snap.questions.length === 0}
  <EmptyState icon="help" title="No questions" body={snap.run.config.delegate_questions_to_ai ? 'The conductor answers clarifying questions for this run; they show here when asked.' : 'Agents ask here when they need a decision from you.'} />
{:else}
  <ul class="fqv" data-testid="flow-questions">
    {#each [...open, ...closed] as q (q.id)}
      {@const delegated = delegatedToAi(snap, q)}
      <li class="fqv-card" class:open={q.status === 'open' && !delegated} data-testid="flow-question-{q.id}">
        <div class="fqv-top">
          <strong class="fqv-q" dir="auto">{q.question}</strong>
          {#if q.blocking && q.status === 'open'}<FlowBadge meta={BLOCKING} testid="flow-question-blocking-{q.id}" />{/if}
          {#if delegated}
            <span class="fqv-step">{snap.run.status === 'running' ? 'AI is answering' : 'Delegated to AI'}</span>
          {:else}
            <FlowBadge meta={questionMeta(q.status)} />
          {/if}
        </div>
        {#if q.step_key}<span class="fqv-step">Step · {q.step_key.replace(/_/g, ' ')}</span>{/if}
        {#if q.context}<p class="fqv-ctx" dir="auto">{q.context}</p>{/if}
        {#if countdown(q)}<span class="fqv-step" data-testid="flow-question-countdown-{q.id}">{countdown(q)}</span>{/if}
        {#if q.status === 'open' && !delegated && canEditIn(snap.run.workspace_id)}
          {#if q.options.length > 0}
            <div class="fqv-opts">
              {#each q.options as o, i (`${i}:${o}`)}
                <button type="button" class="btn small" disabled={busy !== null} onclick={() => void send(q, o)}>{o}</button>
              {/each}
            </div>
          {/if}
          <form class="fqv-form" onsubmit={(e) => { e.preventDefault(); void send(q, draft(q)); }}>
            <textarea
              class="input fqv-input"
              rows="1"
              dir="auto"
              placeholder="Your answer"
              aria-label="Answer: {q.question}"
              value={draft(q)}
              use:grow
              oninput={(e) => { threadFlows.setAnswerDraft(snap.run.id, q.id, e.currentTarget.value); grow(e.currentTarget); }}
              onkeydown={(e) => onKey(e, q)}
              data-testid="flow-question-input-{q.id}"
            ></textarea>
            <button type="submit" class="btn small primary" disabled={busy !== null || !draft(q).trim()} data-testid="flow-question-send-{q.id}">{busy === q.id ? 'Sending…' : 'Answer'}</button>
            {#if !q.blocking}<button type="button" class="btn small ghost" disabled={busy !== null} onclick={() => void send(q, '', true)}>Dismiss</button>{/if}
          </form>
        {:else if q.answer}
          <p class="fqv-answer" dir="auto"><span class="fqv-by">{who(q)}:</span> {q.answer}</p>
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
  .fqv-step {
    font-size: var(--fs-xs);
    color: var(--text-dim);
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
    align-items: flex-end;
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
    min-block-size: 28px;
    resize: none;
  }
  @media (max-width: 1024px) {
    .fqv-input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
