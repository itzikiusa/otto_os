<script lang="ts">
  import Badge from '../../../lib/components/Badge.svelte';
  import { plural } from '../../../lib/plural';
  import {
    saveInternalGuidance,
    saveReviewerConfidence,
    type ConfidenceInput,
    type InternalRemediationGuidance,
    type ReportQualitySnapshot,
    type ReportScanInput,
    type ReviewerConfidence,
  } from './reportQuality';

  let {
    detail,
    scopeKey,
    snapshot,
    confidenceInputs = $bindable(),
    guidanceLibrary = $bindable(),
  }: {
    detail: ReportScanInput;
    scopeKey: string;
    snapshot: ReportQualitySnapshot;
    confidenceInputs: ConfidenceInput[];
    guidanceLibrary: InternalRemediationGuidance[];
  } = $props();

  // Interactive reviewer confidence (OT-18.24)
  let selectedFp = $state('');
  const effectiveFp = $derived(selectedFp || detail.findings[0]?.fingerprint || '');
  let confidenceLevel = $state<ReviewerConfidence>('medium');
  let confidenceRationale = $state('');

  function saveConfidence() {
    if (!effectiveFp) return;
    const next: ConfidenceInput = {
      finding_fingerprint: effectiveFp,
      reviewer_confidence: confidenceLevel,
      reviewer: 'current-reviewer',
      recorded_at: new Date().toISOString(),
      rationale: confidenceRationale.trim() || 'Recorded independently of impact severity',
    };
    const updated = [
      ...confidenceInputs.filter((c) => c.finding_fingerprint !== effectiveFp),
      next,
    ];
    confidenceInputs = updated;
    saveReviewerConfidence(detail.scan.id, updated);
    confidenceRationale = '';
  }

  // Interactive internal remediation guidance (OT-18.25)
  let guidanceTitle = $state('');
  let guidanceRule = $state('');
  let guidancePackage = $state('');
  let guidanceSteps = $state('');
  let guidanceAlternative = $state('');

  function addGuidance() {
    const title = guidanceTitle.trim();
    const rule = guidanceRule.trim();
    const pkg = guidancePackage.trim();
    if (!title || (!rule && !pkg)) return;
    const steps = guidanceSteps
      .split('\n')
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    const updated: InternalRemediationGuidance[] = [
      ...guidanceLibrary,
      {
        guidance_id: `guidance-${Date.now()}-${guidanceLibrary.length + 1}`,
        title,
        match_rule: rule || null,
        match_package: pkg || null,
        owner_team: 'maintainers',
        author: 'maintainer',
        updated_at: new Date().toISOString(),
        steps: steps.length > 0 ? steps : ['Follow internal remediation standard.'],
        approved_alternative: guidanceAlternative.trim() || null,
      },
    ];
    guidanceLibrary = updated;
    saveInternalGuidance(scopeKey, updated);
    guidanceTitle = '';
    guidanceRule = '';
    guidancePackage = '';
    guidanceSteps = '';
    guidanceAlternative = '';
  }
</script>

