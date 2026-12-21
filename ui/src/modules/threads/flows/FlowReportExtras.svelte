<script lang="ts">
  // Flow Summary › Timing, Verification Retry Cost, Clarification Provenance,
  // Replay Versions, Deferrals, Minimal Repros, Superseded Plans, and
  // Sanitized Read-Only Report (OT-06.08, OT-06.16, OT-06.17, OT-06.20,
  // OT-06.21, OT-06.22, OT-06.24, OT-06.25, OT-06.31).
  import { untrack } from 'svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { compactNumber, durationLabel } from './flowModel';
  import {
    buildSanitizedCompactReport,
    computeTimeBreakdown,
    computeVerificationRetryCosts,
    hasUnredactedHomePath,
    validateDeferReason,
    type FlowInsightsReport,
  } from './flowInsights';
  import { deferFlowCheck, getFlowInsights, getSanitizedCompactReport, saveMinimalRepro } from './flowInsightsApi';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();

  let remote = $state.raw<FlowInsightsReport | null>(null);
  let loadedFor = '';
  let deferCheckId = $state('');
  let deferReason = $state('');
  let deferFollowup = $state('');
  let deferBusy = $state(false);
  let reproBusy = $state<string | null>(null);
  let compactCopyBusy = $state(false);

  $effect(() => {
    const rid = snap.run.id;
    const key = `${rid}:${snap.run.updated_at}:${(snap.checks ?? []).length}`;
    if (key === loadedFor) return;
    loadedFor = key;
    const ctrl = new AbortController();
    untrack(() => {
      void getFlowInsights(rid, ctrl.signal)
        .then((data) => {
          if (!ctrl.signal.aborted) remote = data;
        })
        .catch(() => {});
    });
    return () => ctrl.abort();
  });

  const timing = $derived(remote?.time_breakdown ?? computeTimeBreakdown(snap));
  const retryCosts = $derived(remote?.verification_retry_costs ?? computeVerificationRetryCosts(snap));
  const costlyRetries = $derived(retryCosts.filter((r) => r.retry_attempts > 0));
  const provenance = $derived(remote?.checklist_provenance ?? []);
  const deferrals = $derived(remote?.deferred_criteria ?? []);
  const repros = $derived(remote?.minimal_repros ?? []);
  const supersededPlans = $derived(remote?.superseded_plans ?? []);
  const replayVersions = $derived(remote?.replay_command_versions ?? []);
  const speedupRes = $derived(remote?.speedup_resources ?? null);
  const startupVariance = $derived(remote?.startup_variance ?? []);
  const replayExclusions = $derived(remote?.replay_exclusions ?? []);
  const branchCoverage = $derived(remote?.branch_coverage ?? []);
  const openChecks = $derived((snap.checks ?? []).filter((c) => c.status === 'pending' || c.status === 'failed' || c.status === 'needs_decision'));
  const failedChecks = $derived((snap.checks ?? []).filter((c) => c.status === 'failed' || c.evidence?.some((e) => !e.passed)));
  const canEdit = $derived(!['completed', 'failed', 'cancelled'].includes(snap.run.status));

  async function copySanitizedReport(): Promise<void> {
    compactCopyBusy = true;
    try {
      let report;
      try {
        report = await getSanitizedCompactReport(snap.run.id);
      } catch {
        report = buildSanitizedCompactReport(snap, remote?.checkpoint_revision ?? null);
      }
      // OT-06.25: Fail closed if sanitization cannot be guaranteed.
      if (!report.markdown.trim() || hasUnredactedHomePath(report.markdown)) {
        toasts.error('Report still contains local paths', 'Remove the paths from the report and try again.');
        return;
      }
      await copyWithToast(report.markdown, 'sanitized report');
    } finally {
      compactCopyBusy = false;
    }
  }

  async function submitDeferral(): Promise<void> {
    const err = validateDeferReason(deferReason);
    if (err || !deferCheckId) return;
    deferBusy = true;
    try {
      await deferFlowCheck(snap.run.id, deferCheckId, {
        reason: deferReason.trim(),
        followup_ref: deferFollowup.trim() || undefined,
      });
      toasts.success('Criterion deferred', 'Recorded owner deferral reason on the checklist.');
      deferCheckId = '';
      deferReason = '';
      deferFollowup = '';
      await threadFlows.loadRun(snap.run.id);
    } catch (e) {
      toastError('Couldn’t defer this criterion', e);
    } finally {
      deferBusy = false;
    }
  }

  async function captureRepro(checkId: string): Promise<void> {
    reproBusy = checkId;
    try {
      const bundle = await saveMinimalRepro(snap.run.id, checkId);
      toasts.success('Minimal reproduction saved', `Saved round ${bundle.round} reproduction script.`);
      const refreshed = await getFlowInsights(snap.run.id).catch(() => null);
      if (refreshed) remote = refreshed;
    } catch (e) {
      toastError('Couldn’t save minimal reproduction', e);
    } finally {
      reproBusy = null;
    }
  }
