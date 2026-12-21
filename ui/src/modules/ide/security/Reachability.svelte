<script lang="ts">
  import type { SecurityFinding } from '../../../lib/api/types';
  import { matchEvidence } from './reportEvidence';
  import { assessFindingReachabilityCertainty } from './reportQualityProvenance';
  import { applyRepoMoveMapping } from './reportQualityStore';
  import type { RepoMoveMapping } from './reportQualityGovernance';
  import { reachLabels, reachState, severityLabel, traceLocation } from './securityViewModel';

  interface SkippedEngineNote {
    engine: string;
    reason: string;
    failed: boolean;
  }

  let {
    finding,
    onOpen,
    traceRoots,
    skipped = [],
    scannedRoots = [],
    repoMoves = [],
  }: {
    finding: SecurityFinding;
    traceRoots: readonly (string | null)[];
    skipped?: readonly SkippedEngineNote[];
    scannedRoots?: readonly string[];
    repoMoves?: readonly RepoMoveMapping[];
    onOpen: (finding: SecurityFinding) => void;
  } = $props();

  const state = $derived(reachState(finding));
  const evidence = $derived(finding.reachability);
  const match = $derived(matchEvidence(finding));
  // Single canonical certainty decision shared with ReportQualityModal & Rust (OT-18.16).
  const certainty = $derived(assessFindingReachabilityCertainty(finding, skipped, scannedRoots));
  const downgradedNoCall = $derived(
    state === 'no_call_found' && certainty.certainty === 'reachability_unavailable',
  );
  const summaryLabel = $derived(
    downgradedNoCall
      ? 'Reachability unavailable'
      : state === 'unknown'
        ? `${match.label} · ${match.gap}`
        : reachLabels[state],
  );
  const explanationText = $derived(
    downgradedNoCall
      ? certainty.explanation
      : state === 'unknown'
        ? match.explanation
        : certainty.explanation,
  );
</script>

<details class="reach">
  <summary>
    {summaryLabel}
    {#if state === 'no_call_found' && !downgradedNoCall && finding.original_severity}
      · {severityLabel(finding.original_severity)} severity → {severityLabel(finding.severity)} priority
    {/if}
    {#if evidence?.steps.length} · {evidence.steps.length} steps{/if}
    {#if evidence?.truncated} · Partial trace{/if}
  </summary>
  <p>{explanationText}</p>
  {#if state === 'dependency_only' || downgradedNoCall}
    <p>Check the deployed version, runtime provider and any wrappers used by the application.</p>
  {/if}
  {#if evidence?.steps.length}
    <ol>
      {#each evidence.steps as step, i (i)}
        {@const { root, label } = traceLocation(finding, step, traceRoots)}
        {@const relocatedRoot = root ? applyRepoMoveMapping(root, repoMoves) : root}
        <li>
          {#if relocatedRoot && step.path && step.line}
            {@const path = step.path}
            {@const line = step.line}
            <button type="button" dir="ltr" onclick={() => onOpen({ ...finding, root: relocatedRoot, path, line, end_line: line, sarif_source: null })}>{label}</button>
          {:else}
            <code dir="ltr">{label}</code>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
</details>

<style>
  .reach { color: var(--text-dim); font-size: var(--fs-s); min-width: 0; overflow-wrap: anywhere; }
  summary { cursor: pointer; color: var(--accent-text); width: fit-content; padding-block: 4px; }
  p, ol { margin-block: var(--sp-3); }
  p { max-inline-size: 75ch; line-height: 1.5; }
  ol { padding: var(--sp-3) var(--sp-5); padding-inline-start: var(--sp-9); background: var(--surface-2); border-radius: var(--radius-s); }
  li { padding-block: var(--sp-1); }
  li::marker { font-variant-numeric: tabular-nums; color: var(--text-dim); }
  @container findings (max-width: 800px) {
    li button, .reach summary { min-block-size: 40px; }
  }
  /* A block button aligns the marker to its first line, even when the
     touch target centers a single line or the label wraps. */
  button { display: block; border: 0; background: transparent; padding: 4px 0; font: inherit; font-family: var(--font-mono); color: var(--accent-text); cursor: pointer; text-align: start; overflow-wrap: anywhere; max-width: 100%; }
  button:hover { text-decoration: underline; }
</style>
