<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { onDestroy } from 'svelte';
  import RestorePreviewPanel from './RestorePreviewPanel.svelte';
  import { api, ApiError, baseUrl, getToken } from '../../lib/api/client';
  import { plural } from '../../lib/plural';
  import { formatBytes } from '../../lib/metric-format';
  import RecoveryChecklist from './RecoveryChecklist.svelte';
  import { saveParts, verifyParts, type VerifiedArchive } from './archiveParts';
  import { prepareArchive, dependencies, canCopy } from './recoveryPlan';
  import type { ArchiveRehearsal, ArchiveEstimate, Problem, StateArchive, RestoreConflictPolicy, RestorePreview, RestoreResult } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { safeJsonParse, safeJsonParseResult } from '../../lib/safeJson';

  let estimate = $state.raw<ArchiveEstimate | null>(null);
  let rehearsal = $state.raw<ArchiveRehearsal | null>(null);
  let prepared = $state.raw<StateArchive | null>(null);
  let base = $state.raw<VerifiedArchive | undefined>();
  let cancel = $state.raw<AbortController | null>(null);
  let progress = $state('');
  let copies = $state<Record<number, string>>({});
  let onlyCopies = $state(false);
  let from = $state('');
  let to = $state('');
  let search = $state('');
  let exporting = $state(false);
  let busy = $state(false);
  let error = $state('');
  let archive = $state.raw<StateArchive | null>(null);
  let preview = $state.raw<RestorePreview | null>(null);
  let result: RestoreResult | null = $state.raw(null);
  const selectable = $derived(archive?.files.map((f,i) => ({f,i})).filter(({f}) => canCopy(f) && f.path.toLowerCase().includes(search.toLowerCase())) ?? []);
  const tree = $derived(prepared && preview ? dependencies(prepared, preview.dependencies) : []);
  let filename = $state('');
  let conflicts: RestoreConflictPolicy = $state('skip_existing');
  let reviewed = $state(false);
  let downloaded: { records: number; files: number; excluded: string[]; reconnect: string[] } | null = $state(null);
  let generation = 0;
  let exportSeq = 0;
  let destroyed = false;
  let fileEl: HTMLInputElement | null = $state(null);
  onDestroy(() => { destroyed = true; cancel?.abort(); generation++; exportSeq++; });
  // Inline errors say which step failed, then the daemon's reason.
  const msg = (e: unknown): string => loadErrorText(e);

  async function measure() {
    if (busy || exporting) return;
    busy = true; error = ''; estimate = null;
    cancel = new AbortController();
    progress = 'Checking file sizes…';
    try {
      estimate = await api.get<ArchiveEstimate>('/state/archive?mode=estimate', cancel.signal);
    } catch(e) { error = msg(e); }
    finally { busy = false; cancel = null; progress = ''; }
  }

  async function exportArchive(mode: 'full'|'records'|'parts'|'incremental' = 'full') {
    if (exporting || busy) return;
    cancel = new AbortController();
    const signal = cancel.signal;
    progress = '';
    const seq = ++exportSeq;
    exporting = true;
    downloaded = null;
    error = '';
    try {
      // Stream raw bytes from the daemon and download as a Blob without
      // JSON.stringify-ing a potentially multi-hundred-MiB archive.
      const token = getToken();
      const headers: Record<string, string> = {};
      if (token) headers['Authorization'] = `Bearer ${token}`;
      const suffix = mode === 'records' ? '?mode=records' : '';
      const resp = await fetch(`${baseUrl()}/api/v1/state/archive${suffix}`, { headers, signal });
      if (!resp.ok) {
        let problem: Problem = { code: 'internal', message: resp.statusText };
        try {
          problem = (await resp.json()) as Problem;
        } catch {
          /* non-JSON error body */
        }
        throw new ApiError(resp.status, problem);
      }
      if (mode === 'parts' || mode === 'incremental') {
        if (!resp.body) throw new Error('No archive stream was received.');
        const saved = await saveParts(resp.body, downloadBlob, signal, n => progress = `Prepared ${n} parts…`, mode === 'incremental' ? base : undefined);
        progress = `Prepared ${saved.count} parts · ${saved.name}. Reused ${formatBytes(saved.reused)}. Verify your saved files before relying on them.`;
        return;
      }
      const blob = await resp.blob();
      if (destroyed || seq !== exportSeq) return;
      if (!(await downloadBlob(blob, `otto-data-${new Date().toISOString().slice(0, 10)}-${mode}.json`, signal))) return;
      const data = safeJsonParse<StateArchive | null>(await blob.text(), null);
      if (destroyed || seq !== exportSeq || !data) return;
      downloaded = {
        records: Object.values(data.records).reduce((sum, rows) => sum + rows.length, 0),
        files: data.files.length, excluded: data.excluded, reconnect: data.reconnect,
      };
    } catch (e) { progress = ''; if (!destroyed && seq === exportSeq) error = `Couldn’t prepare the data archive. ${msg(e)}`; }
    finally { cancel = null; if (!destroyed && seq === exportSeq) exporting = false; }
  }

  async function readArchive(event: Event) {
    const input = event.target as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    const file = files.find(f => f.name.endsWith('.manifest.json')) ?? files[0];
    input.value = '';
    if (!file) return;
    const seq = ++generation;
    progress = ''; prepared = null; rehearsal = null; copies = {}; from = to = search = ''; onlyCopies = false;
    cancel = new AbortController();
    const signal = cancel.signal;
    archive = null; preview = null; result = null; reviewed = false; error = ''; filename = file.name;
    busy = true;
    try {
      if (file.size > 256 * 1024 * 1024) throw new Error('This archive exceeds the 256 MiB import limit.');
      const parts = files.length > 1 || file.name.endsWith('.manifest.json')
        ? await verifyParts(files, signal, n => progress = `Verified ${n} parts…`, base) : undefined;
      const parsedArchive = safeJsonParseResult<unknown>(await (parts?.blob ?? file).text());
      signal.throwIfAborted();
      if (!parsedArchive.ok) throw parsedArchive.error;
      const data: unknown = parsedArchive.value;
      if (!data || typeof data !== 'object' || !('archive_format' in data) || data.archive_format !== 2) {
        throw new Error('Choose an Otto data archive (format 2). Older settings backups use the settings restore section below.');
      }
      const value = data as StateArchive;
      if (!Array.isArray(value.files) || !value.files.every(f => typeof f?.root === 'string' && typeof f.path === 'string'
            && typeof f.sha256 === 'string' && typeof f.content_base64 === 'string')
          || !Array.isArray(value.roots) || !Array.isArray(value.excluded) || !Array.isArray(value.reconnect)
          || !value.reconnect.every(item => typeof item === 'string') || !value.excluded.every(item => typeof item === 'string')
          || !value.records || !Object.values(value.records).every(rows => Array.isArray(rows) && rows.every(r => r && typeof r === 'object'))) {
        throw new Error('The archive inventory is incomplete.');
      }
      if (!destroyed && seq === generation) {
        archive = value;
        if (parts) base = parts;
      }
    } catch (e) { if (!destroyed && seq === generation) error = `Couldn’t read “${file.name}”. ${msg(e)}`; }
    finally { cancel = null; progress = ''; if (!destroyed && seq === generation) busy = false; }
  }

  function changePolicy() { prepared = null; rehearsal = null; error = ''; preview = null; result = null; reviewed = false; }

  async function inspectArchive(rehearse = false) {
    if (!archive || busy) return;
    const seq = generation;
    changePolicy();
    busy = true;
    cancel = new AbortController();
    try {
      prepared = prepareArchive(archive, { copies: onlyCopies ? copies : null, from, to });
      if (rehearse) {
        rehearsal = await api.post<ArchiveRehearsal>('/state/archive/preview', { archive: prepared, rehearse: true }, cancel.signal);
        return;
      }
      const data = await api.post<RestorePreview>('/state/archive/preview', { archive: prepared, conflicts }, cancel.signal);
      if (!destroyed && seq === generation) preview = data;
    } catch (e) { if (!destroyed && seq === generation) error = `Couldn’t preview the restore. ${msg(e)}`; }
    finally { cancel = null; progress = ''; if (!destroyed && seq === generation) busy = false; }
  }

  async function restoreArchive() {
    if (!prepared || !preview?.can_restore || !reviewed || busy) return;
    const seq = generation;
    busy = true; error = '';
    try {
      const data = await api.post<RestoreResult>('/state/archive/restore', {
        archive: prepared, conflicts, preview_token: preview.preview_token, confirm: true,
      });
      if (destroyed || seq !== generation) return;
      result = data; preview = null; reviewed = false;
    } catch (e) {
      if (!destroyed && seq === generation) {
        error = `Couldn’t restore the archive. ${msg(e)} Preview it again to retry.`;
        preview = null; reviewed = false; // A failed/stale preview must be checked again.
      }
    } finally { if (!destroyed && seq === generation) busy = false; }
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => { if (downloaded) announce(`Downloaded ${downloaded.records} records and ${downloaded.files} files.`); });
  $effect(() => { if (result) announce(`Restored ${result.records_inserted} records and ${result.files_restored} files.`); });
