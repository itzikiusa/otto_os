<script lang="ts">
  // Flow Monitor › Review & findings: every reviewer / skeptic / fixer agent's
  // live state (lens, status incl. waiting for the heavy lock or stalled,
  // activity, active vs lock-wait time), then the findings — filter by
  // severity, lens and status; open one for its claim, evidence and verdict.
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { FINDING_STATUS, SEVERITY, agentMeta, durationLabel, findingMeta, severityMeta } from './flowModel';
  import { harnessLabel, modelLabel } from './flowProviders';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const REVIEW_ROLES = new Set(['task_reviewer', 'lens_reviewer', 'skeptic', 'fixer', 'plan_reviewer']);
  const SEV_ORDER: Record<string, number> = { blocker: 0, major: 1, minor: 2, note: 3 };

  let sev = $state('');
  let lens = $state('');
  let status = $state('');
  const agents = $derived(snap.agents.filter((a) => REVIEW_ROLES.has(a.role)));
  const lenses = $derived([...new Set(snap.findings.map((f) => f.lens))].sort());
  const byId = $derived(new Map(snap.findings.map((f) => [f.id, f])));
  const count = (key: 'severity' | 'status', v: string): number => snap.findings.filter((f) => f[key] === v).length;
  const findings = $derived(
    snap.findings
      .filter((f) => (!sev || f.severity === sev) && (!lens || f.lens === lens) && (!status || f.status === status))
      .sort((a, b) => (SEV_ORDER[a.severity] ?? 9) - (SEV_ORDER[b.severity] ?? 9) || b.round - a.round),
  );
</script>

{#if agents.length > 0}
  <ul class="ffv-agents" aria-label="Review agents" data-testid="flow-review-agents">
    {#each agents as a (a.id)}
      <li class="ffv-agent">
        <div class="ffv-row">
          <strong class="ellipsis">{a.label}</strong>
          <FlowBadge meta={agentMeta(a.status)} testid="flow-agent-status-{a.id}" />
        </div>
        <div class="ffv-meta">
          <span>{harnessLabel(a.provider)}{a.model ? ` · ${modelLabel(a.provider, a.model)}` : ''}</span>
          {#if a.lens}<span>{a.lens}</span>{/if}
          <span title="Active time vs heavy-lock wait">{durationLabel(a.active_secs)} active{a.lock_wait_secs || a.status === 'waiting_lock' ? ` · ${durationLabel(a.lock_wait_secs)} lock wait` : ''}</span>
        </div>
        {#if a.activity}<p class="ffv-act ellipsis" title={a.activity}>{a.activity}</p>{/if}
      </li>
    {/each}
  </ul>
{/if}

{#if snap.findings.length === 0}
  <EmptyState icon="search" title="No findings yet" body="Reviewers post findings here; a skeptic verifies each before anything is fixed." />
{:else}
  <div class="ffv-filters">
    <select class="input" aria-label="Severity" bind:value={sev} data-testid="flow-findings-severity">
      <option value="">All severities</option>
      {#each Object.entries(SEVERITY) as [k, m] (k)}<option value={k}>{m.label} ({count('severity', k)})</option>{/each}
    </select>
    <select class="input" aria-label="Lens" bind:value={lens}>
      <option value="">All lenses</option>
      {#each lenses as l (l)}<option value={l}>{l}</option>{/each}
    </select>
    <select class="input" aria-label="Status" bind:value={status} data-testid="flow-findings-status">
      <option value="">All statuses</option>
      {#each Object.entries(FINDING_STATUS) as [k, m] (k)}<option value={k}>{m.label} ({count('status', k)})</option>{/each}
    </select>
  </div>
  <ul class="ffv" data-testid="flow-findings">
    {#each findings as f (f.id)}
      <li data-testid="flow-finding-{f.id}" data-status={f.status}>
        <details class="ffv-item">
          <summary>
            <FlowBadge meta={severityMeta(f.severity)} />
            <span class="ffv-title" dir="auto">{f.title}</span>
            <FlowBadge meta={findingMeta(f.status)} testid="flow-finding-status-{f.id}" />
          </summary>
          <div class="ffv-body">
            <p class="ffv-meta">
              <span>{f.lens}</span><span>round {f.round}</span>
              {#if f.file_path}<code>{f.file_path}{f.line_start ? `:${f.line_start}` : ''}</code>{/if}
              {#if f.duplicate_of}<span>duplicate of “{byId.get(f.duplicate_of)?.title ?? f.duplicate_of}”</span>{/if}
            </p>
            <p dir="auto"><strong>Claim</strong> {f.claim}</p>
            {#if f.evidence}<p dir="auto"><strong>Evidence</strong> {f.evidence}</p>{/if}
            {#if f.verifier_note}<p dir="auto"><strong>Verifier</strong> {f.verifier_note}</p>{/if}
          </div>
        </details>
      </li>
    {:else}
      <li class="ffv-none">No findings match these filters.</li>
    {/each}
  </ul>
{/if}

<style>
  .ffv-agents {
    list-style: none;
    margin: 0 0 12px;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 6px;
  }
  .ffv-agent {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .ffv-row {
    display: flex;
    align-items: center;
    gap: 6px;
    justify-content: space-between;
    min-inline-size: 0;
  }
  .ffv-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ffv-act {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .ffv-filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-end: 8px;
  }
  .ffv {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ffv-item {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ffv-item summary {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    cursor: pointer;
    font-size: var(--fs-s);
  }
  li[data-status='refuted'] .ffv-title,
  li[data-status='deduped'] .ffv-title {
    color: var(--text-dim);
  }
  .ffv-title {
    flex: 1;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ffv-body {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 0 10px 8px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .ffv-body p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .ffv-body code {
    font-family: var(--font-mono);
  }
  .ffv-none {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