<!-- OT-18.24 & OT-18.25: Persisted reviewer confidence & internal remediation guidance -->
{#if detail.findings.length > 0}
  <section class="rq-card" aria-label="Reviewer confidence and internal guidance">
    <h3>Reviewer confidence &amp; internal remediation guidance</h3>
    <div class="rq-form-grid">
      <label>
        Finding
        <select bind:value={selectedFp}>
          {#each detail.findings.slice(0, 50) as f (f.fingerprint)}
            <option value={f.fingerprint}>{f.rule} · {f.path}</option>
          {/each}
        </select>
      </label>
      <label>
        Reviewer confidence (independent of severity)
        <select bind:value={confidenceLevel}>
          <option value="high">High</option>
          <option value="medium">Medium</option>
          <option value="low">Low</option>
          <option value="uncertain">Uncertain</option>
        </select>
      </label>
      <label>
        Confidence rationale
        <input type="text" dir="auto" placeholder="Why this confidence level" bind:value={confidenceRationale} />
      </label>
      <div class="rq-actions">
        <button type="button" class="btn small" onclick={saveConfidence}>Record confidence</button>
      </div>
    </div>
    {#if snapshot.confidenceRecords.length > 0}
      <ul class="rq-list" data-testid="rq-confidence-records">
        {#each snapshot.confidenceRecords as rec (rec.trace.finding_fingerprint)}
          <li>
            <span class="rq-strong">{rec.trace.rule}</span> ({rec.trace.disposition}):
            impact {rec.impact_severity} · confidence {rec.reviewer_confidence} — {rec.rationale}
          </li>
        {/each}
      </ul>
    {/if}

    <div class="rq-divider"></div>
    <div class="rq-form-grid">
      <label>
        Guidance title
        <input type="text" dir="auto" placeholder="Use approved internal wrapper" bind:value={guidanceTitle} />
      </label>
      <label>
        Match rule or CVE
        <input type="text" dir="ltr" placeholder="CVE-2026-1001" bind:value={guidanceRule} />
      </label>
      <label>
        Match package (optional)
        <input type="text" dir="ltr" placeholder="lodash" bind:value={guidancePackage} />
      </label>
      <label>
        Approved alternative (optional)
        <input type="text" dir="ltr" placeholder="@acme/safe-merge" bind:value={guidanceAlternative} />
      </label>
      <label>
        Remediation steps (one per line)
        <textarea dir="auto" rows={2} placeholder="Replace unsafe call" bind:value={guidanceSteps}></textarea>
      </label>
      <div class="rq-actions">
        <button type="button" class="btn small" onclick={addGuidance}>Attach guidance</button>
      </div>
    </div>
    {#if snapshot.attachedGuidance.length > 0}
      <div class="rq-guidance-list" data-testid="rq-attached-guidance">
        {#each snapshot.attachedGuidance as match (match.guidance.guidance_id)}
          <div class="rq-guidance-card">
            <div class="rq-head">
              <span class="rq-strong">{match.guidance.title}</span>
              <Badge tone="info" label={plural(match.occurrence_count, 'occurrence')} />
            </div>
            <ol class="rq-list">
              {#each match.guidance.steps as step, sIdx (sIdx)}
                <li>{step}</li>
              {/each}
            </ol>
            {#if match.guidance.approved_alternative}
              <p class="rq-dim">Approved alternative: <code dir="ltr">{match.guidance.approved_alternative}</code></p>
            {/if}
            <p class="rq-dim">
              Matched: {match.traces.map((t) => `${t.finding_fingerprint} (${t.evidence_path} · ${t.disposition}${t.duplicate_of ? ` · dup of ${t.duplicate_of}` : ''})`).join('; ')}
            </p>
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .rq-card { display: grid; gap: var(--sp-3); padding: var(--sp-4); border: 1px solid var(--separator); border-radius: var(--radius-m); background: var(--surface); }
  .rq-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .rq-dim { margin: 0; color: var(--text-dim); line-height: 1.5; }
  .rq-strong { font-weight: 600; }
  .rq-list { margin: 0; padding-inline-start: var(--sp-6); display: grid; gap: var(--sp-2); color: var(--text-dim); }
  .rq-form-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: var(--sp-3); align-items: end; }
  .rq-guidance-list { display: grid; gap: var(--sp-3); }
  .rq-guidance-card { display: grid; gap: var(--sp-2); padding: var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); }
  label { display: grid; gap: var(--sp-1); color: var(--text-dim); min-inline-size: 0; }
  input, select, textarea { inline-size: 100%; min-inline-size: 0; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-2) var(--sp-3); font-size: var(--fs-s); }
  .rq-actions { display: flex; align-items: end; }
  .rq-divider { block-size: 1px; background: var(--separator); margin-block: var(--sp-2); }
</style>