</script>

<section class="full-backup" aria-label="Otto data backup">
  <h2 class="card-title">Otto data backup</h2>
  <p>Export saved data across Otto: workflows, scheduled tasks, connections, API collections,
    session records, and owned documents and attachments, including Vault files.</p>
  <p class="dim">Stored credentials and live processes are excluded. Documents and history can contain private information; keep the archive private. Repository working trees and external database
    contents remain in their original locations. The archive lists exclusions and anything that needs reconnecting.</p>
  <div class="controls"><button class="btn primary" disabled={exporting || busy} onclick={() => exportArchive()}><Icon name="download" size={13} /> {exporting ? 'Preparing archive…' : 'Download data archive'}</button>
    <button class="btn" disabled={busy || exporting} onclick={measure}>Estimate size</button>
    {#if cancel}<button class="btn" onclick={() => cancel?.abort()}>Cancel</button>{/if}
  </div>
  <p role="status">{progress}</p>
  {#if estimate}
    <p>{plural(estimate.files, 'managed file')} · about {formatBytes(estimate.estimated_bytes)} encoded before optional design blobs ({estimate.referenced_design_blobs} referenced). Limit 256 MiB.</p>
    {#if estimate.oversized.length}
      <p class="warning">Back these files up separately. Reduce their size below 64 MiB or download only saved records.</p>
      <ul>{#each estimate.oversized as [path,size]}<li>{path} · {formatBytes(size)}</li>{/each}</ul>
    {/if}
    {#if estimate.sensitive_count}
      <details><summary>{plural(estimate.sensitive_count, 'document')} may include private text</summary>
        <p>Based on document type and folder. Contents are unread. Showing the first 100.</p>
        <ul>{#each estimate.sensitive_documents as path}<li dir="ltr">{path}</li>{/each}</ul>
      </details>
    {/if}
  {/if}
  <details open={!!estimate?.oversized.length}><summary>Other download options</summary>
    <p>Save parts of up to 8 MiB and a manifest together. Allow multiple downloads. The same 256 MiB total limit applies. To save only changed parts, first select your last snapshot below and keep its files.</p>
    <div class="controls">
      <button class="btn" disabled={busy || exporting} onclick={() => exportArchive('parts')}>Download in parts</button>
      {#if base}<button class="btn" disabled={busy || exporting} onclick={() => exportArchive('incremental')}>Save changes since {base.manifest.digest.slice(0,12)}</button>{/if}
      <button class="btn" disabled={busy || exporting} onclick={() => exportArchive('records')}>Download records only</button>
    </div>
  </details>
  {#if downloaded}
    <div class="notice">Downloaded {downloaded.records} records and {downloaded.files} files.</div>
    {#if downloaded.excluded.length}<details><summary>Excluded from this archive ({downloaded.excluded.length})</summary><ul>{#each downloaded.excluded as item}<li>{item}</li>{/each}</ul></details>{/if}
    {#if downloaded.reconnect.length}<details><summary>Reconnect after restore ({downloaded.reconnect.length})</summary><ul>{#each downloaded.reconnect as item}<li>{item}</li>{/each}</ul></details>{/if}
  {/if}

  <h3 class="sub-title">Restore saved data</h3>
  <p>Choose a JSON archive or a manifest with its parts. Select the base snapshot first for an incremental restore. Existing records and files are preserved.
    Restored schedules and other automatic activity stay inactive until you enable them.</p>
  <div class="controls">
    <!-- A real button (keyboard-reachable) driving a hidden file input. -->
    <button class="btn" disabled={busy || exporting} onclick={() => fileEl?.click()}><Icon name="folder" size={13} /> Choose data archive…</button>
    <input type="file" class="file-input" multiple accept=".json,.ottopart,application/json" disabled={busy || exporting} onchange={readArchive} bind:this={fileEl} tabindex="-1" aria-hidden="true" />
    {#if filename}<span class="filename" title={filename}>{filename}</span>{/if}
  </div>
  {#if base}<p class="dim">Verified base · {base.manifest.digest.slice(0,12)}</p>{/if}
  {#if archive}
    <details>
      <summary>Restore options</summary>
      {#if archive.files.some(canCopy)}
        <label><input type="checkbox" bind:checked={onlyCopies} disabled={busy} onchange={changePolicy} /> Recover selected documents only</label>
      {/if}
      {#if onlyCopies}
        <p>Copies go to library/Recovered. No saved records or other files will be imported. Keep the original extension.</p>
        <input class="input" dir="auto" aria-label="Find documents" placeholder="Find documents" bind:value={search} />
        <p>{Object.keys(copies).length} selected · {selectable.length ? 'showing up to 100 matches' : 'no matches'}</p>
        <ul class="documents">
          {#each selectable.slice(0,100) as {f,i} (i)}
            <li>
              <label><input type="checkbox" disabled={busy} checked={i in copies} onchange={e => {
                changePolicy();
                if (e.currentTarget.checked) copies[i] = f.path.split('/').at(-1) ?? ''; else delete copies[i];
              }} /> {f.root}/{f.path}</label>
              {#if i in copies}<input class="input copy-name" dir="ltr" disabled={busy} aria-label={`New name for ${f.path}`} bind:value={copies[i]} oninput={changePolicy} />{/if}
            </li>
          {/each}
        </ul>
      {:else}
        <p>Move saved local path references between Mac accounts. Vault files relocate separately. Scripts and document text stay unchanged.</p>
        <div class="controls">
          <label>Previous home <input class="input" dir="ltr" disabled={busy} placeholder="/Users/alex" bind:value={from} oninput={changePolicy} /></label>
          <label>New home <input class="input" dir="ltr" disabled={busy} placeholder="/Users/sam" bind:value={to} oninput={changePolicy} /></label>
        </div>
      {/if}
    </details>
    <div class="controls">
      <label class="policy">When an item already exists
        <select class="input" bind:value={conflicts} disabled={busy} onchange={changePolicy}>
          <option value="skip_existing">Keep existing; restore only new items</option>
          <option value="abort">Stop if there are any conflicts</option>
        </select>
      </label>
      <button class="btn" disabled={busy} onclick={() => inspectArchive(true)}>Rehearse offline</button>
      <button class="btn" disabled={busy} onclick={() => inspectArchive()}>{busy ? 'Working…' : 'Preview restore'}</button>
    </div>
  {/if}
  {#if rehearsal}
    <p class="notice">Isolated rehearsal · schema {rehearsal.source_schema} → {rehearsal.target_schema}. Reconstructed {plural(rehearsal.inserted, 'record')}, skipped {rehearsal.skipped}. Checked foreign keys and read back {plural(rehearsal.verified_files, 'file')}. {plural(rehearsal.disabled_schedules, 'schedule')} inactive. No services started.</p>
    {#if rehearsal.missing_blobs}<p class="warning">{plural(rehearsal.missing_blobs, 'referenced design file')} missing.</p>{/if}
    {#if rehearsal.reconnect.length}<details><summary>Missing credentials and manual checks</summary><ul>{#each rehearsal.reconnect as item}<li>{item}</li>{/each}</ul></details>{/if}
  {/if}
  {#if preview}
    {#if tree.length}
      <details><summary>Dependencies by workspace</summary>
        {#each tree as group}
          <details><summary>{group.name}</summary><ul>{#each group.counts as [label,count]}<li>{label.replaceAll('_',' ')} · {count}</li>{/each}</ul></details>
        {/each}
      </details>
    {/if}
    <RestorePreviewPanel {preview} {busy} bind:reviewed onrestore={restoreArchive} />
  {/if}
  {#if result}
    <div class="notice">Restored {result.records_inserted} records and {result.files_restored} files.
      Kept {result.records_skipped} existing records and {result.files_skipped} existing files.</div>
    {#if prepared}<RecoveryChecklist archive={prepared} />{/if}
  {/if}
  {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
</section>

<style>
  /* One settings card per backup tool — same shape in FullBackup, GitBackup
     and ConnectionsExport so the Backup page reads as one form. */
  .full-backup { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card); padding: 16px 18px; margin: 0 0 16px; max-width: var(--settings-col); }
  .card-title { margin: 0 0 6px; font-size: var(--fs-m); font-weight: 600; }
  .sub-title { margin: 20px 0 6px; padding-top: 16px; border-top: 1px solid var(--border); font-size: var(--fs-m); font-weight: 600; }
  p { margin: 0 0 8px; font-size: var(--fs-s); line-height: 1.5; }
  .dim { color: var(--text-dim); }
  .controls { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px; margin: 12px 0 0; }
  .controls label.policy { display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); max-width: 100%; }
  select { max-width: 100%; }
  .file-input { display: none; }
  .filename { max-width: 100%; overflow-wrap: anywhere; font-size: var(--fs-s); align-self: center; }
  details { margin: 10px 0 0; font-size: var(--fs-s); }
  summary { cursor: pointer; }
  ul { max-height: 240px; overflow: auto; overflow-wrap: anywhere; margin: 6px 0 0; }
  li { margin: 4px 0; }
  .notice { margin: 10px 0 0; font-size: var(--fs-s); color: var(--success); }
  .documents { list-style: none; padding: 0; }
  .documents li { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .documents label { overflow-wrap: anywhere; }
  .documents input[type="checkbox"] { margin-inline-start: 0; }
  .documents .copy-name { flex: 1; min-inline-size: min(100%, 180px); }
  .warning { color: var(--warning); }
  details { overflow-wrap: anywhere; }
  input, label { max-inline-size: 100%; }
  .error { margin: 10px 0 0; color: var(--danger); overflow-wrap: anywhere; }
</style>
