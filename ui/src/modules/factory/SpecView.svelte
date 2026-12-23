<script lang="ts">
  // Spec: the person's request, verbatim; what "done" means — each criterion
  // with its status and the checks that prove it (a click opens Verify on that
  // check); and the questions asked, with who answered (you, or Otto on your
  // behalf).
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import type { FactoryCriterion, FactoryItemDetail, FactoryQuestion } from '../../lib/api/types';

  let { item, oncheck }: { item: FactoryItemDetail; oncheck: (checkId: string) => void } = $props();
  const checkTitle = (id: string) => item.checks.find((c) => c.id === id)?.title ?? 'A check';
  /** What was asked. The plan's approval is a gate of its own, not a question about the work. */
  const questions = $derived(item.questions.filter((q) => !item.gates.some((g) => g.kind === 'approve_plan' && g.ref?.id === q.id)));
  const CRIT: Record<FactoryCriterion['status'], { word: string; glyph: 'success' | 'failed' | 'queued'; tone: string }> = {
    met: { word: 'Met', glyph: 'success', tone: 'success' },
    unmet: { word: 'Not met', glyph: 'failed', tone: 'danger' },
    pending: { word: 'Not checked yet', glyph: 'queued', tone: '' },
  };
  function answeredBy(q: FactoryQuestion): string {
    if (q.status === 'dismissed') return 'Dismissed';
    if (q.answered_by === 'you') return q.answered_by_name ? `Answered by ${q.answered_by_name}` : 'Answered by you';
    if (q.answered_by === 'otto') return 'Answered by Otto on your behalf';
    return 'Waiting for an answer';
  }
</script>

<div class="spec" data-testid="view-spec">
  <section class="block">
    <h2 class="h">Request</h2>
    <blockquote class="request" dir="auto">{item.request}</blockquote>
  </section>

  {#if item.criteria.length}
    <section class="block">
      <h2 class="h">Done means</h2>
      <ul class="crit">
        {#each item.criteria as c (c.id)}
          {@const w = CRIT[c.status]}
          <li class="crit-row" data-testid="criterion-{c.id}">
            <span class="crit-state {w.tone}"><StatusGlyph status={w.glyph} size={14} />{w.word}</span>
            <span class="crit-text" dir="auto">{c.text}</span>
            {#if c.check_ids.length}
              <span class="crit-checks">
                {#each c.check_ids as cid (cid)}
                  <button type="button" class="btn small ghost" title="Open this check on Verify" onclick={() => oncheck(cid)}>{checkTitle(cid)}</button>
                {/each}
              </span>
            {/if}
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  {#if questions.length}
    <section class="block">
      <h2 class="h">Questions</h2>
      <ul class="qs">
        {#each questions as q (q.id)}
          <li class="q" data-status={q.status}>
            <div class="q-text" dir="auto"><span>{q.text}</span>{#if q.blocking && q.status === 'open'}<Badge tone="warn" label="Blocks planning" />{/if}</div>
            {#if q.why}<div class="q-why" dir="auto">Why it matters: {q.why}</div>{/if}
            {#if q.answer}<div class="q-answer" dir="auto">{q.answer}</div>{/if}
            <div class="q-by">{answeredBy(q)}</div>
          </li>
        {/each}
      </ul>
    </section>
  {/if}
</div>

<style>
  .spec {
    display: flex;
    flex-direction: column;
    gap: var(--sp-7);
    max-inline-size: var(--read-col);
  }
  .block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .h {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .request {
    margin: 0;
    padding: var(--sp-5) var(--sp-6);
    border-inline-start: 3px solid var(--border-strong);
    background: var(--surface);
    border-radius: var(--radius-s);
    font-size: var(--fs-l);
    line-height: 1.6;
    white-space: pre-wrap;
  }
  .crit,
  .qs {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }
  .crit-row {
    display: grid;
    grid-template-columns: 150px minmax(0, 1fr);
    gap: var(--sp-2) var(--sp-5);
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-m);
  }
  .crit-state {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .crit-state.success {
    color: var(--success);
  }
  .crit-state.danger {
    color: var(--danger);
  }
  .crit-checks {
    grid-column: 2;
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .q {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-m);
  }
  .q-text {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
    font-weight: 500;
  }
  .q-why,
  .q-by {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .q-answer {
    white-space: pre-wrap;
  }
  @media (max-width: 640px) {
    .crit-row {
      grid-template-columns: minmax(0, 1fr);
    }
    .crit-checks {
      grid-column: 1;
    }
  }
</style>
