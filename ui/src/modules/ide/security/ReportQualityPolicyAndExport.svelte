<script lang="ts">
  import Badge from '../../../lib/components/Badge.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { downloadSanitizedJsonReport } from './securityReportExport';
  import {
    comparePolicyThresholds,
    identifyCiReviewExceptionImpact,
    identifyDecisiveExceptions,
    parsePolicyLimitInput,
    type CiReviewPolicy,
    type PolicyThresholds,
    type ReportQualitySnapshot,
    type ReportScanInput,
    type SavedReviewCounts,
  } from './reportQuality';

  let {
    detail,
    snapshot,
    daemonReviewCounts,
    ciMaxOpenInput = $bindable(),
    ciMaxInProgressInput = $bindable(),
  }: {
    detail: ReportScanInput;
    snapshot: ReportQualitySnapshot;
    daemonReviewCounts: SavedReviewCounts | null;
    ciMaxOpenInput: string;
    ciMaxInProgressInput: string;
  } = $props();

  // Hypothetical local severity threshold preview inputs (OT-18.22)
  let currentMaxCriticalInput = $state('0');
  let proposedMaxCriticalInput = $state('0');
  let currentMaxHighInput = $state('2');
  let proposedMaxHighInput = $state('0');

  const ciMaxOpenParsed = $derived(parsePolicyLimitInput(ciMaxOpenInput));
  const ciMaxInProgressParsed = $derived(parsePolicyLimitInput(ciMaxInProgressInput));
  const curCritParsed = $derived(parsePolicyLimitInput(currentMaxCriticalInput));
  const propCritParsed = $derived(parsePolicyLimitInput(proposedMaxCriticalInput));
  const curHighParsed = $derived(parsePolicyLimitInput(currentMaxHighInput));
  const propHighParsed = $derived(parsePolicyLimitInput(proposedMaxHighInput));

  const ciLimitsValid = $derived(ciMaxOpenParsed.valid && ciMaxInProgressParsed.valid);
  const sevLimitsValid = $derived(
    curCritParsed.valid && propCritParsed.valid && curHighParsed.valid && propHighParsed.valid,
  );

  const ciPolicy = $derived<CiReviewPolicy>({
    max_open: ciMaxOpenParsed.valid ? ciMaxOpenParsed.value : null,
    max_in_progress: ciMaxInProgressParsed.valid ? ciMaxInProgressParsed.value : null,
  });

  const ciAudit = $derived(
    ciLimitsValid
      ? identifyCiReviewExceptionImpact(detail, ciPolicy, null, daemonReviewCounts)
      : null,
  );

  const hypotheticalComparison = $derived.by(() => {
    if (!sevLimitsValid) return null;
    const currentPolicy: PolicyThresholds = {
      name: 'Current',
      max_critical: curCritParsed.valid ? curCritParsed.value : null,
      max_high: curHighParsed.valid ? curHighParsed.value : null,
    };
    const proposedPolicy: PolicyThresholds = {
      name: 'Proposed',
      max_critical: propCritParsed.valid ? propCritParsed.value : null,
      max_high: propHighParsed.valid ? propHighParsed.value : null,
    };
    return {
      comparison: comparePolicyThresholds(detail, currentPolicy, proposedPolicy),
      exceptions: identifyDecisiveExceptions(detail, proposedPolicy),
    };
  });

  // Sanitized export preview expand & direct download (OT-18.20)
  let showAllRemoved = $state(false);
  let exportingSanitized = $state(false);
  const visibleRemovals = $derived(
    showAllRemoved
      ? snapshot.sanitizedPreview.removed_items
      : snapshot.sanitizedPreview.removed_items.slice(0, 6),
  );

  async function handleDownloadSanitized() {
    exportingSanitized = true;
    try {
      const res = await downloadSanitizedJsonReport(snapshot.sanitizedPreview);
      if (res) toasts.success(res.message);
    } finally {
      exportingSanitized = false;
    }
  }
</script>

