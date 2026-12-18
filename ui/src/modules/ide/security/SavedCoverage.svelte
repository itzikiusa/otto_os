<script lang="ts">
  import { downloadBlob } from '../../../lib/downloadBlob';
  import { plural } from '../../../lib/plural';
  import { repoDisplayName } from './securityViewModel';
  import { coverageFamily, coverageStates, omittedChecks, readCoverage, type SavedCoverage } from './savedCoverage';

  let { report, roots }: { report: string; roots: string[] } = $props();
  let file = $state<HTMLInputElement>();
  let evidence = $state.raw<SavedCoverage | null>(null);
  let omitted = $state.raw<SavedCoverage['rows']>([]);
  let error = $state('');
  let pending = $state(false);
  let gaps = $state(false);
  let page = $state(0);
  const pageSize = 25;
  const incomplete = $derived(evidence?.rows.filter(r => r.status !== 'complete') ?? []);
  const rows = $derived(gaps ? incomplete : evidence?.rows ?? []);
  const names = $derived.by(() => {
    const labels = new Map<string, number>();
    for (const root of roots) {
      const name = repoDisplayName(root);
      labels.set(name, (labels.get(name) ?? 0) + 1);
    }
    return labels;
  });

  let loadSeq = 0;
  let lastReport = '';
  $effect(() => {
    const r = report;
    if (lastReport && r !== lastReport) {
      loadSeq++;
      evidence = null;
      omitted = [];
      error = '';
      pending = false;
    }
    lastReport = r;
    return () => { loadSeq++; };
  });

  async function load() {
    if (!file || pending) return;
    const selected = file.files?.[0];
    if (!selected) return;
    file.value = '';
    const seq = ++loadSeq;
    const targetReport = report;
    error = '';
    pending = true;
    try {
      if (selected.size > 16 * 1024 * 1024) throw new Error('Choose a coverage file up to 16 MiB.');
      const next = readCoverage(await selected.text(), targetReport, roots);
      if (seq !== loadSeq || report !== targetReport) return;
      omitted = omittedChecks(evidence, next);
      evidence = next;
      gaps = false;
      page = 0;
    } catch (e) {
      if (seq === loadSeq && report === targetReport) {
        error = e instanceof Error ? e.message : 'Choose a readable coverage file.';
      }
    } finally {
      if (seq === loadSeq) pending = false;
    }
  }
  function clear() {
    evidence = null;
    omitted = [];
    error = '';
  }
  function save() {
    if (!evidence) return;
    downloadBlob(new Blob([JSON.stringify(evidence, null, 2)], { type: 'application/json' }), 'report-coverage.json');
  }
</script>

<section aria-label="Coverage by repository" data-testid="saved-coverage">
  <div class="actions">
    <strong>Coverage by repository</strong>
    {#if roots.length}
      <input hidden bind:this={file} type="file" accept=".json,application/json" onchange={load} />
      <button class="btn small" type="button" disabled={pending} onclick={() => file?.click()}>
        {pending ? 'Reading file…' : evidence ? 'Replace coverage file' : 'Open coverage JSON'}
      </button>
    {/if}
  </div>
  <div role="status" aria-atomic="true">
    {#if error}
      <p class="error">{error}{evidence ? ' The previous file is still shown.' : ''}</p>
    {/if}
    {#if evidence}
      <p>From your file · {evidence.rows.length - incomplete.length} of {evidence.rows.length} listed checks complete.
        Counts apply only to the checks in this file. Export includes repository paths.</p>
      {#if omitted.length}
        <div class="omitted" data-testid="coverage-omissions">
          <strong>This file omits {plural(omitted.length, 'check')} from the previous file for this report.</strong>
          {#each omitted.slice(0, 3) as row}
            {@const label = repoDisplayName(row.repository)}
            <div>{names.get(label) === 1 ? label : row.repository} · {row.language} · {coverageFamily(row)} · {row.producer}</div>
          {/each}
          {#if omitted.length > 3}And {omitted.length - 3} more.{/if}
        </div>
      {/if}
    {/if}
  </div>
  {#if evidence}
    <div class="actions">
      <label><input type="checkbox" bind:checked={gaps} onchange={() => page = 0} /> Incomplete in this file ({incomplete.length})</label>
      <button class="btn small" type="button" disabled={pending} onclick={save}>Export coverage JSON</button>
      <button class="btn ghost small" type="button" disabled={pending} onclick={clear}>Clear</button>
    </div>
    <ul>
      {#each rows.slice(page * pageSize, (page + 1) * pageSize) as row}
        {@const label = repoDisplayName(row.repository)}
        <li>
          <span title={row.repository}>{names.get(label) === 1 ? label : row.repository} · {row.language} · {coverageFamily(row)}<br />
            {row.producer} {row.version ?? '· version unavailable'}</span>
          <strong class:gap={row.status !== 'complete'}>
            {coverageStates[row.status]}{#if row.findings !== null}{' · '}{row.findings} {row.findings === 1 ? 'finding' : 'findings'}{/if}
          </strong>
        </li>
      {:else}
        <li>All checks listed in this file are complete. The saved report may still show gaps.</li>
      {/each}
    </ul>
    {#if rows.length > pageSize}
      <div class="actions">
        <button type="button" class="btn small" disabled={!page} onclick={() => page--}>Previous</button>
        Page {page + 1} of {Math.ceil(rows.length / pageSize)}
        <button type="button" class="btn small" disabled={(page + 1) * pageSize >= rows.length} onclick={() => page++}>Next</button>
      </div>
    {/if}
  {:else if !pending && !error}
    <p>{roots.length ? 'Per-language coverage is unrecorded. Open a companion file for this report to see which checks finished. It stays in this view.' : 'The report did not record repository paths, so a coverage file cannot be matched.'}</p>
  {/if}
</section>

<style>
  section { margin-block: var(--sp-3); font-size: var(--fs-s); overflow-wrap: anywhere; min-inline-size: 0; }
  p { margin-block: var(--sp-2); color: var(--text-dim); }
  .actions, li { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2); }
  li { justify-content: space-between; border-block-start: 1px solid var(--border); padding-block: var(--sp-2); }
  li span { min-inline-size: 0; flex: 1 1 240px; }
  ul { padding: 0; max-block-size: min(42dvh, 380px); overflow-y: auto; }
  .gap { color: var(--warning); }
  .omitted { padding: var(--sp-3); background: var(--warning-soft); color: var(--text); border-inline-start: 2px solid var(--warning); }
  .error { color: var(--danger); }
</style>
