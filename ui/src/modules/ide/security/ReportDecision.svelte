<script lang="ts">
  import type { SecurityFinding } from '../../../lib/api/types';
  import { reportDecision } from './reportDecision';

  let { findings, suppressions, inProgress }: {
    findings: readonly SecurityFinding[];
    suppressions: Record<string, string>;
    inProgress: Record<string, { number: number }>;
  } = $props();
  const decision = $derived(reportDecision(findings, suppressions, inProgress));
</script>

<section class="review-decision" dir="auto" aria-label="Review guidance">
  <p>{decision.summary}</p>
  {#if findings.length > 1}
    <p>{decision.open} open · {decision.linked} in progress · {decision.dismissed} not relevant</p>
  {/if}
  <p><strong>Next step</strong> {decision.next}</p>
  <p class="qualifiers">{decision.confidence} · Owner unavailable in this report</p>
</section>

<style>
  .review-decision { display: grid; gap: var(--sp-2); max-inline-size: 80ch; }
  p { margin: 0; font-size: var(--fs-s); line-height: 1.5; overflow-wrap: anywhere; }
  strong { font-weight: 600; }
  .qualifiers { color: var(--text-dim); }
</style>
