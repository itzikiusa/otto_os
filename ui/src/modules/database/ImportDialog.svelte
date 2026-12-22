<script lang="ts">
  import { formatNumber } from '../../lib/intlCache';
  import { onDestroy } from 'svelte';
  import { announce } from '../../lib/announce.svelte';
  import { plural, pluralNoun } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  // File → table import dialog (0002): the mirror of the export-to-path
  // ("Export all rows…") dialog. Picks a file, a format, a target table and a
  // batch size, previews the file's first rows and maps its columns to the
  // table's, then streams batched INSERTs through the same guarded write path
  // a query uses: a Prod connection asks for its typed name before anything is
  // sent, and a Read-only one cannot import at all.
  import { databaseAccessChild } from '../../lib/access-options';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { postNdjsonStream } from '../../lib/api/client';
  import { postFile } from '../../lib/api/files';
  import { loadErrorText } from '../../lib/loadError';
  import type { ImportFormat, ImportOnConflict, ImportPreview, ImportReq, ImportResult } from '../../lib/api/types';
  import { autoMatch, mappingError, mappingParam } from './import-mapping';
  import { lsGet, lsSet } from '../../lib/storage';

  // Format select — text formats for every engine; ClickHouse also parses
  // the binary columnar ones itself (`INSERT … FORMAT Parquet|Arrow|ORC`).
  const TEXT_FORMATS: { value: ImportFormat; label: string }[] = [
    { value: 'csv', label: 'CSV (first row = header)' },
    { value: 'tsv', label: 'TSV (first row = header)' },
    { value: 'ndjson', label: 'NDJSON / JSONEachRow (one object per line)' },
    { value: 'json', label: 'JSON (array of objects)' },
  ];
  const BINARY_FORMATS: { value: ImportFormat; label: string }[] = [
    { value: 'parquet', label: 'Parquet' },
    { value: 'arrow', label: 'Arrow' },
    { value: 'orc', label: 'ORC' },
  ];
  const clickhouse = $derived(database.capabilities?.engine === 'clickhouse');
  const IMPORT_FORMATS = $derived(clickhouse ? [...TEXT_FORMATS, ...BINARY_FORMATS] : TEXT_FORMATS);
  /** The file comes from the person's computer (uploaded — any editor), or
   *  from a path on the Otto host (root only — it reads the daemon's disk). */
  let source = $state<'upload' | 'host'>('upload');
  let file = $state.raw<File | null>(null);

  // Persist the last format / starting folder, like the export dialog does.
  const LS_FORMAT = 'otto_db_import_format';
  const LS_DIR = 'otto_db_import_dir';
  function loadFormat(): ImportFormat {
    const v = lsGet(LS_FORMAT) || 'csv';
    return [...TEXT_FORMATS, ...BINARY_FORMATS].some((f) => f.value === v) ? (v as ImportFormat) : 'csv';
  }
  function loadDir(): string {
    return lsGet(LS_DIR) || '~/Downloads';
  }

  let format = $state<ImportFormat>(loadFormat());
  let filePath = $state('');
  let table = $state(database.importTable);
  let batchSize = $state('500');
  let onConflict = $state<ImportOnConflict>('fail');
  // The file's first rows as the import reads them, and the table's columns.
  let preview = $state.raw<ImportPreview | null>(null);
  let previewError = $state<string | null>(null);
  /** Table column per file column (`null` = skip), aligned with preview.columns. */
  let mapping = $state<(string | null)[]>([]);
  let pickingFile = $state(false);
  let importing = $state(false);
  // Streamed result: the final {done…}/{error} line, surfaced in the live region.
  let progress = $state.raw<ImportResult | null>(null);
  // In-flight stream controller — the footer Cancel aborts it while importing.
  let importAbort: AbortController | null = null;
  function cleanupImport(): void {
    importAbort?.abort();
    importAbort = null;
  }
  onDestroy(cleanupImport);
  /** Inline batch-size problem (blank = the default 500). `bind:value` on a
   *  number input yields a number (or null when cleared) — normalise first. */
  function batchSizeError(raw: unknown): string | null {
    const text = String(raw ?? '').trim();
    if (!text) return null;
    const n = Number(text);
    return Number.isFinite(n) && n > 0 ? null : 'Enter a positive number (default 500).';
  }

  // Preserve the selected tree node's database/schema scope (falling back to activeDb) (#61).
  const targetNode = $derived(database.objects.importNode ?? database.activeDb ?? null);
  // Reading a daemon-host file is the host owner's power: root only (S6-302).
  // An uploaded file is the caller's own bytes: the connection's edit access.
  const canWrite = $derived(!!database.selectedConnId && resourceAccess.can('connection',database.selectedConnId,'db_data','database','edit',databaseAccessChild(targetNode)));
  // A Read-only connection refuses every import; say so before any upload.
  const readOnly = $derived(!!database.selectedConn?.read_only);
  /** An editor of a writable connection may import; a host path is root's. */
  function importAllowed(): boolean {
    return canWrite && !database.selectedConn?.read_only && (source === 'upload' || auth.isRoot);
  }
  const canImport = $derived(importAllowed());
  const engine = $derived(database.capabilities?.engine);
  // Only MySQL/PostgreSQL have keys an INSERT can skip.
  const keyedEngine = $derived(engine === 'mysql' || engine === 'postgres');
  // ClickHouse matches the header itself, so mapping applies to SQL rows only.
  const canMap = $derived(!!preview?.target_columns.length && !clickhouse);
  const mappingProblem = $derived(canMap ? mappingError(mapping) : null);
  const hasSource = $derived(source === 'upload' ? !!file : !!filePath.trim());
  $effect(()=>{if(database.selectedConnId)void resourceAccess.load('connection',database.selectedConnId,databaseAccessChild(targetNode));});
  const connName = $derived(database.selectedConn?.name ?? 'this connection');
  const qualifiedTarget = $derived((targetNode ? `${targetNode}.` : '') + (table.trim() || 'target_table'));

  const PREVIEW_BYTES = 64 * 1024;
  // Re-read the preview when the file, format or target changes (debounced:
  // the table name is typed).
  $effect(() => {
    const id = database.selectedConnId;
    const f = source === 'upload' ? file : null;
    const fmt = format;
    const tbl = table.trim();
    const node = targetNode;
    preview = null;
    previewError = null;
    mapping = [];
    if (!id || !f || !tbl || BINARY_FORMATS.some((b) => b.value === fmt)) return;
    let live = true;
    const timer = setTimeout(() => void loadPreview(id, f, fmt, tbl, node, () => live), 300);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  });

  async function loadPreview(id: string, f: File, fmt: ImportFormat, tbl: string, node: string | null, live: () => boolean): Promise<void> {
    const params = new URLSearchParams({ format: fmt, table: tbl, ...(node ? { node } : {}) });
    try {
      const p = await postFile<ImportPreview>(`/connections/${id}/db/import-preview?${params}`, f.slice(0, PREVIEW_BYTES), 'application/octet-stream');
      if (!live()) return;
      preview = p;
      mapping = autoMatch(p.columns, p.target_columns);
    } catch (e) {
      if (live()) previewError = loadErrorText(e);
    }
  }

  /** The first values of file column `i`, for the preview list. */
  function sample(i: number): string {
    return (preview?.rows ?? []).slice(0, 3).map((r) => (r[i] === null ? 'NULL' : String(r[i]))).join(' · ');
  }

  /** `dbImport` with a cancel signal: stream the NDJSON lines into `progress`
   *  and resolve with the final {done…}/{error} line (mirrors api/client). */
  async function importStream(id: string, body: ImportReq & { node?: string }): Promise<ImportResult> {
    importAbort = new AbortController();
    let last: ImportResult = {};
    await postNdjsonStream(
      `/connections/${id}/db/import`,
      body,
      (msg) => {
        last = msg as ImportResult;
        progress = last;
      },
      importAbort.signal,
    );
    return last;
  }

  /** Upload `file` as the request body (`POST …/db/import-upload?stream=true`)
   *  and read its NDJSON lines like the host-path stream. Errors come back as
   *  `{error}`, so the typed write confirmation flow below handles both
   *  sources alike. */
  async function importUpload(id: string, upload: File, q: { format: ImportFormat; table: string; node?: string; batch_size: number; confirm_write?: boolean; columns?: (string | null)[]; on_conflict?: ImportOnConflict }): Promise<ImportResult> {
    importAbort = new AbortController();
    const params = new URLSearchParams({
      format: q.format,
      table: q.table,
      batch_size: String(q.batch_size),
      confirm_write: String(!!q.confirm_write),
      stream: 'true',
      ...(q.node ? { node: q.node } : {}),
      ...(q.columns ? { columns: JSON.stringify(q.columns) } : {}),
      ...(q.on_conflict ? { on_conflict: q.on_conflict } : {}),
    });
    let last: ImportResult = {};
    try {
      await postNdjsonStream(
        `/connections/${id}/db/import-upload?${params}`,
        upload,
        (msg) => {
          last = msg as ImportResult;
          progress = last;
        },
        importAbort.signal,
      );
      return last;
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') throw e;
      const res: ImportResult = { error: (e as { message?: string }).message || 'The import failed.' };
      progress = res;
      return res;
    }
  }

  function close(): void {
    if (importing) return;
    database.importDialogOpen = false;
  }

  /** Infer the format from a picked file's extension (best-effort). */
  function inferFormat(path: string): void {
    const ext = path.split('.').pop()?.toLowerCase();
    if (ext === 'parquet' && clickhouse) format = 'parquet';
    else if ((ext === 'arrow' || ext === 'feather') && clickhouse) format = 'arrow';
    else if (ext === 'orc' && clickhouse) format = 'orc';
    else if (ext === 'tsv') format = 'tsv';
    else if (ext === 'ndjson' || ext === 'jsonl') format = 'ndjson';
    else if (ext === 'json') format = 'json';
    else if (ext === 'csv') format = 'csv';
  }

  async function runImport(): Promise<void> {
    const id = database.selectedConnId;
    const objectPath = database.selectedObjectPath;
    const selectedTable = database.importTable;
    const origin = database.selectedConn ? { ...database.selectedConn } : null;
    const importFormat = format;
    const current = () => database.selectedConnId === id && database.importTable === selectedTable && canImport;
    if (!id || importing || !canImport) return;
    const path = filePath.trim();
    const upload = source === 'upload' ? file : null;
    const tbl = table.trim();
    // Field problems are shown inline (and keep Import disabled) — these are
    // only guards for a call that slipped past the disabled button.
    if ((upload ? false : !path) || (source === 'upload' && !upload) || !tbl || batchSizeError(batchSize)) return;
    if (mappingProblem) return;
    const rawSize = String(batchSize ?? '').trim();
    const size = rawSize ? Number(rawSize) : 500;
    const importNode = targetNode ?? undefined;
    const columns = canMap && preview ? mappingParam(preview.columns, mapping) : undefined;
    const on_conflict = keyedEngine && onConflict === 'skip' ? onConflict : undefined;
    const targetLabel = importNode ? `${importNode}.${tbl}` : tbl;
    // Production asks for the typed name first, so the file is sent once.
    const prod = origin?.environment === 'prod';
    if (prod) {
      const answer = await confirmGuardedWrite(origin, targetLabel);
      if (answer !== 'confirmed' || !current()) {
        if (answer === 'declined') toasts.info('Import canceled');
        return;
      }
    }

    importing = true;
    progress = null;
    try {
      // A guard the client did not foresee still answers `write_blocked:`;
      // then the SAME typed-confirmation flow runs and the import retries.
      const send = (confirm_write?: boolean) =>
        upload
          ? importUpload(id, upload, { format: importFormat, table: tbl, node: importNode, batch_size: size, confirm_write, columns, on_conflict })
          : importStream(id, {
              local_path: path,
              format: importFormat,
              table: tbl,
              ...(importNode ? { node: importNode } : {}),
              batch_size: size,
              ...(confirm_write ? { confirm_write } : {}),
              ...(on_conflict ? { on_conflict } : {}),
            });
      let res = await send(prod || undefined);

      if (typeof res.error === 'string' && res.error.startsWith('write_blocked:')) {
        if (!current() || importAbort?.signal.aborted) return;
        const answer = await confirmGuardedWrite(origin, targetLabel);
        if (answer !== 'confirmed' || !current() || importAbort?.signal.aborted) {
          // A mistyped name was already explained by the gate.
          if (answer !== 'mismatch') toasts.info('Import canceled');
          progress = null;
          return;
        }
        progress = null;
        res = await send(true);
      }

      if (typeof res.error === 'string') {
        toasts.error('Couldn’t import', res.error);
        return;
      }
      if (res.done) {
        // Guarded: a blocked storage write must not turn a finished import
        // into "Couldn’t import" (and skip ondone / onclose).
        lsSet(LS_FORMAT, importFormat);
        const dir = upload ? '' : path.replace(/\/[^/]*$/, '');
        if (dir) lsSet(LS_DIR, dir);
        const rows = res.rows ?? 0;
        const batches = res.batches ?? 0;
        const skipped = res.skipped_columns?.length ? `; left out generated ${res.skipped_columns.join(', ')}` : '';
        toasts.success(
          'Imported',
          `${formatNumber(rows)} ${pluralNoun(rows, 'row')} in ${plural(batches, 'batch', 'batches')} → ${tbl}${skipped}`,
        );
        if (current()) database.importDialogOpen = false;
        // Import never authorizes executing the editor's unsubmitted draft.
        // Only refresh the same metadata view, if it still owns the selection.
        if (current() && objectPath && database.selectedObjectPath === objectPath) {
          void database.refreshObject();
        }
      }
    } catch (e) {
      // A user-initiated cancel isn't a failure. The server-side stream stops
      // when the connection drops; batches already committed stay in the table.
      if (e instanceof DOMException && e.name === 'AbortError') {
        toasts.info('Import canceled', 'Batches already written stay in the table.');
        progress = null;
        return;
      }
      toastError('Couldn’t import', e);
    } finally {
      importing = false;
      importAbort = null;
    }
  }

  /** Typed confirmation for an import into a production connection — the
   *  store's gate (`database.confirmGuardedWrite`) worded for an import, no
   *  glyph, and a mistyped name is explained (`'mismatch'`) instead of reading
   *  as a plain cancel. A Read-only connection never gets here: it cannot import. */
  async function confirmGuardedWrite(
    conn: { name: string; environment?: string | null } | null,
    targetLabel: string,
  ): Promise<'confirmed' | 'declined' | 'mismatch'> {
    if (!conn) return 'declined';
    const typed = await confirmer.promptText(
      `You are about to IMPORT rows into ${targetLabel} on the PRODUCTION connection "${conn.name}". ` +
        `This writes data. Type the connection name to confirm.`,
      {
        title: 'Confirm production import',
        confirmLabel: 'Run import',
        placeholder: conn.name,
        danger: true,
      },
    );
    if (typed == null) return 'declined';
    if (typed.trim().toLowerCase() !== conn.name.trim().toLowerCase()) {
      toasts.info('Nothing was changed', 'What you typed didn’t match, so the action was canceled.');
      return 'mismatch';
    }
    return 'confirmed';
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => {
    if (importing && !progress?.rows) announce('Importing…');
    else if (progress?.error) announce(`Couldn’t import. ${progress.error}`, { assertive: true });
    else if (progress?.done) announce(`Imported ${plural(progress.rows ?? 0, 'row')}`);
  });
