<script lang="ts">
  // Verify: the checks as evidence (shared EvidenceTable) and, when Otto went
  // back to Build after a failure, the attempts strip.
  import EvidenceTable from '../../lib/components/run/EvidenceTable.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type { FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import { earlyResults, whyFailed } from './factoryRun';

  let { item, run = null, focus = null, open = null }: { item: FactoryItemDetail; run?: FlowRunSnapshot | null; focus?: string | null; open?: string | null } = $props();
  const gateOpen = $derived(item.gates.some((g) => g.status === 'open' && g.stage === 'verify'));
  // Rounds are worth a list only once something failed: a run that passed
  // each time has nothing to tell.
  const failedOnce = $derived(item.attempts.some((a) => a.failing_check_ids.length > 0));
  const round = (s: string): string => s.replace(/^Round \d+:\s*/, '');
  // The decision above says it for its own check (`open`).
  /** Before Verify begins, the results are from Build. */
  const early = $derived(item.stages.find((s) => s.stage === 'verify')?.status === 'pending' && !!earlyResults(item.checks));
  const failing = $derived(item.checks.filter((c) => (c.status === 'failed' || c.status === 'blocked') && c.id !== open).flatMap((c) => { const why = whyFailed(run, c.id); return why ? [{ id: c.id, title: c.title, why }] : []; }));
  const proves = (c: { id: string }) => {
    const cid = item.checks.find((x) => x.id === c.id)?.criterion_id;
    return cid ? (item.criteria.find((k) => k.id === cid)?.text ?? null) : null;
  };
</script>

<div class="verify" data-testid="view-verify">
  {#if failedOnce}
    <section class="attempts" aria-label="Attempts">
      <h2 class="h">Attempts</h2>
      <p class="rule" data-testid="stop-rule">When a check fails, Otto goes back to Build and tries again. It stops when an attempt makes no progress on the failing checks, or when the depth’s fix rounds run out, and then asks you{gateOpen ? ' — your options are above' : ''}.</p>
      <ol class="a-list">
        {#each item.attempts as a (a.n)}
          <li data-testid="attempt-{a.n}"><span class="a-n">Attempt {a.n}</span>{#if a.metric}<span class="a-metric mono" dir="ltr">{a.metric}</span>{/if}<span dir="auto">{round(a.summary)}</span>{#if a.failing_check_ids.length}<span class="a-metric">{a.failing_check_ids.length} failing</span>{/if}</li>
        {/each}
      </ol>
    </section>
  {/if}
  {#if early}<p class="rule" data-testid="verify-early">These ran while the change is still being built. What changes after that is checked again.</p>{/if}
  {#if failing.length}
    <section aria-label="Why it failed" data-testid="verify-why">
      <h2 class="h">{early ? 'Failing so far' : 'Why it failed'}</h2>
      <ul class="a-list">{#each failing as c (c.id)}<li><span class="a-n" dir="auto">{c.title}</span><span dir="auto">{c.why}</span></li>{/each}</ul>
    </section>
  {/if}
  {#if item.checks.length}
    <EvidenceTable checks={item.checks} {proves} focusId={focus} openId={open} />
  {:else}
    <EmptyState variant="panel" icon="check" title="No checks yet" body="Checks run once the change is built." headingLevel={2} />
  {/if}
</div>

<style>
  .verify { display: flex; flex-direction: column; gap: var(--sp-6); }
  .h { margin: 0 0 var(--sp-3); font-size: var(--fs-m); font-weight: 600; }
  .a-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-3); font-size: var(--fs-m); }
  .a-list li { display: flex; flex-wrap: wrap; gap: var(--sp-4); }
  .rule { margin: 0 0 var(--sp-4); font-size: var(--fs-s); color: var(--text-dim); max-inline-size: var(--read-col); }
  .a-n { font-weight: 500; }
  .a-metric { color: var(--text-dim); font-size: var(--fs-s); }
</style>
