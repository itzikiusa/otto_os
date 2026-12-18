<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const SharedLimits = lazyComponent(() => import('./SharedReviewLimits.svelte'));
</script>

<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { api } from '../../../lib/api/client';
  import type { SecurityReviewStatus, SecurityScanSummary } from '../../../lib/api/types';
  import Modal from '../../../lib/components/Modal.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { downloadJson } from '../../../lib/components/exporters';
  import { loadErrorText } from '../../../lib/loadError';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { blankLimits, completeness, decidePolicy, limits } from './previewPolicy';
  import { savedReviewCounts } from './savedReviewCounts';
  import { projectSecurityPath } from './projectSecurityData';

  let { projectId, scanId, reports, onclose }: {
    projectId: string;
    scanId: string;
    reports: SecurityScanSummary[];
    onclose: () => void;
  } = $props();
  const earlier = $derived.by(() => {
    const i = reports.findIndex(item => item.id === scanId);
    return i < 0 ? [] : reports.slice(i + 1);
  });
  let previous = $state('');
  let showIds = $state(false);
  let attempt = $state(0);
  let loading = $state(true);
  let error = $state('');
  let data = $state.raw<SecurityReviewStatus[]>([]);
  let reference = $state(blankLimits());
  let proposed = $state(blankLimits());
  let sharedOpen = $state(false);
  let saving = $state(false);
  let selection = $state('');
  const context = $derived(JSON.stringify([auth.me?.id, projectId, scanId]));
  const inputs = $derived([reference, proposed]);
  const results = $derived(data.length ? inputs.map(input => decidePolicy(input, data[0], data[1])) : []);
  const titles = ['Reference', 'Proposed'];

  // Keep the draft across retries and earlier-report changes, but never
  // offer another person's or another project's limits for submission.
  $effect.pre(() => {
    void context;
    previous = '';
    reference = blankLimits();
    proposed = blankLimits();
    sharedOpen = false;
    saving = false;
    selection = '';
  });

  $effect(() => {
    void context;
    void attempt;
    const stop = new AbortController();
    const ids = previous ? [scanId, previous] : [scanId];
    showIds = false;
    loading = true;
    error = '';
    data = [];
    void Promise.all(ids.map(id => api.get<SecurityReviewStatus>(
      projectSecurityPath(projectId) + '/scans/' + encodeURIComponent(id) + '/review-status', stop.signal,
    ))).then(rows => {
      if (stop.signal.aborted) return;
      for (const [index, row] of rows.entries()) {
        const issue = completeness(row);
        if (issue) {
          error = index
            ? `Earlier report. ${issue} Choose None to view the current report on its own.`
            : `Current report. ${issue}`;
          return;
        }
      }
      data = rows;
    }).catch(e => { if (!stop.signal.aborted) error = loadErrorText(e); })
      .finally(() => { if (!stop.signal.aborted) loading = false; });
    return () => stop.abort();
  });
</script>

