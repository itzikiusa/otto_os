<script lang="ts" module>
  /** What a finished (or failed / stopped) run produced. */
  export interface RunResult {
    outcome: 'done' | 'failed' | 'stopped';
    summary: string;
    criteria_met: number;
    criteria_total: number;
    checks_passed: number;
    checks_total: number;
    findings_fixed: number;
    findings_accepted: number;
    findings_open: number;
    known_issues: string[];
    not_done: string[];
    how_to_try: string | null;
    finished_at: string;
  }
</script>

<script lang="ts">
  // A run's result (shared run monitoring). A failed or stopped run LEADS with
  // what went wrong (`error`) and its recovery actions; a finished one with the
  // summary. Then the counts that back it (criteria met, checks passed,
  // findings fixed / accepted / open), known issues, what was not done, how to
  // try it, and the host's links (PR, diff).
  import type { Snippet } from 'svelte';
  import StatusGlyph from '../StatusGlyph.svelte';
  import RelTime from '../RelTime.svelte';
  import { keyAt } from '../../eachKeys';

  interface Props {
    result: RunResult;
    /** Why it failed / stopped, in plain words. */
    error?: string | null;
    /** Recovery (Retry / Resume) for a failed or stopped run. */
    actions?: Snippet;
    /** Links out (pull request, the change). */
    links?: Snippet;
    testid?: string;
  }
  let { result, error = null, actions, links, testid }: Props = $props();
  const failed = $derived(result.outcome !== 'done');
  const head = $derived(result.outcome === 'done' ? 'Finished' : result.outcome === 'failed' ? 'Failed' : 'Stopped');
  const stats = $derived([
    { label: 'Criteria met', value: `${result.criteria_met} of ${result.criteria_total}`, bad: result.criteria_met < result.criteria_total },
    { label: 'Checks passed', value: `${result.checks_passed} of ${result.checks_total}`, bad: result.checks_passed < result.checks_total },
    { label: 'Findings', value: `${result.findings_fixed} fixed · ${result.findings_accepted} accepted · ${result.findings_open} open`, bad: result.findings_open > 0 },
  ]);
</script>

<section class="result" class:failed data-testid={testid ?? 'result-summary'} data-outcome={result.outcome}>
  <header class="rs-head">
    <StatusGlyph status={result.outcome === 'done' ? 'success' : result.outcome === 'failed' ? 'failed' : 'idle'} size={16} />
    <h2 class="rs-title">{head}</h2>
    <span class="rs-when"><RelTime iso={result.finished_at} /></span>
  </header>
  {#if failed}
    <div class="rs-error" role="note">
      <p class="rs-error-text" dir="auto">{error || 'No reason was recorded.'}</p>
      {#if actions}<div class="rs-actions">{@render actions()}</div>{/if}
    </div>
  {/if}
  <p class="rs-summary" dir="auto">{result.summary}</p>
  <dl class="rs-stats">
    {#each stats as s, i (keyAt(s.label, i))}
      <div class="rs-stat"><dt>{s.label}</dt><dd class:bad={s.bad}>{s.value}</dd></div>
    {/each}
  </dl>
  {#if result.known_issues.length}
    <h3 class="rs-h">Known issues</h3>
    <ul class="rs-list">{#each result.known_issues as k, i (i)}<li dir="auto">{k}</li>{/each}</ul>
  {/if}
  {#if result.not_done.length}
    <h3 class="rs-h">Not done</h3>
    <ul class="rs-list">{#each result.not_done as k, i (i)}<li dir="auto">{k}</li>{/each}</ul>
  {/if}
  {#if result.how_to_try}
    <h3 class="rs-h">How to try it</h3>
    <p class="rs-try" dir="auto">{result.how_to_try}</p>
  {/if}
  {#if links}<div class="rs-links">{@render links()}</div>{/if}
</section>

<style>
  .result {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  .rs-head {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
  }
  .rs-title {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
  }
  .rs-when {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rs-error {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-5) var(--sp-6);
    border: 1px solid var(--border);
    border-inline-start: 3px solid var(--danger);
    border-radius: var(--radius-m);
    background: var(--danger-soft);
  }
  .rs-error-text {
    margin: 0;
    font-size: var(--fs-m);
    white-space: pre-wrap;
  }
  .rs-actions,
  .rs-links {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-4);
  }
  .rs-summary {
    margin: 0;
    font-size: var(--fs-l);
    line-height: 1.6;
    white-space: pre-wrap;
  }
  .rs-stats {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
    gap: var(--sp-4);
  }
  .rs-stat {
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .rs-stat dt {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rs-stat dd {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .rs-stat dd.bad {
    color: var(--warning);
  }
  .rs-h {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .rs-list {
    margin: 0;
    padding-inline-start: var(--sp-7);
    font-size: var(--fs-m);
    line-height: 1.5;
  }
  .rs-try {
    margin: 0;
    font-size: var(--fs-m);
    white-space: pre-wrap;
  }
</style>
