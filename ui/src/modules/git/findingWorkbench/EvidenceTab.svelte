<script lang="ts">
  import type { Finding } from '../../../lib/api/types';
  import { api } from '../../../lib/api/client';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import {
    annotateUnsafeFix,
    attachMinimalRegressionTest,
    buildEvidenceBundle,
    compareCompetingFixes,
    createCandidateFixResult,
    createRegressionExample,
    createRejectedAlternative,
    failuresForAttemptedFix,
    linkVerificationFailure,
    markFindingVerifiedWithBehavior,
    type UnsafeFixHazard,
  } from '../reviewFixEvidence';
  import type { AnchoredFindingRecord } from '../reviewFindingsModel';
  import type { selectedEvidence, WorkbenchMeta } from './evidence';

  interface Props {
    active: boolean;
    selectedFindingId: string;
    evidence: ReturnType<typeof selectedEvidence>;
    findings: readonly Finding[];
    anchoredFindings: readonly AnchoredFindingRecord[];
    reviewedRevision: string;
    reviewedBaseRevision: string | null;
    meta: WorkbenchMeta;
    persistMeta: (next: WorkbenchMeta) => void;
    readOnly: boolean;
    onfindingupdated?: (f: Finding) => void;
  }

  let {
    active, selectedFindingId = $bindable(), evidence, findings, anchoredFindings,
    reviewedRevision, reviewedBaseRevision, meta, persistMeta, readOnly, onfindingupdated,
  }: Props = $props();

  // --- Evidence annotations (OT-15.04, OT-15.07, OT-15.08, OT-15.09, OT-15.10, OT-15.23) ---
  const {
    activeFinding, activeUnsafeAnnotations, activeRegressionTests, activeRejectedAlternatives,
    activeVerificationAttempts, activeBeforeAfter,
  } = $derived(evidence);
  const activeFindingAnchorRef = $derived(
    activeFinding
      ? `${activeFinding.path}:${activeFinding.line} (${activeFinding.side} @ ${activeFinding.revision.slice(0, 12)})`
      : '',
  );

  // OT-15.04: Competing fixes comparison on one regression example
  let exampleCmd = $state('');
  let exampleFixture = $state('');
  let exampleExpected = $state('');
  let candLabel = $state('');
  let candAuthor = $state('');
  let candRev = $state('');
  let candPassed = $state(true);
  let candObserved = $state('');
  let candLines = $state('4');

  const activeExample = $derived(
    activeFinding ? (meta.fixExamples?.[activeFinding.id] ?? null) : null,
  );
  const activeCandidates = $derived(
    activeFinding ? (meta.fixCandidates?.[activeFinding.id] ?? []) : [],
  );
  const activeFixComparison = $derived.by(() => {
    if (!activeExample || activeCandidates.length < 2) return null;
    try {
      return compareCompetingFixes(activeExample, activeCandidates);
    } catch {
      return null;
    }
  });

  function saveRegressionExample(): void {
    if (!activeFinding || !exampleCmd.trim() || !exampleExpected.trim() || readOnly) return;
    const ex = createRegressionExample({
      example_id: `ex-${activeFinding.id}`,
      finding_id: activeFinding.id,
      command: exampleCmd.trim(),
      input_fixture: exampleFixture.trim() || `${activeFinding.path}:${activeFinding.line}`,
      expected_behavior: exampleExpected.trim(),
    });
    persistMeta({
      ...meta,
      fixExamples: { ...(meta.fixExamples ?? {}), [activeFinding.id]: ex },
    });
    exampleCmd = '';
    exampleFixture = '';
    exampleExpected = '';
  }

  function addFixCandidate(): void {
    if (!activeFinding || !activeExample || !candLabel.trim() || readOnly) return;
    const cur = meta.fixCandidates?.[activeFinding.id] ?? [];
    const linesNum = Number.parseInt(candLines, 10);
    const cand = createCandidateFixResult({
      fix_id: `fix-${cur.length + 1}`,
      label: candLabel.trim(),
      author: candAuthor.trim() || 'agent',
      target_revision: candRev.trim() || reviewedRevision,
      example_id: activeExample.example_id,
      passed: candPassed,
      exit_code: candPassed ? 0 : 1,
      observed_behavior: candObserved.trim() || (candPassed ? activeExample.expected_behavior : 'failed'),
      duration_ms: 100,
      lines_changed: Number.isFinite(linesNum) && linesNum > 0 ? linesNum : 1,
      regressions_introduced: candPassed ? 0 : 1,
    });
    persistMeta({
      ...meta,
      fixCandidates: {
        ...(meta.fixCandidates ?? {}),
        [activeFinding.id]: [...cur, cand],
      },
    });
    candLabel = '';
    candObserved = '';
  }

  // OT-15.07: Unsafe fix annotation
  let unsafeRationale = $state('');
  let unsafeHazard: UnsafeFixHazard = $state('data_loss');

  function submitUnsafeAnnotation(): void {
    if (!activeFinding || !unsafeRationale.trim() || readOnly) return;
    const ann = annotateUnsafeFix(activeFinding, {
      suggested_fix_id: `suggested-${activeFinding.id}`,
      hazard: unsafeHazard,
      rationale: unsafeRationale,
      annotated_by: 'maintainer',
      annotated_at: new Date().toISOString(),
    });
    persistMeta({
      ...meta,
      unsafeAnnotations: [...(meta.unsafeAnnotations ?? []), ann],
    });
    unsafeRationale = '';
    toasts.success('Unsafe fix annotated', 'Rationale saved and one-click auto-apply blocked.');
  }

  // OT-15.08: Persist real linked regression test onto the finding via server endpoint
  let regTestFile = $state('');
  let regTestName = $state('');
  let regTestCmd = $state('');
  let linkingTest = $state(false);

  async function submitRegressionTest(): Promise<void> {
    if (!activeFinding || !regTestFile.trim() || !regTestName.trim() || !regTestCmd.trim() || readOnly || linkingTest) {
      return;
    }
    linkingTest = true;
    try {
      const { finding: updatedAnchored, test } = attachMinimalRegressionTest(activeFinding, {
        name: regTestName,
        file_path: regTestFile,
        command: regTestCmd,
        snippet: `// Regression test ${regTestName.trim()} in ${regTestFile.trim()}`,
        attached_by: 'maintainer',
        attached_at: new Date().toISOString(),
      });
      const linkedRef = updatedAnchored.linked_test ?? `${test.file_path}::${test.name}`;
      const serverFinding = await api.post<Finding>(
        `/findings/${encodeURIComponent(activeFinding.id)}/link-test`,
        {
          linked_test: linkedRef,
          command: test.command,
          snippet: test.snippet,
          fails_on_revision: test.fails_on_revision,
        },
      );
      persistMeta({
        ...meta,
        regressionTests: [...(meta.regressionTests ?? []), test],
      });
      onfindingupdated?.(serverFinding);
      regTestFile = '';
      regTestName = '';
      regTestCmd = '';
      toasts.success('Regression test linked', linkedRef);
    } catch (e) {
      toastError('Couldn’t persist linked regression test', e);
    } finally {
      linkingTest = false;
    }
  }

  // OT-15.09 & OT-15.10: Manual verification failure & before/after capture
  let failCommitSha = $state('');
  let failOutput = $state('');
  let beforeRevInput = $state('');
  let beforeBehaviorInput = $state('');
  let afterRevInput = $state('');
  let afterBehaviorInput = $state('');

  function recordManualVerificationFailure(): void {
    if (!activeFinding || !failCommitSha.trim() || !failOutput.trim() || readOnly) return;
    const attempt = linkVerificationFailure(activeFinding, {
      attempted_fix_id: `commit-${failCommitSha.trim().slice(0, 12)}`,
      attempted_commit_sha: failCommitSha.trim(),
      test_command: activeFinding.linked_test || 'verify',
      exit_code: 1,
      failure_output: failOutput.trim(),
      recorded_at: new Date().toISOString(),
    });
    persistMeta({
      ...meta,
      manualVerificationAttempts: [...(meta.manualVerificationAttempts ?? []), attempt],
    });
    failCommitSha = '';
    failOutput = '';
  }

  function recordBeforeAfterBehavior(): void {
    if (
      !activeFinding ||
      !beforeBehaviorInput.trim() ||
      !afterBehaviorInput.trim() ||
      readOnly
    ) {
      return;
    }
    try {
      const outcome = markFindingVerifiedWithBehavior(activeFinding, {
        before_revision: beforeRevInput.trim() || reviewedBaseRevision || reviewedRevision,
        before_behavior: beforeBehaviorInput.trim(),
        before_exit_code: 1,
        after_revision: afterRevInput.trim() || activeFinding.linked_commit || reviewedRevision,
        after_behavior: afterBehaviorInput.trim(),
        after_exit_code: 0,
        verified_by: 'maintainer',
        verified_at: new Date().toISOString(),
      });
      persistMeta({
        ...meta,
        beforeAfterByFinding: {
          ...(meta.beforeAfterByFinding ?? {}),
          [activeFinding.id]: outcome.before_after,
        },
      });
      beforeBehaviorInput = '';
      afterBehaviorInput = '';
      toasts.success('Before/after proof recorded');
    } catch (e) {
      toastError('Invalid before/after behavior', e);
    }
  }

  // OT-15.23: Finding-scoped rejected alternatives + full evidence bundle export
  let rejectedHypothesis = $state('');
  let rejectedReason = $state('');

  function submitRejectedAlternative(): void {
    if (!activeFinding || !rejectedHypothesis.trim() || !rejectedReason.trim() || readOnly) return;
    const alt = createRejectedAlternative({
      finding_id: activeFinding.id,
      anchor_ref: activeFindingAnchorRef,
      hypothesis: rejectedHypothesis,
      rejection_reason: rejectedReason,
      disproving_evidence: activeFindingAnchorRef,
      evaluated_by: 'maintainer',
      evaluated_at: new Date().toISOString(),
    });
    persistMeta({
      ...meta,
      rejectedAlternatives: [...(meta.rejectedAlternatives ?? []), alt],
    });
    rejectedHypothesis = '';
    rejectedReason = '';
    toasts.success('Alternative recorded', `Linked to ${activeFindingAnchorRef}`);
  }

  const activeEvidenceBundle = $derived.by(() => {
    if (!activeFinding) return null;
    const apiFinding = findings.find((f) => f.id === activeFinding.id);
    const primary = [apiFinding?.evidence, apiFinding?.agent_reasoning_summary]
      .filter((s): s is string => Boolean(s && s.trim()));
    return buildEvidenceBundle({
      finding: activeFinding,
      primary_evidence: primary,
      rejected_alternatives: activeRejectedAlternatives,
      regression_tests: activeRegressionTests,
      unsafe_fix_annotations: activeUnsafeAnnotations,
      verification_attempts: activeVerificationAttempts,
      before_after: activeBeforeAfter,
      fix_comparison: activeFixComparison,
    });
  });

