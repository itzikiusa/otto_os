<script lang="ts">
  import { onDestroy } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { rawRequest } from '../../../lib/api/client';
  import { announceShown } from '../../../lib/announce.svelte';
  import type { ReportComparison, ReportReference, ReportSide, AmbiguityReason } from './compareReports.mjs';
  import type { Compared } from './compareReports.worker';
  import type { SarifReleaseComparison } from './releaseComparison';
  import type { SeverityDivergenceExplanation } from './reportQualityWaivers';

  import { confirmer } from '../../../lib/confirm.svelte';
  import { downloadJson } from '../../../lib/components/exporters';
  import DifferenceNote from './DifferenceNote.svelte';
  import { documented, exportNotes, hasNote, importNotes, noteKey, type DifferenceNote as Note, type Pair } from './comparisonNotes';
  import { safeJsonParseResult } from '../../../lib/safeJson';

  let { base, scanId, onclose }: { base: string; scanId: string; onclose: () => void } = $props();
  let input: HTMLInputElement;
  let noteInput = $state<HTMLInputElement>();
  let pair = $state.raw<Pair>();
  let notes = $state.raw(new SvelteMap<string, Note>());
  let editVersion = 0;
  let dirty = $state(false);
  let reading = $state(false);
  let noteError = $state('');
  let explained = $state(0);

  function edit(key: string, value: Note) {
    const existing = notes.get(key);
    explained += Number(documented(value)) - Number(!!existing && documented(existing));
    if (hasNote(value)) notes.set(key, value);
    else notes.delete(key);
    editVersion++;
    dirty = true;
    noteError = '';
  }
  async function discard() {
    return !dirty || await confirmer.ask('These comparison notes have changed. Export them first if you want to keep a copy.', {
      title: 'Discard note changes?', confirmLabel: 'Discard changes', danger: true,
    });
  }
  async function loadNotes() {
    if (!noteInput) return;
    const file = noteInput.files?.[0];
    noteInput.value = '';
    if (!file || !report?.details || !pair || reading) return;
    const previous = editVersion;
    const current = pair;
    reading = true;
    try {
      if (file.size > 16 * 1024 * 1024) throw new Error();
      const parsedNotes = safeJsonParseResult<unknown>(await file.text());
      if (!parsedNotes.ok) throw parsedNotes.error;
      const loaded = importNotes(current, report.details, parsedNotes.value);
      if (!await discard() || current !== pair || previous !== editVersion) return;
      notes = new SvelteMap(loaded);
      explained = Array.from(loaded.values()).filter(documented).length;
      dirty = false;
      noteError = '';
    } catch {
      noteError = 'Choose a notes file up to 16 MiB from this exact comparison. Existing notes are unchanged.';
    } finally { reading = false; }
  }
  async function saveNotes() {
    if (!pair || !report?.details) return;
    const current = pair, snapshot = notes, previous = editVersion;
    const data = exportNotes(pair, report.details, notes);
    if (new Blob([JSON.stringify(data, null, 2)]).size > 16 * 1024 * 1024) {
      noteError = 'This notes file exceeds 16 MiB. Shorten the notes before exporting.';
      return;
    }
    if (!(await downloadJson(data, 'otto-comparison-notes.json'))) return;
    if (current !== pair || snapshot !== notes || previous !== editVersion) return;
    noteError = '';
    dirty = false;
  }
  let selected = $state.raw<File>();
  let busy = $state(false);
  let error = $state('');
  let report = $state.raw<ReportComparison>();
  let releaseComparison = $state.raw<SarifReleaseComparison | null>(null);
  let severityDivergences = $state.raw<SeverityDivergenceExplanation[]>([]);
  let worker: Worker | undefined;
  let request: AbortController | undefined;
  const explanations: Record<AmbiguityReason, string> = {
    producer: 'Different tools', rule: 'Different rules',
    missing_column: 'Missing column', location: 'Different positions',
  };
  const sections = [
    ['leftOnly', 'Saved only'], ['rightOnly', 'File only'],
    ['ambiguous', 'Same line'], ['common', 'Matched'],
  ] as const;
  type Section = typeof sections[number][0];
  let section = $state<Section>('leftOnly');
  let page = $state(0);
  const offsets = new SvelteMap<ReportReference[], number>();
  const pageSize = 30;
  const start = $derived(page * pageSize);
  const total = $derived(report?.details?.[section].length ?? 0);

  function cancel() {
    request?.abort();
    worker?.terminate();
    worker = undefined;
  }
  onDestroy(cancel);

  async function chooseFile() {
    const file = input.files?.[0];
    input.value = '';
    if (!file || !await discard()) return;
    dirty = false;
    notes = new SvelteMap();
    explained = 0;
    pair = undefined;
    noteError = '';
    selected = file;
    void compare();
  }

  async function compare() {
    const candidate = selected;
    if (!candidate) return;
    cancel();
    const current = request = new AbortController();
    report = undefined;
    releaseComparison = null;
    severityDivergences = [];
    offsets.clear();
    error = '';
    busy = true;
    page = 0;
    function finish(problem = '') {
      if (current.signal.aborted) return;
      worker?.terminate();
      worker = undefined;
      error = problem;
      busy = false;
    }
    if (candidate.size > 16 * 1024 * 1024) return finish('Choose a SARIF file up to 16 MiB.');
    try {
      const response = await rawRequest('int', `${base}/scans/${encodeURIComponent(scanId)}/sarif`, { signal: current.signal });
      const saved = await response.blob();
      if (current.signal.aborted) return;
      worker = new Worker(new URL('./compareReports.worker.ts', import.meta.url), { type: 'module' });
      worker.onerror = worker.onmessageerror = () => finish('The comparison stopped. Retry or choose another file.');
      worker.onmessage = ({ data }: MessageEvent<Compared>) => {
        if (current.signal.aborted) return;
        if ('error' in data) return finish(data.error);
        pair = data.pair;
        report = data.result;
        releaseComparison = data.releaseComparison ?? null;
        severityDivergences = data.severityDivergences ?? [];
        section = sections.find(([key]) => report?.details?.[key].length)?.[0] ?? 'leftOnly';
        finish();
      };
      worker.postMessage({ saved, candidate });
    } catch {
      finish('Couldn’t read the saved report. Check the connection and retry.');
    }
  }

  function identityLabel(side: ReportSide) {
    const { repository, revision } = side.provenance;
    if (!repository.reported && !revision.reported) return 'Repository and revision missing';
    if (!repository.missing && !revision.missing) return 'Repository and revision reported';
    if (!revision.reported && !repository.missing) return 'Revision missing';
    if (!repository.reported && !revision.missing) return 'Repository missing';
    return `Incomplete identity in ${side.unverifiedRuns} of ${side.runs} runs`;
  }

  function coverage(side: ReportSide) {
    return [
      side.failedRuns && `${side.failedRuns} failed runs`,
      side.partialExports && 'partial export',
      side.missingResultSets && `${side.missingResultSets} missing result sets`,
      side.unsupportedRoots && `${side.unsupportedRoots} unsupported roots`,
      side.unplaced && `${side.unplaced} without a comparable location`,
      side.excludedKinds && `${side.excludedKinds} excluded by result type`,
    ].filter(Boolean).join(' · ');
  }