<!-- OT-18.22 & OT-18.23: Actual CI policy audit vs Hypothetical severity preview -->
<section class="rq-card" aria-label="CI policy audit and hypothetical threshold preview">
  <div class="rq-head">
    <h3>Actual CI review-status audit</h3>
    {#if !ciLimitsValid}
      <Badge tone="warn" label="Invalid threshold input" />
    {:else if ciAudit}
      <Badge
        tone={ciAudit.exit_code_with_exceptions === 0
          ? 'ok'
          : ciAudit.exit_code_with_exceptions === 2
            ? 'warn'
            : 'bad'}
        label={`CI exit ${ciAudit.exit_code_with_exceptions} (${ciAudit.with_exceptions.status})`}
      />
    {/if}
  </div>
  <p class="rq-dim">
    Matches <code>security-review-status.mjs</code> using saved review counts (<code>max_open</code>, <code>max_in_progress</code>). Leave blank to disable a limit.
  </p>
  <div class="rq-form-grid">
    <label>
      CI max open
      <input type="text" dir="ltr" inputmode="numeric" bind:value={ciMaxOpenInput} aria-invalid={!ciMaxOpenParsed.valid} />
      {#if !ciMaxOpenParsed.valid}<span class="rq-error">{ciMaxOpenParsed.error}</span>{/if}
    </label>
    <label>
      CI max in progress
      <input type="text" dir="ltr" inputmode="numeric" bind:value={ciMaxInProgressInput} aria-invalid={!ciMaxInProgressParsed.valid} />
      {#if !ciMaxInProgressParsed.valid}<span class="rq-error">{ciMaxInProgressParsed.error}</span>{/if}
    </label>
  </div>
  {#if ciAudit}
    <p class="rq-dim" data-testid="rq-ci-audit-summary">{ciAudit.summary}</p>
    {#if ciAudit.decisive_exceptions.length > 0}
      <ul class="rq-list">
        {#each ciAudit.decisive_exceptions as ex (ex.trace.finding_fingerprint)}
          <li>{ex.trace.rule} ({ex.source_file}): {ex.justification} [{ex.flipped_rules.join(', ')}]</li>
        {/each}
      </ul>
    {/if}
  {:else}
    <p class="rq-error">Fix invalid CI limit inputs above before evaluating the CI verdict.</p>
  {/if}

  <div class="rq-divider"></div>
  <div class="rq-head">
    <h3>Hypothetical severity threshold preview (local only)</h3>
    {#if !sevLimitsValid}
      <Badge tone="warn" label="Invalid threshold input" />
    {:else if hypotheticalComparison}
      <Badge
        tone={hypotheticalComparison.comparison.proposed.passed ? 'ok' : 'bad'}
        label={hypotheticalComparison.comparison.proposed.passed ? 'Proposed passes' : 'Proposed fails'}
      />
    {/if}
  </div>
  <p class="rq-dim">
    Hypothetical local severity comparison — separate from the CI review-status exit code above. Leave blank to disable a limit.
  </p>
  <div class="rq-form-grid">
    <label>
      Current max critical
      <input type="text" dir="ltr" inputmode="numeric" bind:value={currentMaxCriticalInput} aria-invalid={!curCritParsed.valid} />
      {#if !curCritParsed.valid}<span class="rq-error">{curCritParsed.error}</span>{/if}
    </label>
    <label>
      Proposed max critical
      <input type="text" dir="ltr" inputmode="numeric" bind:value={proposedMaxCriticalInput} aria-invalid={!propCritParsed.valid} />
      {#if !propCritParsed.valid}<span class="rq-error">{propCritParsed.error}</span>{/if}
    </label>
    <label>
      Current max high
      <input type="text" dir="ltr" inputmode="numeric" bind:value={currentMaxHighInput} aria-invalid={!curHighParsed.valid} />
      {#if !curHighParsed.valid}<span class="rq-error">{curHighParsed.error}</span>{/if}
    </label>
    <label>
      Proposed max high
      <input type="text" dir="ltr" inputmode="numeric" bind:value={proposedMaxHighInput} aria-invalid={!propHighParsed.valid} />
      {#if !propHighParsed.valid}<span class="rq-error">{propHighParsed.error}</span>{/if}
    </label>
  </div>
  {#if hypotheticalComparison}
    <p class="rq-dim">
      Hypothetical transition: {hypotheticalComparison.comparison.transition} · {hypotheticalComparison.exceptions.summary}
    </p>
  {:else}
    <p class="rq-error">Verdict withheld: enter whole numbers 0 or greater, or leave blank to disable.</p>
  {/if}
</section>

<!-- OT-18.20: Sanitized export preview (all items inspectable + exact payload download) -->
<section class="rq-card" aria-label="Sanitized export preview">
  <div class="rq-head">
    <h3>Sanitized export removal preview</h3>
    <div class="rq-head-actions">
      <Badge tone="neutral" label={plural(snapshot.sanitizedPreview.total_removed, 'field')} />
      <button
        type="button"
        class="btn small"
        disabled={exportingSanitized}
        onclick={() => void handleDownloadSanitized()}
      >
        Download sanitized JSON
      </button>
    </div>
  </div>
  {#if snapshot.sanitizedPreview.removed_items.length > 0}
    <ul class="rq-list" data-testid="rq-sanitized-removals">
      {#each visibleRemovals as item (item.field_path)}
        <li>
          <code dir="ltr">{item.field_path}</code> → {item.replacement} ({item.category})
          {#if item.trace} · {item.trace.disposition}{/if}
        </li>
      {/each}
    </ul>
    {#if snapshot.sanitizedPreview.removed_items.length > 6}
      <div>
        <button
          type="button"
          class="btn small ghost"
          onclick={() => { showAllRemoved = !showAllRemoved; }}
        >
          {showAllRemoved
            ? 'Show fewer'
            : `Show all ${snapshot.sanitizedPreview.removed_items.length} removed fields`}
        </button>
      </div>
    {/if}
  {:else}
    <p class="rq-dim">No sensitive workstation paths, secrets, or internal notes require removal.</p>
  {/if}
</section>

<style>
  .rq-card { display: grid; gap: var(--sp-3); padding: var(--sp-4); border: 1px solid var(--separator); border-radius: var(--radius-m); background: var(--surface); }
  .rq-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
  .rq-head-actions { display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .rq-dim { margin: 0; color: var(--text-dim); line-height: 1.5; }
  .rq-error { margin: 0; color: var(--danger); font-size: var(--fs-xs); }
  .rq-list { margin: 0; padding-inline-start: var(--sp-6); display: grid; gap: var(--sp-2); color: var(--text-dim); }
  .rq-form-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: var(--sp-3); align-items: end; }
  label { display: grid; gap: var(--sp-1); color: var(--text-dim); min-inline-size: 0; }
  input { inline-size: 100%; min-inline-size: 0; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-2) var(--sp-3); font-size: var(--fs-s); }
  input[aria-invalid='true'] { border-color: var(--danger); }
  .rq-divider { block-size: 1px; background: var(--separator); margin-block: var(--sp-2); }
</style>
