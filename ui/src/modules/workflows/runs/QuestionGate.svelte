<script lang="ts">
  // A step's question in the "Needs you" stack, answered in place: the
  // question's prompts and options come from the step thread (questionRequest.ts)
  // and the answer goes to the same request route as the conversation's own
  // card. A question that cannot be answered from here (an MCP ask, a thread
  // that no longer takes the answer, a read that failed) keeps the way into
  // the conversation. With the wait's request id the answer goes through the
  // run's answer route (questionAnswer.ts); a question whose
  // options could not be read can still be answered there in words.
  import { announce, announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ApiError } from '../../../lib/api/client';
  import type { RuntimeQuestion, RuntimeRequest } from '../../../lib/api/types';
  import GateCard from './GateCard.svelte';
  import { answerWorkflowAttention } from '../../../lib/api/workflows';
  import { answerable, draftAnswers, loadPendingRequest, missingAnswer, sendAnswers } from './questionRequest';
  import { oneAnswer } from './questionAnswer';
  import type { RunWait } from './runWaits';

  interface Props {
    runId: string;
    wait: RunWait;
    aside?: string;
    onopenstep: (nodeId: string, tab?: string) => void;
  }
  let { runId, wait, aside = '', onopenstep }: Props = $props();

  const threadId = $derived(wait.ref?.via !== 'mcp' ? (wait.ref?.thread_id ?? '') : '');
  const requestId = $derived(wait.ref?.request_id ?? '');
  let request = $state.raw<RuntimeRequest | null>(null);
  let loaded = $state(false);
  let picked = $state<Record<string, string[]>>({});
  let text = $state<Record<string, string>>({});
  let busy = $state(false);
  let error = $state<string | null>(null);
  let words = $state('');
  const byRun = $derived(!!runId && !!requestId && wait.ref?.via !== 'mcp');

  $effect(() => {
    const tid = threadId, rid = requestId;
    request = null;
    loaded = false;
    picked = {};
    text = {};
    error = null;
    if (!tid || !rid) {
      loaded = true;
      return;
    }
    const ac = new AbortController();
    loadPendingRequest(tid, rid, ac.signal).then(
      (q) => { request = q; loaded = true; },
      () => { if (!ac.signal.aborted) loaded = true; },
    );
    return () => ac.abort();
  });

  const form = $derived(answerable(request) ? request : null);
  const questions = $derived<RuntimeQuestion[]>(form?.questions ?? []);

  function pick(q: RuntimeQuestion, value: string, on: boolean): void {
    const cur = picked[q.id] ?? [];
    picked[q.id] = q.kind === 'multi' ? (on ? [...cur, value] : cur.filter((v) => v !== value)) : [value];
  }

  /** A 409 from the run's answer route: the question already has a
   *  different answer (or none it can take) — retrying would not help. */
  function failure(err: unknown, tail: string): string {
    if (err instanceof ApiError && err.status === 409) return 'Already answered: this question is closed.';
    return `Couldn’t send the answer. ${loadErrorText(err)} ${tail}`;
  }

  async function send(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!form || busy) return;
    const answers = draftAnswers(questions, picked, text);
    error = missingAnswer(questions, answers);
    if (error) return;
    busy = true;
    try {
      const one = byRun ? oneAnswer(questions, answers) : null;
      if (one != null) {
        const r = await answerWorkflowAttention(runId, requestId, { answer: one });
        announce(r.already ? 'Already answered' : 'Answer sent');
      } else {
        await sendAnswers(threadId, form.id, answers);
        announce('Answer sent');
      }
    } catch (err) {
      error = failure(err, 'Try again.');
    } finally {
      busy = false;
    }
  }

  /** A question whose options could not be read here: answered in words. */
  async function sendWords(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const answer = words.trim();
    if (!answer || busy) return;
    busy = true;
    error = null;
    try {
      const r = await answerWorkflowAttention(runId, requestId, { answer });
      words = '';
      announce(r.already ? 'Already answered' : 'Answer sent');
    } catch (err) {
      error = failure(err, 'Try again, or answer in the conversation.');
    } finally {
      busy = false;
    }
  }
