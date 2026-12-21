<script lang="ts">
  import { formatNumber } from '../../lib/intlCache';
  import { onDestroy, untrack } from 'svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { pluralNoun } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  // ── Large-batch streaming export to a local file ─────────────────────────────
  // Runs the statement uncapped on the daemon and STREAMS the result straight to
  // a file the user chooses on the daemon host — for result sets too big to pull
  // into the browser. Format is selectable; the destination directory is picked
  // via the shared FolderPicker (the same /fs/browse picker used elsewhere). Last
  // format + directory are remembered in localStorage. Mounted by ResultsGrid
  // while its "Export all rows…" dialog is open; `onclose` dismisses it.
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { DbExportFormat, ExportToPathResp } from '../../lib/api/types';
  import { postNdjsonStream, rawRequest } from '../../lib/api/client';
  import { downloadBlob } from '../../lib/downloadBlob';
  import Modal from '../../lib/components/Modal.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { fmtBytes } from './results-format';
  import { obviousWriteVerb } from '../../lib/database/sql-dialect';
  import { lsGet, lsSet } from '../../lib/storage';

  interface Props {
    /** The statement to run uncapped (the tab's ran statement). */
    statement: string;
    connectionId: string;
    /**
     * The scope the on-screen result RAN with (the tab's `ran_node`; `null` = no
     * database). The export re-runs the statement, so it must hit the same
     * database the rows came from — not whatever the selector shows now.
     * Omitted → the explorer's active database.
     */
    node?: string | null;
    /** Export permission on the connection — re-checked before each run. */
    canExport: boolean;
    /** Apply server-side PII masking (`otto_core::redact`) to match the displayed grid. */
    mask?: boolean;
    /** Prefill (an agent's `otto.ui_db_export`): the format / row limit to
     *  start from. The person still picks the folder + name and confirms. */
    initialFormat?: DbExportFormat;
    initialMaxRows?: number;
    /** Who asked for this export — shown in the dialog so it's attributed. */
    requestedBy?: string;
    /** Called once when the export finished writing (before `onclose`). */
    ondone?: (r: ExportToPathResp) => void;
    onclose: () => void;
  }
  let {
    statement,
    connectionId,
    node,
    canExport,
    mask = false,
    initialFormat,
    initialMaxRows,
    requestedBy,
    ondone,
    onclose,
  }: Props = $props();

  // The dialog can stay mounted while a tab changes. The picker and the
  // overwrite confirmation must still describe the source that opened it.
  const source = untrack(() => {
    const conn = database.connections.find((c) => c.id === connectionId);
    return { id: connectionId, engine: conn?.kind, node: node === undefined ? database.activeDb : node,
      statement, mask, current: conn && connectionList.captureRevision(conn) };
  });
  let closed = false;
  function cleanupExport(): void {
    closed = true;
    exportAbort?.abort();
    exportAbort = null;
  }
  onDestroy(cleanupExport);
  function sourceCurrent(): boolean {
    const scope = node === undefined ? database.activeDb : node;
    return !closed && canExport && !writeVerb && connectionId === source.id && scope === source.node &&
      statement === source.statement && mask === source.mask && source.current?.() !== false;
  }

  type ExportFmtOpt = { value: DbExportFormat; label: string };
  const TEXT_FORMATS: ExportFmtOpt[] = [
    // Header row by default: a header-less CSV opens in a spreadsheet as
    // anonymous columns. The bare variant stays one pick away.
    { value: 'csv_with_names', label: 'CSV' },
    { value: 'csv', label: 'CSV (no header)' },
    { value: 'tsv', label: 'TSV' },
    { value: 'tsv_with_names', label: 'TSV (with header)' },
    { value: 'json', label: 'JSON (array)' },
    { value: 'ndjson', label: 'NDJSON / JSONEachRow' },
  ];
  // Rendered by the database server itself (ClickHouse `FORMAT …`).
  const BINARY_FORMATS: ExportFmtOpt[] = [
    { value: 'parquet', label: 'Parquet' },
    { value: 'arrow', label: 'Arrow' },
    { value: 'orc', label: 'ORC' },
  ];
  const clickhouse = $derived(database.capabilities?.engine === 'clickhouse');
  const EXPORT_FORMATS = $derived(clickhouse && !mask ? [...TEXT_FORMATS, ...BINARY_FORMATS] : TEXT_FORMATS);
  const EXT_BY_FORMAT: Record<DbExportFormat, string> = {
    csv: 'csv',
    csv_with_names: 'csv',
    tsv: 'tsv',
    tsv_with_names: 'tsv',
    json: 'json',
    ndjson: 'ndjson',
    parquet: 'parquet',
    arrow: 'arrow',
    orc: 'orc',
  };
  /** Where the file goes: a browser download (any editor), or a path on the
   *  Otto host (root only — it writes the daemon's disk). */
  let destination = $state<'download' | 'host'>('download');
  const LS_FORMAT = 'otto_db_export_format';
  const LS_DIR = 'otto_db_export_dir';

  // Guarded storage: a blocked accessor must not break the dialog, and a
  // throwing post-success write must not report a finished export as failed.
  function loadFormat(): DbExportFormat {
    const v = lsGet(LS_FORMAT) || 'csv_with_names';
    return [...TEXT_FORMATS, ...BINARY_FORMATS].some((f) => f.value === v) ? (v as DbExportFormat) : 'csv_with_names';
  }
  function loadDir(): string {
    return lsGet(LS_DIR) || '~/Downloads';
  }

  // Export RE-RUNS the statement uncapped. For an obvious write
  // (`UPDATE … RETURNING *`, `INSERT … RETURNING`) that would apply it a second
  // time — refuse here (the daemon also runs exports read-only; this is the
  // early, explained refusal, incl. for an agent's prefilled dialog).
  const writeVerb = $derived(obviousWriteVerb(statement ?? ''));

  // Default a filename from the statement (a leading table-ish token) or 'result'.
  function defaultExportName(): string {
    const fromStmt = statement?.match(/\bfrom\s+["'`]?([\w.]+)/i)?.[1];
    const base = (fromStmt || 'result').replace(/[^\w.-]+/g, '_').slice(0, 60) || 'result';
    return `${base}.${EXT_BY_FORMAT[exportFormat]}`;
  }

  // The dialog mounts fresh on every open, so the remembered format/directory
  // and the default file name are seeded right here.
  let pickingDir = $state(false);
  // A prefill (initialFormat / initialMaxRows) is read once, at mount.
  function allowedFormat(wanted: DbExportFormat, options: ExportFmtOpt[]): DbExportFormat {
    return options.some((f) => f.value === wanted) ? wanted : 'csv_with_names';
  }
  const seedFormat = untrack(() => allowedFormat(initialFormat ?? loadFormat(), EXPORT_FORMATS));
  let exportFormat = $state<DbExportFormat>(seedFormat);
  let exportDir = $state<string>(loadDir());
  let exportName = $state(defaultExportName());
  // svelte-ignore state_referenced_locally
  let exportLimit = $state(initialMaxRows ? String(initialMaxRows) : '');
  /** Inline row-limit problem. `bind:value` on a number input yields a number
   *  (or null when cleared), so normalise before reading it. */
  function rowLimitError(limit: unknown): string | null {
    const raw = String(limit ?? '').trim();
    if (!raw) return null;
    const n = Number(raw);
    return Number.isSafeInteger(n) && n > 0 ? null : 'Leave blank for all rows, or enter a positive whole number.';
  }
  const limitError = $derived(rowLimitError(exportLimit));
  let exportingPath = $state(false);
  let diskWarning = $state('');
  // Live progress for the streaming export (bytes written so far). Null when no
  // export is running; drives the dialog's progress bar.
  let exportProgress = $state.raw<{ bytes: number } | null>(null);
  // In-flight stream controller — the dialog's Cancel aborts it while exporting.
  let exportAbort: AbortController | null = null;

  // Keep the filename extension in sync when the format changes (only if the user
  // hasn't typed a custom, non-default-stem name).
  function onFormatChange(): void {
    const ext = EXT_BY_FORMAT[exportFormat];
    if (!exportName) {
      exportName = defaultExportName();
      return;
    }
    exportName = exportName.replace(/\.(csv|tsv|json|ndjson|parquet|arrow|orc)$/i, '') + `.${ext}`;
  }

  function joinPath(dir: string, name: string): string {
    const d = dir.replace(/\/+$/, '');
    return `${d}/${name}`;
  }

  /** Stream the uncapped result through the daemon and save it as a browser
   *  download (`POST …/db/export`) — streams directly to disk via File System
   *  Access (`showSaveFilePicker`) when available, else reads the stream with
   *  live byte progress instead of buffering blindly via `resp.blob()`. */
  async function runDownload(): Promise<void> {
    if (!canExport || writeVerb || !connectionId || !statement || exportingPath || limitError) return;
    const name = exportName.trim() || defaultExportName();
    const rawLimit = String(exportLimit ?? '').trim();
    const savePicker = (
      window as unknown as {
        showSaveFilePicker?: (opts: { suggestedName?: string }) => Promise<{
          createWritable: () => Promise<WritableStream<Uint8Array>>;
        }>;
      }
    ).showSaveFilePicker;
    let writable: WritableStream<Uint8Array> | null = null;
    const format = exportFormat;
    diskWarning = '';
    exportingPath = true;
    exportProgress = { bytes: 0 };
    exportAbort = new AbortController();
    let totalBytes = 0;
    try {
      if (!sourceCurrent()) throw new Error('The export source changed. Reopen the dialog.');
      if (typeof savePicker === 'function') {
        try {
          const handle = await savePicker({ suggestedName: name });
          writable = await handle.createWritable();
        } catch (e) {
          if (e instanceof DOMException && e.name === 'AbortError') throw e;
          writable = null;
        }
      }
      exportAbort.signal.throwIfAborted();
      if (!sourceCurrent()) throw new Error('The export source changed. Reopen the dialog.');
      const resp = await rawRequest('long', `/connections/${encodeURIComponent(connectionId)}/db/export`, {
        method: 'POST',
        body: JSON.stringify({
          statement,
          node: (node === undefined ? database.activeDb : node) ?? undefined,
          format,
          max_rows: rawLimit ? Number(rawLimit) : undefined,
          mask: mask || undefined,
        }),
        contentType: 'application/json',
        signal: exportAbort.signal,
      });
      if (writable && resp.body) {
        const counter = new TransformStream<Uint8Array, Uint8Array>({
          transform(chunk, ctrl) {
            totalBytes += chunk.byteLength;
            exportProgress = { bytes: totalBytes };
            ctrl.enqueue(chunk);
          },
        });
        await resp.body.pipeThrough(counter).pipeTo(writable, { signal: exportAbort.signal });
        writable = null;
      } else if (resp.body) {
        const reader = resp.body.getReader();
        const parts: BlobPart[] = [];
        let finished = false;
        try {
          while (true) {
            const { done, value } = await reader.read();
            if (done) { finished = true; break; }
            if (value) {
              parts.push(value.buffer.slice(value.byteOffset, value.byteOffset + value.byteLength));
              totalBytes += value.byteLength;
              exportProgress = { bytes: totalBytes };
            }
          }
        } finally {
          if (!finished) void reader.cancel().catch(() => {});
          reader.releaseLock();
        }
        const blob = new Blob(parts, { type: resp.headers.get('content-type') || 'application/octet-stream' });
        totalBytes = blob.size;
        if (!(await downloadBlob(blob, name, exportAbort.signal))) return;
      } else {
        const blob = await resp.blob();
        totalBytes = blob.size;
        if (!(await downloadBlob(blob, name, exportAbort.signal))) return;
      }
      lsSet(LS_FORMAT, format);
      onclose();
      toasts.success('Exported', `${fmtBytes(totalBytes)} → ${name}`);
    } catch (e) {
      if (writable) {
        try { await writable.abort(); } catch { /* ignore cleanup abort */ }
      }
      if (e instanceof DOMException && e.name === 'AbortError') toasts.info('Export canceled');
      else toastError('Couldn’t export', e);
    } finally {
      exportingPath = false;
      exportProgress = null;
      exportAbort = null;
    }
  }

  async function runPathExport(): Promise<void> {
    if (!canExport || writeVerb || !auth.isRoot) return;
    if (!connectionId || !statement || exportingPath) return;
    const name = exportName.trim() || defaultExportName();
    const dir = exportDir.trim() || '~/Downloads';
    const localPath = joinPath(dir, name);
    // An invalid limit is shown inline and keeps Export disabled — this only
    // guards a call that slipped past the disabled button.
    if (limitError) return;
    const rawLimit = String(exportLimit ?? '').trim();
    const maxRows = rawLimit ? Number(rawLimit) : undefined;
    const format = exportFormat;
    const exportNode = (node === undefined ? database.activeDb : node) ?? undefined;
    diskWarning = '';
    exportingPath = true;
    exportProgress = { bytes: 0 };
    exportAbort = new AbortController();
    const runAttempt = async (overwrite: boolean): Promise<{ done: ExportToPathResp | null; failed: string | null }> => {
      if (!sourceCurrent() || !auth.isRoot) throw new Error('The export source changed. Reopen the dialog.');
      let attemptDone: ExportToPathResp | null = null;
      let attemptFailed: string | null = null;
      exportProgress = { bytes: 0 };
      await postNdjsonStream(
        `/connections/${connectionId}/db/export-to-path`,
        {
          statement,
          node: exportNode,
          format,
          local_path: localPath,
          max_rows: maxRows,
          overwrite,
          mask: mask || undefined,
        },
        (msg) => {
          const m = msg as Record<string, unknown>;
          if (typeof m.error === 'string') attemptFailed = m.error;
          else if (m.done) attemptDone = m as unknown as ExportToPathResp;
          else if (typeof m.bytes === 'number') exportProgress = { bytes: m.bytes };
        },
        exportAbort!.signal,
      );
      return { done: attemptDone, failed: attemptFailed };
    };
    try {
      // First pass checks whether `localPath` already exists without truncating it (#63).
      let attempt = await runAttempt(false);
      if (attempt.failed?.startsWith('file_exists:')) {
        if (closed || exportAbort?.signal.aborted) return;
        const ok = await confirmer.ask(
          `“${name}” already exists at ${localPath}. Exporting replaces it once the query completes.`,
          { title: 'Replace the existing file?', confirmLabel: 'Replace', danger: true },
        );
        if (!ok || exportAbort?.signal.aborted) {
          toasts.info('Export canceled');
          return;
        }
        attempt = await runAttempt(true);
      }
      if (attempt.failed) throw new Error(attempt.failed);
      if (!attempt.done) throw new Error('The export stream ended without a final status. Check the file before retrying.');
      const r: ExportToPathResp = attempt.done;
      lsSet(LS_FORMAT, format);
      lsSet(LS_DIR, dir);
      ondone?.(r);
      onclose();
      toasts.success(
        'Exported',
        `${formatNumber(r.rows)} ${pluralNoun(r.rows, 'row')} · ${fmtBytes(r.bytes)} → ${r.local_path}`,
      );
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') {
        toasts.info('Export canceled');
      } else if (e instanceof Error && e.message.startsWith('Export stopped.')) {
        diskWarning = e.message;
        announce(diskWarning, { assertive: true });
      } else {
        toastError('Couldn’t export', e);
      }
    } finally {
      exportingPath = false;
      exportProgress = null;
      exportAbort = null;
    }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => {
    if (writeVerb) announce(`This statement is a write (${writeVerb}). Export would apply it again.`, { assertive: true });
  });
  $effect(() => { if (exportingPath) announce('Exporting all rows…'); });
</script>

<Modal
  title="Export all rows"
  width={520}
  onclose={() => {
    exportAbort?.abort();
    onclose();
  }}
>
  <div class="exp-form">
    {#if requestedBy}
      <p class="exp-agent" data-agent-target>
        <Icon name="sparkle" size={12} />{requestedBy} asked for this export — you choose where it goes.
      </p>
    {/if}
    {#if writeVerb}
      <p class="exp-write">
        <Icon name="warning" size={12} />This statement is a write ({writeVerb}). Export re-runs the
        statement, so it would apply the change again — run a SELECT and export that instead.
      </p>
    {/if}
    <p class="exp-hint">
      Re-runs the statement and <strong>streams</strong> rows directly from the database.
      {#if source.engine === 'postgres'}
        PostgreSQL uses one read-only snapshot per export. Changes committed after that snapshot
        won’t affect later rows. Restarting the export takes a new snapshot.
      {:else}
        <strong>Live data.</strong> This export may include concurrent changes.
        For a consistent copy, export from a snapshot or pause updates first.
      {/if}
    </p>
    {#if mask}
      <p class="exp-mask" data-testid="export-mask-note">
        <Icon name="lock" size={12} />PII masking is active — sensitive values will be redacted in the exported file.
      </p>
    {/if}

    <div class="exp-row" role="radiogroup" aria-label="Save to">
      <span class="exp-label">Save to</span>
      <div class="exp-dest-choice">
        <label><input type="radio" bind:group={destination} value="download" /> My computer (download)</label>
        <label title={auth.isRoot ? undefined : 'Only the root user can write files on the Otto host computer'}>
          <input type="radio" bind:group={destination} value="host" disabled={!auth.isRoot} /> Otto host path
        </label>
      </div>
    </div>

    <label class="exp-row">
      <span class="exp-label">Format</span>
      <select class="exp-select" bind:value={exportFormat} onchange={onFormatChange}>
        {#each EXPORT_FORMATS as f (f.value)}
          <option value={f.value}>{f.label}</option>
        {/each}
      </select>
    </label>

    {#if destination === 'host'}
    <div class="exp-row">
      <span class="exp-label">Folder</span>
      <div class="exp-dir">
        <input dir="ltr" aria-label="Export folder" class="exp-input mono" bind:value={exportDir} spellcheck="false" placeholder="~/Downloads" />
        <button class="btn small" onclick={() => (pickingDir = true)} title="Browse the daemon host">
          <Icon name="folder" size={12} />Browse…
        </button>
      </div>
    </div>

    {/if}

    <label class="exp-row">
      <span class="exp-label">File name</span>
      <input dir="ltr" class="exp-input mono" bind:value={exportName} spellcheck="false" placeholder="result.csv" />
    </label>

    <label class="exp-row">
      <span class="exp-label">Row limit</span>
      <input
        class="exp-input mono"
        bind:value={exportLimit}
        type="number"
        min="1"
        spellcheck="false"
        placeholder="all rows"
        aria-invalid={limitError ? 'true' : undefined}
        aria-describedby={limitError ? 'exp-limit-err' : undefined}
      />
    </label>
    {#if limitError}<p class="exp-err" id="exp-limit-err">{limitError}</p>{/if}

    {#if destination === 'host'}
    {#if diskWarning}
      <p class="exp-err">
        {diskWarning}
        {#if database.tabs.some(t => t.savedQueryId && t.savedBase !== undefined && t.statement !== t.savedBase)}
          You have unsaved query changes. Keep the editor open until you can save them.
        {/if}
      </p>
    {/if}
    <div class="exp-dest mono" title="Resolved destination on the daemon host">
      → {joinPath(exportDir.trim() || '~/Downloads', exportName.trim() || defaultExportName())}
    </div>
    {/if}

    {#if exportingPath}
      <div class="exp-progress">
        <div class="indeterminate" role="progressbar" aria-label="Exporting"></div>
        <div class="exp-prog-text mono">
          {exportProgress ? fmtBytes(exportProgress.bytes) : '0 B'} written…
        </div>
      </div>
    {/if}
  </div>

  {#snippet footer()}
    <button
      class="btn"
      onclick={() => (exportingPath ? exportAbort?.abort() : onclose())}
      title={exportingPath ? 'Stop the running export (the partial file is left in place)' : undefined}
    >
      {exportingPath ? 'Cancel export' : 'Cancel'}
    </button>
    <button
      class="btn primary"
      onclick={() => void (destination === 'download' ? runDownload() : runPathExport())}
      disabled={exportingPath || !!writeVerb || (destination === 'host' && !auth.isRoot) || limitError !== null}
      title={writeVerb ? 'Export re-runs the statement — not available for a write' : undefined}
    >
      {exportingPath ? 'Exporting…' : 'Export all'}
    </button>
  {/snippet}
</Modal>

{#if pickingDir}
  <FolderPicker
    title="Choose export folder (daemon host)"
    start={exportDir}
    onpick={(p) => {
      exportDir = p;
      pickingDir = false;
    }}
    onclose={() => (pickingDir = false)}
  />
{/if}

<style>
  .exp-err {
    margin: -4px 0 0;
    color: var(--danger);
    font-size: var(--fs-s);
  }
  /* ── Local-file export dialog ─────────────────────────────────────────────── */
  .exp-dest-choice {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
  }
  .exp-dest-choice label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .exp-form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .exp-agent {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    color: var(--accent-text);
    font-size: var(--fs-s);
  }
  .exp-write {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .exp-hint {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .exp-mask {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .exp-row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .exp-label {
    flex: 0 0 76px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .exp-select,
  .exp-input {
    flex: 1;
    min-width: 0;
    padding: 6px 8px;
    font-size: var(--fs-m);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .exp-select:focus,
  .exp-input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .exp-dir {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .exp-dir .exp-input {
    flex: 1;
  }
  .exp-dest {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 6px 8px;
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Streaming-export progress: total size is unknown up front, so the bar is an
     indeterminate sweep + a live bytes-written readout. */
  .exp-progress {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .exp-prog-text {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