</script>

{#snippet reference(row: ReportReference, label: string)}
  <div class="ref">
    <span>{label}</span>
    <div>
      <strong dir="ltr">{row.file}:{row.line}{row.column ? ':' + row.column : ''}</strong>
      <div dir="ltr">{row.rule}</div>
      <small>{row.priorities.join(', ')}
        {#if row.suppressions.join() !== 'none'} · Suppression {row.suppressions.join(', ')}{/if}
        {#if row.occurrences > 1} · {row.occurrences} occurrences{/if}
      </small>
    </div>
  </div>
{/snippet}

{#snippet sameLine(rows: ReportReference[], label: string)}
  {@const offset = offsets.get(rows) ?? 0}
  {#each rows.slice(offset, offset + 5) as row}
    {@render reference(row, label)}
  {/each}
  {#if rows.length > 5}
    <div class="pick">
      <button type="button" class="btn small" disabled={!offset} aria-label={'Previous ' + label + ' items on this line'}
        onclick={() => offsets.set(rows, offset - 5)}>Previous</button>
      <span>{label} · {offset + 1}–{Math.min(rows.length, offset + 5)} of {rows.length}</span>
      <button type="button" class="btn small" disabled={offset + 5 >= rows.length} aria-label={'Next ' + label + ' items on this line'}
        onclick={() => offsets.set(rows, offset + 5)}>Next</button>
    </div>
  {/if}
{/snippet}

<Modal title="Compare reports" width={680} {onclose} onbeforeclose={discard}>
  <div class="comparison">
    <p>Compare the entire saved report, including reviewed items, with a local SARIF file.
      The file stays on this device. Your review decisions stay unchanged.</p>
    <div class="pick">
      <input type="file" hidden aria-label="Report file" accept=".sarif,.json,application/sarif+json" bind:this={input} onchange={chooseFile} />
      <button type="button" class="btn" disabled={reading} onclick={() => input.click()}>{selected ? 'Choose another file' : 'Choose SARIF file…'}</button>
      {#if selected}<span dir="auto">{selected.name}</span>{/if}
    </div>
    {#if busy || error}
      <LoadState variant="compact" what="report comparison" loading={busy} empty {error} onretry={compare} />
    {:else if report?.details}
      {@const details = report.details}
      {@const counts = report.counts}
      <div class="summary" use:announceShown={`Comparison complete. ${counts.leftOnly} saved only, ${counts.rightOnly} file only, ${counts.preciseCommon} matched.`}>
        <strong>{report.left.results} saved · {report.right.results} in file</strong>
        <p>Matches require the same producer, rule, file and precise position.
          A difference alone can’t establish a missed issue.</p>
        {#if report.reason === 'missing_provenance'}
          <p class="caution">Revision unverified. Confirm both reports cover the same checkout and folders.</p>
          <p>Saved report · {identityLabel(report.left)}<br />Local file · {identityLabel(report.right)}</p>
        {:else}
          <p>Both reports list the same repository and revision. Otto hasn’t checked the checkout.</p>
        {/if}
        {#if coverage(report.left)}<p class="caution">Saved report · {coverage(report.left)}</p>{/if}
        {#if coverage(report.right)}<p class="caution">Local file · {coverage(report.right)}</p>{/if}
        {#if counts.priorityDifferences || counts.suppressionDifferences || counts.multiplicityDifferences}
          <p>Matched rows differ in priority ({counts.priorityDifferences}), suppression ({counts.suppressionDifferences})
            or occurrence count ({counts.multiplicityDifferences}).</p>
        {/if}
      </div>
      {#if releaseComparison}
        <section class="release-card" aria-label="Release and coverage attribution" data-testid="release-comparison-summary">
          <strong>
            Release attribution · {releaseComparison.identicalCode === true
              ? 'Identical commit'
              : releaseComparison.identicalCode === false
                ? 'Code or working tree changed'
                : 'Revision unverified'}
          </strong>
          <p class="dim">
            Persisted {releaseComparison.summary.persisted}
            · Fixed {releaseComparison.summary.fixed}
            · Lost coverage {releaseComparison.summary.lostCoverage}
            {#if releaseComparison.summary.disappearedOnToolOrDbChange}
              · Disappeared on tool/DB change {releaseComparison.summary.disappearedOnToolOrDbChange}
            {/if}
            · Introduced (code {releaseComparison.summary.introducedCodeChange}, tool/rule {releaseComparison.summary.introducedScannerOrRuleChange}, DB {releaseComparison.summary.introducedDbUpdate}{#if releaseComparison.summary.introducedMixed}, mixed {releaseComparison.summary.introducedMixed}{/if})
          </p>
          {#if releaseComparison.summary.lostCoverage > 0}
            <p class="caution" data-testid="release-lost-coverage">
              Lost coverage ({releaseComparison.summary.lostCoverage}) is separated from verified fixes and never counted as fixed:
              {#each releaseComparison.lostCoverageFindings.slice(0, 5) as lost (lost.fingerprint)}
                <span class="lost-item" dir="ltr">{lost.rule} ({lost.engine} · {lost.path})</span>
              {/each}
            </p>
          {/if}
          {#each releaseComparison.coverageChanges.filter((c) => c.droppedRules.length > 0 || c.engineMissingOrFailed) as cov (cov.engine)}
            <p class="caution">
              {cov.engine}:
              {#if cov.engineMissingOrFailed}engine missing or failed in target{/if}
              {#if cov.droppedRules.length > 0}dropped rules ({cov.droppedRules.join(', ')}){/if}
            </p>
          {/each}
        </section>
      {/if}
      {#if severityDivergences.length > 0}
        <section class="release-card" aria-label="Severity differences across sources" data-testid="compare-severity-divergences">
          <strong>Severity differences across reporting sources ({severityDivergences.length})</strong>
          <ul class="div-list">
            {#each severityDivergences as div (div.trace.finding_fingerprint)}
              <li>
                <span dir="ltr">{div.trace.rule} ({div.trace.disposition})</span>: {div.summary}
              </li>
            {/each}
          </ul>
        </section>
      {/if}
      <div class="pick" role="group" aria-label="Comparison results">
        {#each sections as [key, label] (key)}
          <button type="button" class="btn small" aria-pressed={section === key} onclick={() => { section = key; page = 0; }}>
            {label} ({details[key].length})
          </button>
        {/each}
      </div>
      {#if counts.leftOnly + counts.rightOnly}
        <div class="notes">
          <div class="pick">
            <strong>{counts.leftOnly + counts.rightOnly - explained} unresolved</strong>
            {#if pair}
              <input type="file" hidden aria-label="Comparison notes" accept=".json" bind:this={noteInput} onchange={loadNotes} />
              <button type="button" class="btn small" disabled={reading} onclick={() => noteInput?.click()}>Load notes…</button>
              <button type="button" class="btn small" disabled={!notes.size || reading} onclick={saveNotes}>Export notes</button>
            {/if}
          </div>
          <small>A one-sided result needs review. {pair
            ? 'Notes stay here until you close. Exports include paths and anything you type.'
            : 'Saving notes requires local file verification.'}</small>
          {#if noteError}<p class="caution" use:announceShown={{ text: noteError, assertive: true }}>{noteError}</p>{/if}
        </div>
      {/if}
      {#if !total}
        <p>No entries in this group.</p>
      {:else}
        {#if total > pageSize}
          <div class="pick">
            <button type="button" class="btn small" disabled={!page} onclick={() => page--}>Previous</button>
            <span>{start + 1}–{Math.min(total, start + pageSize)} of {total}</span>
            <button type="button" class="btn small" disabled={start + pageSize >= total} onclick={() => page++}>Next</button>
          </div>
        {/if}
        <ol start={start + 1} aria-label="Report differences">
          {#each details[section].slice(start, start + pageSize) as entry, i (entry)}
            <li>
              {#if 'reasons' in entry}
                <p>{entry.reasons.map(reason => explanations[reason]).join(' · ')}</p>
                {@render sameLine(entry.left, 'Saved')}
                {@render sameLine(entry.right, 'File')}
              {:else if 'left' in entry}
                {@render reference(entry.left, 'Saved')}
                {@render reference(entry.right, 'File')}
              {:else}
                {@const key = noteKey(section === 'leftOnly' ? 'leftOnly' : 'rightOnly', start + i)}
                {@render reference(entry, section === 'leftOnly' ? 'Saved' : 'File')}
                {#if pair}
                  {#key key}<DifferenceNote note={notes.get(key)} onchange={value => edit(key, value)} />{/key}
                {/if}
              {/if}
            </li>
          {/each}
        </ol>
      {/if}
    {/if}
  </div>
</Modal>

<style>
  .comparison, .summary, li { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-4); overflow-wrap: anywhere; }
  .notes { display: grid; gap: var(--sp-2); }
  .comparison { font-size: var(--fs-s); }
  .pick { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); }
  .pick span, small, .ref > span { color: var(--text-dim); font-size: var(--fs-s); }
  .pick button[aria-pressed=true] { background: var(--accent-soft); color: var(--accent-text); }
  .caution { color: var(--warning); }
  .dim { color: var(--text-dim); }
  .release-card { display: grid; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--separator); border-radius: var(--radius-s); background: var(--surface-2); }
  .lost-item { display: inline-block; margin-inline-start: var(--sp-2); font-family: var(--font-mono); }
  .div-list { margin: 0; padding-inline-start: var(--sp-5); display: grid; gap: var(--sp-1); color: var(--text-dim); }
  p, ol { margin: 0; padding: 0; }
  li { padding-block: var(--sp-4); border-block-start: 1px solid var(--border); }
  .ref { display: grid; grid-template-columns: 52px minmax(0, 1fr); gap: var(--sp-3); }
</style>
