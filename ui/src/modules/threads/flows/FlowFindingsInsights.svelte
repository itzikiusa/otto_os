<script lang="ts">
  // Flow Findings › Evidence Tiers, Root-Cause Clusters, Per-Pass Marginal Yield,
  // and Reviewer Verdict Contestation (OT-06.07, OT-06.11, OT-06.12, OT-06.13).
  import { untrack } from 'svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import {
    computePassMarginalYield,
    groupDuplicateLeadsByCause,
    partitionFindingsByEvidence,
    validateContestCounterexample,
    type FlowInsightsReport,
  } from './flowInsights';
  import { contestFlowVerdict, getFlowInsights } from './flowInsightsApi';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();

  let remote = $state.raw<FlowInsightsReport | null>(null);
  let loadedFor = '';
  let targetId = $state('');
  let counterexample = $state('');
  let expectedOutcome = $state('');
  let contestBusy = $state(false);

  $effect(() => {
    const rid = snap.run.id;
    const key = `${rid}:${snap.run.updated_at}:${snap.findings.length}`;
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

  const partition = $derived(remote?.findings_partition ?? partitionFindingsByEvidence(snap.findings));
  const clusters = $derived(remote?.cause_clusters ?? groupDuplicateLeadsByCause(snap.findings));
  const dupClusters = $derived(clusters.filter((c) => c.total_leads > 1));
  const yieldRows = $derived(remote?.pass_marginal_yield ?? computePassMarginalYield(snap.findings));
  const contestations = $derived(remote?.verdict_contestations ?? []);
  const canEdit = $derived(!['completed', 'failed', 'cancelled'].includes(snap.run.status));

  async function submitContest(): Promise<void> {
    const err = validateContestCounterexample(counterexample);
    if (err || !targetId) return;
    contestBusy = true;
    try {
      await contestFlowVerdict(snap.run.id, {
        target_kind: 'finding',
        target_id: targetId,
        counterexample: counterexample.trim(),
        expected_outcome: expectedOutcome.trim(),
      });
      toasts.success('Verdict contested', 'Finding reopened for independent verification with your counterexample.');
      targetId = '';
      counterexample = '';
      expectedOutcome = '';
      await threadFlows.loadRun(snap.run.id);
    } catch (e) {
      toastError('Couldn’t contest this verdict', e);
    } finally {
      contestBusy = false;
    }
  }
</script>

{#if snap.findings.length > 0}
  <section class="ffi" aria-label="Finding evidence and yield insights" data-testid="flow-findings-insights">
    <div class="ffi-card" data-testid="flow-evidence-tiers">
      <div class="ffi-head">
        <Icon name="search" size={13} />
        <strong>Evidence separation</strong>
        <Badge tone="ok" label="{partition.reproduced_count} independently reproduced" />
        <Badge tone="neutral" label="{partition.speculative_count} speculative" />
      </div>
      <p class="ffi-dim">
        Speculative leads stay separated from independently reproduced failures until concrete reproduction proof is confirmed.
      </p>
    </div>

    {#if dupClusters.length > 0}
      <div class="ffi-card" data-testid="flow-cause-clusters">
        <div class="ffi-head">
          <Icon name="branch" size={13} />
          <strong>Duplicate leads by underlying cause</strong>
          <Badge tone="info" label={plural(dupClusters.length, 'cluster')} />
        </div>
        <ul class="ffi-list">
          {#each dupClusters as c (c.cause_key)}
            <li>
              <strong dir="auto">{c.canonical_title}</strong>
              <span class="ffi-dim">({c.total_leads} leads across {c.lenses.join(', ')})</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if yieldRows.length > 0}
      <div class="ffi-card" data-testid="flow-pass-yield">
        <div class="ffi-head">
          <Icon name="chart" size={13} />
          <strong>Per-pass marginal yield</strong>
        </div>
        <div class="ffi-scroll">
          <table class="ffi-table">
            <thead>
              <tr>
                <th scope="col">Pass</th>
                <th scope="col">New confirmed</th>
                <th scope="col">Raw</th>
                <th scope="col">Yield</th>
              </tr>
            </thead>
            <tbody>
              {#each yieldRows as row (row.round)}
                <tr>
                  <td>#{row.round}</td>
                  <td>{row.newly_confirmed}</td>
                  <td>{row.raw_findings}</td>
                  <td>
                    {row.marginal_yield_pct}%
                    {#if row.diminishing_returns}<Badge tone="warn" label="Diminishing" />{/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </div>
    {/if}

    {#if canEdit || contestations.length > 0}
      <details class="ffi-card" data-testid="flow-contest-verdict">
        <summary class="ffi-head">
          <Icon name="warning" size={13} />
          <strong>Contest automated verdict</strong>
          {#if contestations.length > 0}<Badge tone="warn" label={plural(contestations.length, 'contested')} />{/if}
        </summary>
        {#if contestations.length > 0}
          <ul class="ffi-list">
            {#each contestations as c (c.id)}
              <li>
                <span>{c.prior_verdict} → {c.new_status}:</span>
                <span dir="auto">{c.counterexample}</span>
              </li>
            {/each}
          </ul>
        {/if}
        {#if canEdit}
          <div class="ffi-form">
            <label class="ffi-label">
              <span>Finding to contest</span>
              <select class="input" bind:value={targetId}>
                <option value="">Select finding…</option>
                {#each snap.findings as f (f.id)}<option value={f.id}>{f.title} ({f.status})</option>{/each}
              </select>
            </label>
            <input class="input" type="text" dir="auto" aria-label="Counterexample" bind:value={counterexample} placeholder="Concrete counterexample proving the verdict wrong" />
            <div class="ffi-row">
              <input class="input ffi-grow" type="text" dir="auto" aria-label="Expected outcome" bind:value={expectedOutcome} placeholder="Expected outcome (optional)" />
              <button type="button" class="btn small" disabled={contestBusy || !targetId || !counterexample.trim()} onclick={() => void submitContest()}>Contest</button>
            </div>
          </div>
        {/if}
      </details>
    {/if}
  </section>
{/if}

<style>
  .ffi {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-block-end: 10px;
  }
  .ffi-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .ffi-card summary {
    cursor: pointer;
    list-style: none;
  }
  .ffi-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    color: var(--text);
  }
  .ffi-dim {
    margin: 0;
    color: var(--text-dim);
  }
  .ffi-list {
    margin: 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ffi-scroll {
    overflow-x: auto;
  }
  .ffi-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-variant-numeric: tabular-nums;
  }
  .ffi-table th,
  .ffi-table td {
    padding: 4px 6px;
    text-align: start;
    border-block-end: 1px solid var(--border);
  }
  .ffi-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block-start: 4px;
  }
  .ffi-label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--text-dim);
  }
  .ffi-row {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .ffi-grow {
    flex: 1;
    min-inline-size: 0;
  }
</style>