</script>

<div class="fre" data-testid="flow-report-extras">
  <section class="fre-card" data-testid="flow-time-breakdown">
    <div class="fre-head">
      <Icon name="clock" size={13} />
      <strong>Active agent vs queue time</strong>
      <Badge tone="info" label="{timing.active_pct}% active · {timing.queue_pct}% queued" />
    </div>
    <p class="fre-dim">
      Active agent work: {durationLabel(timing.active_agent_secs)} · Queue &amp; lock wait: {durationLabel(timing.queue_wait_secs)} · Wall clock: {durationLabel(timing.wall_clock_secs)}.
    </p>
  </section>

  {#if costlyRetries.length > 0}
    <section class="fre-card" data-testid="flow-retry-costs">
      <div class="fre-head">
        <Icon name="chart" size={13} />
        <strong>Verification retry cost by criterion</strong>
      </div>
      <div class="fre-scroll">
        <table class="fre-table">
          <thead>
            <tr>
              <th scope="col">Criterion</th>
              <th scope="col">Retries</th>
              <th scope="col">Est. tokens</th>
              <th scope="col">Share</th>
            </tr>
          </thead>
          <tbody>
            {#each costlyRetries as r (r.check_id)}
              <tr>
                <td dir="auto">
                  {r.check_title}
                  {#if r.shared_task_tokens}<Badge tone="neutral" label="shared" />{/if}
                </td>
                <td>{r.retry_attempts}</td>
                <td>{compactNumber(r.estimated_retry_tokens)}</td>
                <td>{r.share_of_retry_cost_pct}%</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}

  {#if speedupRes}
    <section class="fre-card" data-testid="flow-speedup-resources">
      <div class="fre-head">
        <Icon name="gauge" size={13} />
        <strong>Speedup vs resource use ({speedupRes.metric_name})</strong>
        <Badge tone={speedupRes.target_met ? 'ok' : 'warn'} label={speedupRes.target_met ? 'Target met' : 'Below target'} />
      </div>
      <p class="fre-dim">
        {#if speedupRes.speedup_ratio != null}Speedup {speedupRes.speedup_ratio}x{/if}
        {#if speedupRes.target_speedup_ratio != null} (target {speedupRes.target_speedup_ratio}x){/if}
        {#if speedupRes.ram_delta_pct != null} · RAM {speedupRes.ram_delta_pct >= 0 ? '+' : ''}{speedupRes.ram_delta_pct} pp{/if}
        {#if speedupRes.cpu_delta_pct != null} · CPU {speedupRes.cpu_delta_pct >= 0 ? '+' : ''}{speedupRes.cpu_delta_pct} pp{/if}
        {#if speedupRes.disk_delta_gb != null} · Disk {speedupRes.disk_delta_gb >= 0 ? '+' : ''}{speedupRes.disk_delta_gb} GB{/if}
      </p>
      {#if speedupRes.baseline_resources || speedupRes.after_resources}
        <p class="fre-dim">
          {#if speedupRes.baseline_resources}
            Baseline: RAM {speedupRes.baseline_resources.ram_used_pct.toFixed(0)}%, CPU {speedupRes.baseline_resources.cpu_load_pct.toFixed(0)}%, Free disk {speedupRes.baseline_resources.free_disk_gb.toFixed(1)} GB
          {/if}
          {#if speedupRes.baseline_resources && speedupRes.after_resources} → {/if}
          {#if speedupRes.after_resources}
            After: RAM {speedupRes.after_resources.ram_used_pct.toFixed(0)}%, CPU {speedupRes.after_resources.cpu_load_pct.toFixed(0)}%, Free disk {speedupRes.after_resources.free_disk_gb.toFixed(1)} GB
          {/if}
        </p>
      {/if}
      {#if speedupRes.resource_regression_warning}
        <p class="fre-warn">{speedupRes.resource_regression_warning}</p>
      {/if}
    </section>
  {/if}

  {#if startupVariance.length > 0}
    <section class="fre-card" data-testid="flow-startup-variance">
      <div class="fre-head">
        <Icon name="gauge" size={13} />
        <strong>Startup variance analysis</strong>
        {#if startupVariance.some((v) => v.dominated_by_startup_variance)}
          <Badge tone="warn" label="Cold-start dominated" />
        {:else}
          <Badge tone="ok" label="Steady" />
        {/if}
      </div>
      <ul class="fre-list">
        {#each startupVariance as sv (sv.metric_name)}
          <li>
            <strong>{sv.metric_name}:</strong> first {sv.cold_first_ms} ms vs steady median {sv.steady_median_ms} ms ({sv.startup_ratio}x, CV {sv.overall_cv_pct}% → {sv.steady_cv_pct}%).
            <span class={sv.dominated_by_startup_variance ? 'fre-warn' : 'fre-dim'}>{sv.recommendation}</span>
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  {#if replayExclusions.length > 0}
    <section class="fre-card" data-testid="flow-replay-exclusions">
      <div class="fre-head">
        <Icon name="warning" size={13} />
        <strong>Replay sample exclusion impact</strong>
        {#if replayExclusions.some((r) => r.changes_verdict)}
          <Badge tone="warn" label="Verdict changed" />
        {/if}
      </div>
      {#each replayExclusions as ex, idx (idx)}
        <p class="fre-dim">
          Excluded {ex.excluded_count} of {ex.total_samples} samples: speedup {ex.speedup_all_samples}x (all) → {ex.speedup_included_only}x (included), delta {ex.delta_speedup >= 0 ? '+' : ''}{ex.delta_speedup}x ({ex.delta_pct >= 0 ? '+' : ''}{ex.delta_pct}%).
        </p>
        {#if ex.excluded.length > 0}
          <ul class="fre-list">
            {#each ex.excluded as row (row.index)}
              <li>Sample #{row.index} ({row.baseline_ms} ms → {row.candidate_ms} ms): <span dir="auto">{row.reason}</span></li>
            {/each}
          </ul>
        {/if}
      {/each}
    </section>
  {/if}

  {#if branchCoverage.length > 0}
    <details class="fre-card" data-testid="flow-branch-coverage">
      <summary class="fre-head">
        <Icon name="branch" size={13} />
        <strong>Changed-branch coverage</strong>
        <Badge tone="info" label={plural(branchCoverage.length, 'check')} />
      </summary>
      {#each branchCoverage as bc (bc.check_id)}
        <div class="fre-plan">
          <div class="fre-head">
            <strong dir="auto">{bc.check_title}</strong>
            <Badge tone={bc.coverage.unexercised_branches === 0 ? 'ok' : 'warn'} label="{bc.coverage.exercised_branches}/{bc.coverage.total_changed_branches} ({bc.coverage.coverage_pct}%)" />
          </div>
          {#if bc.coverage.branches.length > 0}
            <ul class="fre-list">
              {#each bc.coverage.branches as br (`${br.file}:${br.line}`)}
                <li>
                  <Badge tone={br.exercised ? 'ok' : 'warn'} label={br.exercised ? 'Exercised' : 'Missed'} />
                  <code dir="ltr">{br.file}:{br.line}</code> ({br.kind}) <code dir="ltr">{br.snippet}</code>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/each}
    </details>
  {/if}

  {#if provenance.length > 0}
    <details class="fre-card" data-testid="flow-clarification-provenance">
      <summary class="fre-head">
        <Icon name="comment" size={13} />
        <strong>Clarification provenance</strong>
        <Badge tone="neutral" label={plural(provenance.length, 'trace')} />
      </summary>
      <ul class="fre-list">
        {#each provenance as p (`${p.check_id}:${p.question_id}`)}
          <li>
            <strong dir="auto">{p.check_title}</strong> ({p.change_kind}) — “{p.answer_text}”
          </li>
        {/each}
      </ul>
    </details>
  {/if}

  {#if replayVersions.length > 0}
    <details class="fre-card" data-testid="flow-replay-versions">
      <summary class="fre-head">
        <Icon name="refresh" size={13} />
        <strong>Replay command versions</strong>
        <Badge tone="info" label={plural(replayVersions.length, 'version')} />
      </summary>
      <ul class="fre-list">
        {#each replayVersions as v (`${v.check_id}:${v.version}`)}
          <li>
            <strong>v{v.version}</strong> <code dir="ltr">{v.command}</code> — {v.reason}
            {#if v.invalidated_rounds.length > 0}
              <span class="fre-warn"> (invalidated {plural(v.invalidated_rounds.length, 'round')})</span>
            {/if}
          </li>
        {/each}
      </ul>
    </details>
  {/if}

  {#if repros.length > 0 || failedChecks.length > 0}
    <details class="fre-card" data-testid="flow-minimal-repros">
      <summary class="fre-head">
        <Icon name="bug" size={13} />
        <strong>Minimal reproductions</strong>
        <Badge tone="neutral" label={plural(repros.length, 'saved')} />
      </summary>
      {#if repros.length > 0}
        <ul class="fre-list">
          {#each repros as rep (rep.id)}
            <li class="fre-row">
              <span dir="auto">{rep.check_title} (round {rep.round})</span>
              <button type="button" class="btn small ghost" onclick={() => void copyWithToast(rep.repro_script, 'repro script')}>
                <Icon name="copy" size={12} /> Copy script
              </button>
            </li>
          {/each}
        </ul>
      {/if}
      {#if failedChecks.length > 0}
        <div class="fre-actions">
          {#each failedChecks as c (c.id)}
            <button type="button" class="btn small" disabled={reproBusy === c.id} onclick={() => void captureRepro(c.id)}>
              Save repro: {c.title}
            </button>
          {/each}
        </div>
      {/if}
    </details>
  {/if}

  {#if deferrals.length > 0 || (canEdit && openChecks.length > 0)}
    <details class="fre-card" data-testid="flow-criterion-deferrals">
      <summary class="fre-head">
        <Icon name="note" size={13} />
        <strong>Deferred criteria</strong>
        {#if deferrals.length > 0}<Badge tone="neutral" label={plural(deferrals.length, 'deferred')} />{/if}
      </summary>
      {#if deferrals.length > 0}
        <ul class="fre-list">
          {#each deferrals as d (`${d.check_id}:${d.deferred_at}`)}
            <li>
              <strong dir="auto">{d.check_title}:</strong> <span dir="auto">{d.reason}</span>
              {#if d.followup_ref} <code dir="ltr">{d.followup_ref}</code>{/if}
            </li>
          {/each}
        </ul>
      {/if}
      {#if canEdit && openChecks.length > 0}
        <div class="fre-form">
          <label class="fre-label">
            <span>Defer a criterion with an explicit reason</span>
            <select class="input" bind:value={deferCheckId}>
              <option value="">Select criterion…</option>
              {#each openChecks as c (c.id)}<option value={c.id}>{c.title}</option>{/each}
            </select>
          </label>
          <input class="input" type="text" dir="auto" aria-label="Deferral reason" bind:value={deferReason} placeholder="Explicit reason for deferring" />
          <div class="fre-row">
            <input class="input fre-grow" type="text" dir="ltr" aria-label="Follow-up reference" bind:value={deferFollowup} placeholder="Follow-up ticket (optional)" />
            <button type="button" class="btn small" disabled={deferBusy || !deferCheckId || !deferReason.trim()} onclick={() => void submitDeferral()}>Defer</button>
          </div>
        </div>
      {/if}
    </details>
  {/if}

  {#if supersededPlans.length > 0}
    <details class="fre-card" data-testid="flow-superseded-plans">
      <summary class="fre-head">
        <Icon name="branch" size={13} />
        <strong>Superseded plans</strong>
        <Badge tone="neutral" label={plural(supersededPlans.length, 'revision')} />
      </summary>
      <div class="fre-plans">
        {#each supersededPlans as plan (plan.version)}
          <details class="fre-plan" data-testid="flow-superseded-plan-{plan.version}">
            <summary class="fre-head">
              <strong>v{plan.version}</strong>
              <span dir="auto">{plan.reason}</span>
              <Badge tone="neutral" label={plural(plan.tasks.length, 'task')} />
              {#if plan.revision_stamp}<code class="fre-rev" dir="ltr">{plan.revision_stamp.slice(0, 12)}</code>{/if}
            </summary>
            {#if plan.goal}<p class="fre-dim" dir="auto">Goal: {plan.goal}</p>{/if}
            {#if plan.tasks.length > 0}
              <ul class="fre-list">
                {#each plan.tasks as t (t.id)}
                  <li>
                    <strong>#{t.seq}</strong> <span dir="auto">{t.title}</span>
                    <Badge tone="neutral" label={t.status} />
                    {#if t.owned_files.length > 0}<code dir="ltr">{t.owned_files.join(', ')}</code>{/if}
                  </li>
                {/each}
              </ul>
            {/if}
            {#if plan.checklist_titles.length > 0}
              <p class="fre-dim">Checklist: {plan.checklist_titles.join(' · ')}</p>
            {/if}
          </details>
        {/each}
      </div>
    </details>
  {/if}

  <section class="fre-card" data-testid="flow-sanitized-report">
    <div class="fre-head">
      <Icon name="copy" size={13} />
      <strong>Compact read-only report</strong>
      <button type="button" class="btn small ghost fre-end" disabled={compactCopyBusy} data-testid="flow-copy-sanitized-report" onclick={() => void copySanitizedReport()}>
        <Icon name="copy" size={12} /> Copy without local usernames
      </button>
    </div>
    <p class="fre-dim">Strips local home paths, OS usernames, and local email handles before sharing.</p>
  </section>
</div>

<style>
  .fre {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .fre-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .fre-card summary {
    cursor: pointer;
    list-style: none;
  }
  .fre-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    color: var(--text);
  }
  .fre-end {
    margin-inline-start: auto;
  }
  .fre-dim {
    margin: 0;
    color: var(--text-dim);
  }
  .fre-warn {
    margin: 0;
    color: var(--warning);
  }
  .fre-list {
    margin: 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fre-scroll {
    overflow-x: auto;
  }
  .fre-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-variant-numeric: tabular-nums;
  }
  .fre-table th,
  .fre-table td {
    padding: 4px 6px;
    text-align: start;
    border-block-end: 1px solid var(--border);
  }
  .fre-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fre-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block-start: 4px;
  }
  .fre-label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--text-dim);
  }
  .fre-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .fre-grow {
    flex: 1;
    min-inline-size: 0;
  }
  .fre-plans {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .fre-plan {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .fre-rev {
    margin-inline-start: auto;
    font-family: var(--font-mono);
    color: var(--text-dim);
  }
</style>