</script>

{#if active}
  <div class="wb-body" role="tabpanel" id="finding-wb-panel-evidence" aria-labelledby="finding-wb-tab-evidence">
    {#if anchoredFindings.length > 0}
      <div class="wb-row-head">
        <select class="input wb-select" aria-label="Select finding for evidence annotation" bind:value={selectedFindingId}>
          {#each anchoredFindings as f (f.id)}
            <option value={f.id}>{f.path}:{f.line} ({f.side}) — {f.title}</option>
          {/each}
        </select>
        {#if activeFindingAnchorRef}
          <span class="mono wb-dim">{activeFindingAnchorRef}</span>
        {/if}
        {#if activeEvidenceBundle}
          <button
            class="btn small ghost"
            onclick={() =>
              void copyWithToast(
                JSON.stringify(activeEvidenceBundle, null, 2),
                'Finding evidence bundle',
              )}
          >
            <Icon name="copy" size={12} /> Copy evidence bundle
          </button>
        {/if}
      </div>
    {/if}

    <!-- OT-15.07: Unsafe fix rationale & readback -->
    <div class="wb-row">
      <strong class="wb-title">Unsafe suggested-fix annotations (blocks auto-apply)</strong>
      {#if activeUnsafeAnnotations.length > 0}
        {#each activeUnsafeAnnotations as ann (ann.annotation_id)}
          <div class="wb-warn-line">
            <Badge tone="bad" label={ann.hazard} />
            <span>{ann.rationale}</span>
            <span class="wb-dim">({ann.annotated_by} · auto-apply blocked)</span>
          </div>
        {/each}
      {/if}
      <div class="wb-form">
        <select class="input wb-select" aria-label="Unsafe fix hazard category" bind:value={unsafeHazard}>
          <option value="data_loss">Data loss</option>
          <option value="security_regression">Security regression</option>
          <option value="race_condition">Race condition</option>
          <option value="breaking_api">Breaking API</option>
          <option value="partial_fix">Partial fix</option>
          <option value="other">Other</option>
        </select>
        <input
          class="input wb-field"
          type="text"
          dir="auto"
          aria-label="Why suggested fix is unsafe"
          placeholder="Why is the suggested fix unsafe?"
          bind:value={unsafeRationale}
        />
        <button class="btn small" disabled={readOnly || !activeFinding || !unsafeRationale.trim()} onclick={submitUnsafeAnnotation}>
          Annotate unsafe fix
        </button>
      </div>
    </div>

    <!-- OT-15.08: Real persisted regression test linkage -->
    <div class="wb-row">
      <strong class="wb-title">
        Linked regression test {#if activeFinding?.linked_test}<code class="wb-chip">{activeFinding.linked_test}</code>{/if}
      </strong>
      {#if activeRegressionTests.length > 0}
        {#each activeRegressionTests as rt (rt.test_id)}
          <div class="wb-meta">
            <span class="mono">{rt.file_path}::{rt.name}</span>
            <span><code>{rt.command}</code></span>
          </div>
        {/each}
      {/if}
      <div class="wb-form">
        <input class="input wb-field" type="text" dir="ltr" aria-label="Regression test file path" placeholder="Test file (e.g. pkg/auth/regression_test.go)" bind:value={regTestFile} />
        <input class="input wb-field" type="text" dir="ltr" aria-label="Minimal regression test name" placeholder="Test name (e.g. TestGuard)" bind:value={regTestName} />
        <input class="input wb-field" type="text" dir="ltr" aria-label="Minimal regression test command" placeholder="Command (e.g. go test ./pkg/auth -run TestGuard)" bind:value={regTestCmd} />
        <button
          class="btn small"
          disabled={readOnly || linkingTest || !activeFinding || !regTestFile.trim() || !regTestName.trim() || !regTestCmd.trim()}
          onclick={() => void submitRegressionTest()}
        >
          {linkingTest ? 'Linking…' : 'Attach & persist test'}
        </button>
      </div>
    </div>

    <!-- OT-15.04: Competing candidate fixes on one regression example -->
    <div class="wb-row">
      <strong class="wb-title">Compare competing fixes on one regression example</strong>
      {#if activeExample}
        <div class="wb-meta">
          <span>Example: <code>{activeExample.command}</code></span>
          <span>Expected: {activeExample.expected_behavior}</span>
        </div>
      {:else if !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="ltr" aria-label="Regression example command" placeholder="Command (e.g. cargo test auth_expiry)" bind:value={exampleCmd} />
          <input class="input wb-field" type="text" dir="ltr" aria-label="Regression example fixture" placeholder="Fixture input" bind:value={exampleFixture} />
          <input class="input wb-field" type="text" dir="auto" aria-label="Expected behavior" placeholder="Expected behavior" bind:value={exampleExpected} />
          <button class="btn small" disabled={!activeFinding || !exampleCmd.trim() || !exampleExpected.trim()} onclick={saveRegressionExample}>
            Set example
          </button>
        </div>
      {/if}
      {#if activeExample && !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="auto" aria-label="Candidate fix label" placeholder="Candidate fix label" bind:value={candLabel} />
          <input class="input wb-field" type="text" dir="ltr" aria-label="Candidate revision" placeholder="Commit/rev" bind:value={candRev} />
          <select class="input wb-select" aria-label="Candidate outcome" onchange={(e) => (candPassed = (e.currentTarget as HTMLSelectElement).value === 'pass')}>
            <option value="pass">Passed (exit 0)</option>
            <option value="fail">Failed (exit 1)</option>
          </select>
          <input class="input wb-num" type="number" min="1" aria-label="Lines changed" bind:value={candLines} />
          <input class="input wb-field" type="text" dir="auto" aria-label="Observed behavior" placeholder="Observed output" bind:value={candObserved} />
          <button class="btn small" disabled={!candLabel.trim()} onclick={addFixCandidate}>Add candidate</button>
        </div>
      {/if}
      {#if activeFixComparison}
        <div class="wb-meta">
          <Badge tone={activeFixComparison.recommended_fix_id ? 'ok' : 'bad'} label={activeFixComparison.summary} />
        </div>
        {#each activeFixComparison.ranked_candidates as c (c.fix_id)}
          <div class="wb-meta">
            <strong>{c.label}</strong>
            <span class="mono">{c.target_revision.slice(0, 10)}</span>
            <Badge tone={c.fix_id === activeFixComparison.recommended_fix_id ? 'ok' : c.passed ? 'info' : 'bad'} label={c.passed ? `pass (${c.lines_changed} lines)` : `exit ${c.exit_code}`} />
            <span>{c.observed_behavior}</span>
          </div>
        {/each}
      {:else if activeCandidates.length === 1}
        <p class="wb-dim">1 candidate recorded ({activeCandidates[0].label}) — add a second candidate to rank.</p>
      {/if}
    </div>

    <!-- OT-15.09 & OT-15.10: Verification failures by commit & before/after behavior -->
    <div class="wb-row">
      <strong class="wb-title">Verification attempts & before/after behavior</strong>
      {#if activeBeforeAfter}
        <div class="wb-meta">
          <Badge tone="ok" label="Verified before → after" />
          <span>Before (<code>{activeBeforeAfter.before_revision.slice(0, 10)}</code>, exit {activeBeforeAfter.before_exit_code}): {activeBeforeAfter.before_behavior}</span>
          <span>→ After (<code>{activeBeforeAfter.after_revision.slice(0, 10)}</code>, exit {activeBeforeAfter.after_exit_code}): {activeBeforeAfter.after_behavior}</span>
        </div>
      {/if}
      {#if activeVerificationAttempts.length > 0}
        {#each activeVerificationAttempts as att (att.attempt_id)}
          {@const count = failuresForAttemptedFix(activeVerificationAttempts, att.attempted_fix_id).length}
          <div class="wb-meta">
            <Badge tone="bad" label={`Failed (${count})`} />
            <span class="mono">{att.attempted_commit_sha.slice(0, 10)}</span>
            <span>{att.failure_excerpt}</span>
          </div>
        {/each}
      {/if}
      {#if !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="ltr" aria-label="Failed fix commit SHA" placeholder="Failed fix commit SHA" bind:value={failCommitSha} />
          <input class="input wb-field" type="text" dir="auto" aria-label="Failure reason" placeholder="Failure output excerpt" bind:value={failOutput} />
          <button class="btn small ghost" disabled={!activeFinding || !failCommitSha.trim() || !failOutput.trim()} onclick={recordManualVerificationFailure}>
            Link failure
          </button>
        </div>
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="auto" aria-label="Before fix failing behavior" placeholder="Before behavior (failing)" bind:value={beforeBehaviorInput} />
          <input class="input wb-field" type="text" dir="auto" aria-label="After fix passing behavior" placeholder="After behavior (passing)" bind:value={afterBehaviorInput} />
          <button class="btn small ghost" disabled={!activeFinding || !beforeBehaviorInput.trim() || !afterBehaviorInput.trim()} onclick={recordBeforeAfterBehavior}>
            Record before/after
          </button>
        </div>
      {/if}
    </div>

    <!-- OT-15.23: Finding-scoped rejected alternative explanations -->
    <div class="wb-row">
      <strong class="wb-title">Rejected alternative explanations ({activeRejectedAlternatives.length} for selected finding)</strong>
      {#if activeRejectedAlternatives.length > 0}
        {#each activeRejectedAlternatives as alt (alt.alternative_id)}
          <div class="wb-meta">
            <strong>{alt.hypothesis}</strong>
            <span>Rejected: {alt.rejection_reason}</span>
            {#if alt.anchor_ref}<code class="wb-chip">{alt.anchor_ref}</code>{/if}
          </div>
        {/each}
      {/if}
      <div class="wb-form">
        <input class="input wb-field" type="text" dir="auto" aria-label="Rejected alternative hypothesis" placeholder="Rejected hypothesis" bind:value={rejectedHypothesis} />
        <input class="input wb-field" type="text" dir="auto" aria-label="Reason alternative was rejected" placeholder="Why rejected" bind:value={rejectedReason} />
        <button class="btn small" disabled={readOnly || !activeFinding || !rejectedHypothesis.trim() || !rejectedReason.trim()} onclick={submitRejectedAlternative}>
          Record alternative
        </button>
      </div>
    </div>
  </div>
{/if}