</script>

<Modal title="Import file into a table" width={520} onclose={close}>
  <div class="imp-form">
    <p class="imp-hint">
      Inserts a file into an existing table through the same write guard as a query — a Prod
      connection asks you to type its name first; a Read-only one refuses it. {#if clickhouse}ClickHouse reads the file itself
      (<span class="mono">INSERT … FORMAT</span>), so column types come from the table.{:else}Rows go in as
      batched INSERTs.{/if}
    </p>

    <div class="imp-row" role="radiogroup" aria-label="Source">
      <span class="imp-label">Source</span>
      <div class="imp-src-choice">
        <label><input type="radio" bind:group={source} value="upload" /> My computer</label>
        <label title={auth.isRoot ? undefined : 'Only the root user can read files on the Otto host computer'}>
          <input type="radio" bind:group={source} value="host" disabled={!auth.isRoot} /> Otto host path
        </label>
      </div>
    </div>

    <label class="imp-row">
      <span class="imp-label">Format</span>
      <select class="imp-select" bind:value={format}>
        {#each IMPORT_FORMATS as f (f.value)}
          <option value={f.value}>{f.label}</option>
        {/each}
      </select>
    </label>

    {#if source === 'upload'}
    <label class="imp-row">
      <span class="imp-label">File</span>
      <input
        class="imp-input"
        type="file"
        aria-label="File to import"
        accept=".csv,.tsv,.ndjson,.jsonl,.json{clickhouse ? ',.parquet,.arrow,.feather,.orc' : ''}"
        onchange={(e) => {
          file = (e.currentTarget as HTMLInputElement).files?.[0] ?? null;
          if (file) inferFormat(file.name);
        }}
      />
    </label>
    {:else}
    <div class="imp-row">
      <span class="imp-label">File</span>
      <div class="imp-dir">
        <input dir="ltr" aria-label="Import file path"
          class="imp-input mono"
          bind:value={filePath}
          spellcheck="false"
          placeholder="~/Downloads/data.csv"
        />
        <button class="btn small" onclick={() => (pickingFile = true)} title="Browse the daemon host">
          <Icon name="folder" size={12} />Browse…
        </button>
      </div>
    </div>
    {/if}

    <label class="imp-row">
      <span class="imp-label">{database.capabilities?.engine === 'mongodb' ? 'Collection' : 'Table'}</span>
      <input dir="ltr"
        class="imp-input mono"
        bind:value={table}
        spellcheck="false"
        placeholder="target_table"
      />
    </label>

    <label class="imp-row">
      <span class="imp-label" title="Rows sent in one INSERT, 1–5000. Lower it when a batch is too large for the server.">Batch size</span>
      <input
        class="imp-input mono"
        bind:value={batchSize}
        type="number"
        min="1"
        max="5000"
        spellcheck="false"
        placeholder="500 rows per INSERT (1–5000)"
        title="Rows sent in one INSERT, 1–5000. Lower it when a batch is too large for the server."
        aria-invalid={batchSizeError(batchSize) ? 'true' : undefined}
        aria-describedby={batchSizeError(batchSize) ? 'imp-batch-err' : undefined}
      />
    </label>
    {#if batchSizeError(batchSize)}<p class="imp-err" id="imp-batch-err">{batchSizeError(batchSize)}</p>{/if}

    {#if keyedEngine}
      <label class="imp-row">
        <span class="imp-label">Existing rows</span>
        <select class="imp-select" bind:value={onConflict}>
          <option value="fail">Stop the import on a duplicate key</option>
          <option value="skip">Skip rows whose key already exists</option>
        </select>
      </label>
    {/if}

    {#if preview}
      <div class="imp-cols" role="group" aria-label="File columns">
        <p class="imp-hint">
          {plural(preview.columns.length, 'column')} · first {plural(preview.rows.length, 'row')}{#if format === 'csv' || format === 'tsv'} · an empty
          unquoted cell imports as NULL, <span class="mono">""</span> as empty text{/if}
        </p>
        <ul class="imp-col-list">
          {#each preview.columns as col, i (i)}
            <li class="imp-col">
              <span class="mono imp-col-name" title={col}>{col || '(no name)'}</span>
              {#if canMap}
                <select class="imp-select" aria-label={`Table column for ${col}`} bind:value={mapping[i]}>
                  <option value={null}>Skip</option>
                  {#each preview.target_columns as t (t.name)}
                    <option value={t.name} disabled={t.generated}>{t.name}{t.generated ? ' (generated)' : ''}</option>
                  {/each}
                </select>
              {/if}
              <span class="imp-col-sample mono" title={sample(i)}>{sample(i)}</span>
            </li>
          {/each}
        </ul>
        {#if mappingProblem}<p class="imp-err">{mappingProblem}</p>{/if}
      </div>
    {:else if previewError}
      <p class="imp-hint">Couldn’t preview the file: {previewError}</p>
    {/if}

    {#if readOnly}
      <p class="imp-err">This connection is read-only, so it refuses imports.</p>
    {/if}

    <div class="imp-dest" title="Where the rows are written">
      → <span class="mono">{qualifiedTarget}</span> on
      <span class="mono">{connName}</span>
      {#if database.selectedConn}
        <EnvBadge env={database.selectedConn.environment} readOnly={database.selectedConn.read_only} />
      {/if}
    </div>

    {#if importing || progress}
      <div class="imp-progress">
        {#if importing && !progress?.error && !progress?.done}
          <div class="indeterminate" role="progressbar" aria-label="Importing"></div>
          <div class="imp-prog-text mono">
            {progress?.rows != null ? `${formatNumber(progress.rows)} ${pluralNoun(progress.rows, 'row')} written…` : 'Importing…'}
          </div>
        {:else if progress?.error}
          <div class="imp-prog-text err mono">{progress.error}</div>
        {:else if progress?.done}
          <div class="imp-prog-text ok mono">
            Imported {formatNumber(progress.rows ?? 0)} {pluralNoun(progress.rows ?? 0, 'row')} in {plural(progress.batches ?? 0, 'batch', 'batches')}
          </div>
        {/if}
      </div>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn" onclick={() => (importing ? importAbort?.abort() : close())}>
      {importing ? 'Cancel import' : 'Cancel'}
    </button>
    <button
      class="btn primary"
      onclick={() => void runImport()}
      disabled={!canImport || importing || !hasSource || !table.trim() || batchSizeError(batchSize) !== null || mappingProblem !== null}
      title={importing ? undefined : readOnly ? 'This connection is read-only' : !hasSource ? 'Choose a file first' : !table.trim() ? 'Enter the table to import into' : (mappingProblem ?? undefined)}
    >
      {importing ? 'Importing…' : 'Import'}
    </button>
  {/snippet}
</Modal>

{#if pickingFile}
  <FolderPicker
    title="Choose a file to import (daemon host)"
    start={loadDir()}
    files={true}
    onpick={(p) => {
      filePath = p;
      inferFormat(p);
      pickingFile = false;
    }}
    onclose={() => (pickingFile = false)}
  />
{/if}

<style>
  .imp-src-choice {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
  }
  .imp-src-choice label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .imp-cols {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .imp-col-list {
    margin: 0;
    padding: 0;
    list-style: none;
    max-height: 180px;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .imp-col {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) minmax(0, 1fr);
    gap: 8px;
    align-items: center;
    padding: 4px 8px;
    font-size: var(--fs-s);
  }
  .imp-col + .imp-col {
    border-top: 1px solid var(--border);
  }
  .imp-col-name,
  .imp-col-sample {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .imp-col-sample {
    color: var(--text-dim);
  }
  .imp-err {
    margin: -4px 0 0;
    color: var(--danger);
    font-size: var(--fs-s);
  }
  /* Mirrors the export dialog's form styling (ResultsGrid `.exp-*`). */
  .imp-form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .imp-hint {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .imp-row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .imp-label {
    flex: 0 0 84px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .imp-select,
  .imp-input {
    flex: 1;
    height: 30px;
    padding: 0 8px;
    font-size: var(--fs-m);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
  }
  .imp-dir {
    flex: 1;
    display: flex;
    gap: 6px;
  }
  .imp-input[type='file'] {
    padding-block: 2px;
  }
  .imp-dir .imp-input {
    flex: 1;
  }
  .imp-dest {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 6px 8px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    word-break: break-all;
  }
  .imp-progress {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .imp-prog-text {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .imp-prog-text.ok {
    color: var(--accent-text);
  }
  .imp-prog-text.err {
    color: var(--danger);
    white-space: pre-wrap;
    word-break: break-word;
  }
</style>