</script>

<GateCard kind="question" icon="comment" title="{wait.name} asks" {aside}>
  {#if form}
    <form class="qform" onsubmit={send} data-testid="wf-question-form">
      {#each questions as q (q.id)}
        <fieldset class="q">
          <legend class="g-body" dir="auto">{q.prompt || q.header}</legend>
          {#if q.kind !== 'text' && q.options.length}
            <div class="opts">
              {#each q.options as o (o.value)}
                <label class="opt">
                  <input type={q.kind === 'multi' ? 'checkbox' : 'radio'} name="q-{form.id}-{q.id}" value={o.value} checked={(picked[q.id] ?? []).includes(o.value)} disabled={busy} onchange={(ev) => pick(q, o.value, ev.currentTarget.checked)} />
                  <span dir="auto">{o.label}{#if o.description}<span class="g-meta"> — {o.description}</span>{/if}</span>
                </label>
              {/each}
            </div>
          {/if}
          {#if q.kind === 'text' || q.allow_free_text}
            <textarea class="grow input" style:--min-rows={3} dir="auto" aria-label={q.kind === 'text' ? 'Your answer' : 'Another answer'} placeholder={q.kind === 'text' ? 'Your answer' : 'Or type another answer'} disabled={busy} bind:value={text[q.id]}></textarea>
          {/if}
        </fieldset>
      {/each}
      {#if error}<p class="g-meta err" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
      <div class="g-actions">
        {#if wait.nodeId}{@const id = wait.nodeId}<button type="button" class="btn ghost" onclick={() => onopenstep(id, 'conversation')}>Open conversation</button>{/if}
        <button type="submit" class="btn primary" data-testid="wf-question-send" disabled={busy}>{busy ? 'Sending…' : 'Send answer'}</button>
      </div>
    </form>
  {:else}
    <p class="g-body" dir="auto">{wait.ref?.text.split('\n')[0]}</p>
    {#if loaded && byRun}
      <form class="qform" onsubmit={sendWords} data-testid="wf-question-words">
        <textarea class="grow input" style:--min-rows={3} dir="auto" aria-label="Your answer" placeholder="Your answer (an option’s name, or your words)" disabled={busy} bind:value={words}></textarea>
        {#if error}<p class="g-meta err" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
        <div class="g-actions">
          {#if wait.nodeId}{@const id = wait.nodeId}<button type="button" class="btn ghost" onclick={() => onopenstep(id, 'conversation')}>Open conversation</button>{/if}
          <button type="submit" class="btn primary" data-testid="wf-question-send" disabled={busy || !words.trim()}>{busy ? 'Sending…' : 'Send answer'}</button>
        </div>
      </form>
    {:else}
      {#if loaded}<p class="g-meta">This question is answered in the step’s conversation.</p>{/if}
      <div class="g-actions">
        {#if wait.nodeId}{@const id = wait.nodeId}<button type="button" class="btn primary" onclick={() => onopenstep(id, 'conversation')}>Answer in the conversation</button>{/if}
      </div>
    {/if}
  {/if}
</GateCard>

<style>
  .qform { display: flex; flex-direction: column; gap: var(--sp-3); }
  .q { display: flex; flex-direction: column; gap: var(--sp-2); margin: 0; padding: 0; border: 0; min-inline-size: 0; }
  .q > legend { padding: 0; margin-block-end: var(--sp-3); }
  .opts { display: flex; flex-direction: column; gap: var(--sp-1); }
  .opt { display: flex; align-items: flex-start; gap: var(--sp-2); font-size: var(--fs-m); cursor: pointer; }
  .opt input { margin-block-start: 2px; }
  textarea { inline-size: 100%; resize: vertical; }
  .err { color: var(--danger); }
</style>