<Modal title="Compare CI policies" width={660} {onclose} dismissable={!saving}>
  <div class="policy">
    <p>Enter limits for the same saved report. Blank fields have no limit. This preview ignores display filters and leaves your build settings unchanged.</p>
    <label>Earlier report for comparison
      <select bind:value={previous} disabled={saving}>
        <option value="">None</option>
        {#each earlier as item (item.id)}
          <option value={item.id}>{Number.isFinite(Date.parse(item.created_at)) ? formatDateTime(item.created_at) : 'Date unavailable'} · {item.id.slice(-8)}</option>
        {/each}
      </select>
    </label>
    <LoadState what="review totals" {loading} {error} empty={!data.length} variant="compact" onretry={() => attempt++}>
      {#if data.length}
        <strong>{data[0].total} total · {data[0].open} open · {data[0].in_progress} in progress · {data[0].not_relevant} not relevant</strong>
        {#if auth.can('mcp', 'view')}
          <details data-testid="mcp-saved-counts" ontoggle={e => { if (!e.currentTarget.open) showIds = false; }}>
            <summary>Compare these counts with MCP</summary>
            <p>This local preview uses the current report without contacting MCP.
              {data[0].false_positives === undefined ? 'The report omits the false positive count.' : 'False positives are included in Not relevant.'}</p>
            <pre dir="ltr">{JSON.stringify(savedReviewCounts(data[0]), null, 2)}</pre>
            <p>In your MCP client, call <code>otto.security_review_status</code> with this report’s IDs. The tool returns counts only. Check availability in MCP → Tools → Otto tools. Workspace-pinned connections cannot use this tool.</p>
            <button type="button" class="btn small report-ids" aria-expanded={showIds} onclick={() => showIds = !showIds}>
              {showIds ? 'Hide report IDs' : 'Show report IDs'}
            </button>
            {#if showIds}
              <code class="ids" dir="ltr">{JSON.stringify({ project_id: projectId, scan_id: scanId }, null, 2)}</code>
            {/if}
          </details>
        {/if}
        <div class="columns">
          {#each titles as title, i}
            {@const result = results[i]}
            <fieldset disabled={saving}>
              <legend>{title} · v1</legend>
              {#each limits as field}
                <label>{field.label}
                  <input type="text" dir="ltr" inputmode="numeric" placeholder="No limit" autocomplete="off" bind:value={inputs[i][field.key]} />
                </label>
              {/each}
              <div role="status">
                <strong>{result.status}</strong>
                {#if result.reason}<p>{result.reason}</p>{/if}
                {#each result.checks as check}
                  <p class:failed={!check.passed}>{check.label} · {check.actual} {check.passed ? '≤' : '>'} {check.limit}</p>
                {/each}
              </div>
            </fieldset>
          {/each}
        </div>
        <p>Increase measures the net change in open work. It cannot identify individual new items. Check that both reports cover the same repositories.</p>
        <button type="button" class="btn" disabled={!results[1]?.policy}
          onclick={() => downloadJson(results[1].policy, 'review-policy.json')}>Export proposed policy</button>
        <details data-testid="shared-limits" bind:open={sharedOpen}>
          <summary aria-disabled={saving} onclick={e => { if (saving) e.preventDefault(); }}>Shared limits</summary>
          {#if sharedOpen || saving}
            {#key context}
              <LazyMount lazy={SharedLimits} what="shared limits" variant="compact"
                props={{ projectId, data, proposal: results[1], selection, choose: (value: string) => selection = value,
                  onsaving: (value: boolean) => saving = value }} />
            {/key}
          {/if}
        </details>
      {/if}
    </LoadState>
  </div>
</Modal>

<style>
  .policy, fieldset, label { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-2); }
  .policy { font-size: var(--fs-s); overflow-wrap: anywhere; gap: var(--sp-3); }
  summary { cursor: pointer; padding: var(--sp-1); border-radius: var(--radius-s); }
  @media (pointer: coarse) { summary, .policy button.report-ids { min-block-size: 44px; } }
  details p, pre { margin-block: var(--sp-2) 0; }
  pre, .ids { display: block; white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; padding: var(--sp-2); background: var(--surface-2); border-radius: var(--radius-s); }
  details button, .ids { margin-block-start: var(--sp-2); }
  input::placeholder { color: var(--text-dim); opacity: 1; }
  .columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 230px), 1fr)); gap: var(--sp-3); }
  fieldset { min-inline-size: 0; align-content: start; padding: var(--sp-3); border: 1px solid var(--separator); border-radius: var(--radius-m); margin: 0; }
  legend { font-weight: 600; }
  select, input { inline-size: 100%; min-inline-size: 0; }
  p { margin: 0; color: var(--text-dim); line-height: 1.5; }
  .failed { color: var(--danger); }
  button { justify-self: start; }
</style>
