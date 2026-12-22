<script lang="ts">
  // Review: who read the change in each round and the score each gave (also
  // when nobody found anything), then the findings grouped by status (open first) with severity, file:line
  // (a click opens Build on that file), the code at that line, the claim, who
  // raised it and its state.
  import Badge from '../../lib/components/Badge.svelte';
  import { harnessLabel } from '../../lib/providerRegistry';
  import type { FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import { plural } from '../../lib/plural';
  import { reviewEnd, reviewRoundRows } from './factoryRun';
  import { keyAt } from '../../lib/eachKeys';
  import { groupFindings, FINDING_STATE } from './factoryModel';

  /** "correctness · claude · opus" as people read it. */
  const by = (r: string): string => {
    const [what, ...who] = r.split(' · ');
    return [`Raised by the ${what.replaceAll('_', ' ')} review`, who[0] && harnessLabel(who[0]), ...who.slice(1)].filter(Boolean).join(' · ');
  };

  let { item, run = null, onfile }: { item: FactoryItemDetail; run?: FlowRunSnapshot | null; onfile: (path: string) => void } = $props();
  const groups = $derived(groupFindings(item.findings));
  const rounds = $derived(reviewRoundRows(run));
  const info = $derived(item.stage_info.find((s) => s.stage === 'review'));
  const status = $derived(info?.status ?? 'pending');
  const end = $derived(status === 'done' ? reviewEnd(info?.summary) : null);
  const readers = $derived(new Set(rounds.flatMap((r) => r.lenses.map((l) => l.lens))).size);
  const none = $derived(
    status === 'done' ? ['No findings', readers ? `${plural(readers, 'reviewer')} read the change in ${plural(rounds.length, 'round')} and reported nothing to fix.` : 'The review reported nothing to fix.']
      : status === 'skipped' ? ['Not reviewed', 'This run has no review step, or it ended before it.']
      : status === 'pending' ? ['Not reviewed yet', 'Reviewers read the change once it is built and checked.']
      : ['No findings so far', 'Reviewers are reading the change.'],
  );
</script>

<div class="review" data-testid="view-review">
  {#each groups as g (g.status)}
    <section>
      <h2 class="h">{g.label} <span class="n">{g.items.length}</span></h2>
      {#each g.items as f (f.id)}
        <article class="finding">
          <div class="f-head">
            <Badge tone={f.severity === 'critical' || f.severity === 'major' ? 'bad' : 'neutral'} label={f.severity[0].toUpperCase() + f.severity.slice(1)} />
            <span class="f-title" dir="auto">{f.title}</span>
            <span class="f-state">{FINDING_STATE[f.status]}</span>
          </div>
          {#if f.file}<button type="button" class="f-loc mono" dir="ltr" title="Open this file on Build" onclick={() => f.file && onfile(f.file)}>{f.file}{f.line ? `:${f.line}` : ''}</button>{/if}
          {#if f.excerpt}
            {@const from = f.excerpt.start_line}
            <div class="code mono" dir="ltr">{#each f.excerpt.lines as line, i (i)}<div class="c-line" class:at={from + i === f.line}><span class="c-n" aria-hidden="true">{from + i}</span><code>{line || ' '}</code></div>{/each}</div>
          {/if}
          <p class="claim" dir="auto">{f.claim}</p>
          {#if f.status_note && f.status_note !== FINDING_STATE[f.status]}<p class="claim" dir="auto"><strong>{FINDING_STATE[f.status]}:</strong> {f.status_note}</p>{/if}
          {#if f.reviewer}<p class="by">{by(f.reviewer)}</p>{/if}
        </article>
      {/each}
    </section>
  {:else}
    <div data-testid="review-none"><h2 class="h">{none[0]}</h2><p class="by">{none[1]}</p></div>
  {/each}
  {#if rounds.length}
    <section data-testid="review-rounds">
      <h2 class="h">{rounds.length === 1 ? 'Reviewers' : 'Review rounds'}</h2>
      {#if end}<p class="by end" dir="auto">{end}</p>{/if}
      {#each rounds as r (r.round)}
        {#if rounds.length > 1}<h3 class="r-n">Round {r.round}</h3>{/if}
        <ul class="lenses">
          {#each r.lenses as l, i (keyAt(l.lens, i))}<li><span class="l-name">{l.lens}</span><span class="l-score">{l.score == null ? 'No score' : `${l.score} of 10`}</span>{#if l.note}<span class="by l-note" dir="auto">{l.note}</span>{/if}</li>{/each}
        </ul>
      {/each}
    </section>
  {/if}
</div>

<style>
  .review { display: flex; flex-direction: column; gap: var(--sp-6); }
  .h { margin: 0 0 var(--sp-3); font-size: var(--fs-m); font-weight: 600; }
  .n { color: var(--text-dim); font-weight: 400; }
  .finding { display: flex; flex-direction: column; gap: var(--sp-3); padding: var(--sp-4) var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); margin-block-end: var(--sp-4); }
  .f-head { display: flex; gap: var(--sp-4); align-items: center; }
  .f-title { flex: 1; font-weight: 500; font-size: var(--fs-m); }
  .f-state, .by { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
  .code { margin: 0; padding: var(--sp-4); background: var(--surface-2); border-radius: var(--radius-s); font-size: var(--fs-s); overflow-x: auto; }
  .c-line { display: flex; gap: var(--sp-4); inline-size: max-content; min-inline-size: 100%; }
  .c-line.at { background: var(--warning-soft); }
  .c-line code { white-space: pre; font: inherit; }
  .c-n { flex: none; min-inline-size: 3ch; text-align: end; color: var(--text-dim); user-select: none; }
  .f-loc { align-self: flex-start; border: 0; background: none; padding: 0; color: var(--accent-text); font-size: var(--fs-s); cursor: pointer; text-align: start; }
  .f-loc:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .claim { margin: 0; font-size: var(--fs-m); }
  .end { margin-block-end: var(--sp-4); }
  .r-n { margin: var(--sp-4) 0 var(--sp-2); font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  .lenses { list-style: none; margin: 0; padding: 0; font-size: var(--fs-m); max-inline-size: var(--read-col); }
  .lenses li { display: flex; flex-wrap: wrap; gap: var(--sp-1) var(--sp-4); padding-block: var(--sp-3); border-block-end: 1px solid var(--separator); }
  .l-name { flex: 1; }
  .l-name::first-letter { text-transform: uppercase; }
  .l-score { font-variant-numeric: tabular-nums; }
  .l-note { flex-basis: 100%; }
</style>
