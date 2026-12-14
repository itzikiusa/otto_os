<script lang="ts">
  import type { SecurityFinding, SecurityScanDetail } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { reviewCounts, type reviewState } from './securityReportActions';

  let { groupCount, findings, detail, reviews, hidden }: {
    groupCount: number;
    findings: readonly SecurityFinding[];
    detail: SecurityScanDetail | null;
    reviews: ReturnType<typeof reviewState>;
    hidden: number | null;
  } = $props();

  let expanded = $state(false);
  const loaded = $derived(detail?.findings.length ?? 0);
  const saved = $derived(detail?.scan.status === 'completed' ? detail.scan.count : null);
  const matching = $derived(findings.length === loaded ? reviews : reviewCounts(findings, reviews));
</script>

{#snippet breakdown(label: string, total: number, state: ReturnType<typeof reviewCounts>)}
  {@const reviewed = state.counts.pending + state.counts.dismissed}
  <p>
    <strong>{label}</strong> · {total - reviewed} open · {reviewed} reviewed
    ({state.counts.pending} in progress · {state.counts.dismissed} not relevant{#if state.flaggedCount}, including {plural(state.flaggedCount, 'false positive')}{/if})
  </p>
{/snippet}

<span class="sr-only" role="status" aria-label="Matching findings" aria-atomic="true">
  {plural(findings.length, 'finding')} in {plural(groupCount, 'group')}
</span>
<details bind:open={expanded} data-testid="security-report-counts">
  <summary>
    Showing {plural(groupCount, 'group')} ({plural(findings.length, 'finding')})
    {#if loaded > findings.length}
      · {loaded - findings.length} of {loaded} loaded findings outside this view
    {/if}
    {#if hidden !== null}
      · {hidden} hidden by severity. Summary totals include hidden levels.
    {/if}
  </summary>
  {#if expanded}
    <div dir="auto">
      <p>{#if saved !== null}{saved} saved ·{' '}{/if}{loaded} loaded · {findings.length} matching across all pages</p>
      {#if saved !== null && saved !== loaded}
        <p>The saved total differs from the rows available in this project. Review counts cover loaded rows only.</p>
      {/if}
      {@render breakdown('Loaded report', loaded, reviews)}
      {@render breakdown('Current view', findings.length, matching)}
      <p>Open findings have no review decision. A group can contain several locations or fixes.</p>
    </div>
  {/if}
</details>

<style>
  details { min-inline-size: 0; color: var(--text-dim); font-size: var(--fs-s); line-height: 1.5; }
  summary { cursor: pointer; overflow-wrap: anywhere; }
  summary:hover, strong { color: var(--text); }
  div { margin-block-start: var(--sp-3); display: grid; gap: var(--sp-2); }
  p { margin: 0; overflow-wrap: anywhere; }
</style>
