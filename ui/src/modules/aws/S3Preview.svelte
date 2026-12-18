<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  // Inline S3 object preview body: text (pretty JSON tree, CSV/TSV table with
  // a raw toggle, plain text/logs), images and PDFs. Images/PDFs stream the
  // object through the size-capped `download?inline=true` route into a Blob
  // and render from an object URL — SVG only ever via <img> (no script runs),
  // PDFs via <object> (the viewer runs no document script). Object URLs are
  // revoked on change and on destroy.
  import { awsApi, awsDownloadBlob } from '../../lib/api/aws';
  import { s3CsvPreview } from './s3Model';
  import { copyWithToast } from '../../lib/clipboard';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import { fmtBytes } from './util';
  import { awsLoadText } from './loadText';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import type { S3Object, S3PreviewResp } from '../../lib/api/types';

  interface Props {
    accountId: string;
    bucket: string;
    obj: S3Object;
    data: S3PreviewResp | null;
    loading: boolean;
    error: string;
    onretry: () => void;
    ondownload: () => void;
  }
  let { accountId, bucket, obj, data, loading, error, onretry, ondownload }: Props = $props();

  /** Mirrors the daemon's `INLINE_PREVIEW_CAP` (crates/otto-aws/src/s3.rs). */
  const INLINE_CAP = 25 * 1024 * 1024;

  const RASTER_TYPES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp', 'image/avif', 'image/x-icon', 'image/vnd.microsoft.icon']);
  const RASTER_EXT: Record<string, string> = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp', avif: 'image/avif', ico: 'image/x-icon' };
  /** The blob as a raster image type (its own when allow-listed, else from the
   *  key's extension), or null — SVG and anything else are not rendered. */
  function rasterImageBlob(blob: Blob, objectKey: string): Blob | null {
    const own = blob.type.split(';')[0].trim().toLowerCase();
    const type = RASTER_TYPES.has(own) ? own : RASTER_EXT[objectKey.split('.').pop()?.toLowerCase() ?? ''];
    return type ? new Blob([blob], { type }) : null;
  }
  const kind = $derived.by<'json' | 'csv' | 'text' | 'image' | 'pdf' | 'binary' | null>(() => {
    const d = data;
    if (!d) return null;
    if (d.kind === 'image' || d.kind === 'pdf') return d.kind;
    if (d.binary || d.kind === 'binary') return 'binary';
    const ct = (d.content_type ?? '').toLowerCase();
    const key = obj.key.toLowerCase();
    if (ct.includes('json') || key.endsWith('.json') || key.endsWith('.ndjson') || key.endsWith('.jsonl')) return 'json';
    if (ct.includes('csv') || key.endsWith('.csv') || key.endsWith('.tsv')) return 'csv';
    return 'text';
  });
  const size = $derived(data?.size ?? obj.size);
  const tooBig = $derived((kind === 'image' || kind === 'pdf') && size > INLINE_CAP);

  const json = $derived.by<{ value: unknown; ndjson: boolean } | undefined>(() => {
    if (kind !== 'json' || !data?.text) return undefined;
    const single = safeJsonParseResult(data.text);
    if (single.ok) return { value: single.value, ndjson: false };
    // Fallback: try NDJSON / JSONL (one JSON document per non-empty line).
    const lines = data.text.split(/\r?\n/).filter((l) => l.trim().length > 0);
    if (lines.length < 2) return undefined;
    const limit = Math.min(lines.length, 500);
    const parsed: unknown[] = [];
    for (let i = 0; i < limit; i++) {
      const r = safeJsonParseResult(lines[i]);
      if (!r.ok) return undefined;
      parsed.push(r.value);
    }
    return { value: parsed, ndjson: true };
  });
  let csvRaw = $state(false);
  let csvWrapEl = $state<HTMLDivElement | null>(null);
  const csv = $derived(kind === 'csv' && data?.text
    ? s3CsvPreview(data.text, obj.key.toLowerCase().endsWith('.tsv') ? '\t' : ',', !!data.truncated)
    : null);
  const csvBodyRows = $derived(csv && csv.rows.length > 1 ? csv.rows.slice(1) : []);
  const csvTw = new TableWindow(80, 15);
  const csvWin = $derived(csvTw.range(csvBodyRows.length));
  $effect(() => {
    void csvWin;
    csvTw.measure(csvWrapEl);
  });

  // ── binary media (image / PDF) ──
  let mediaUrl = $state<string | null>(null);
  let mediaLoading = $state(false);
  let mediaError = $state('');
  let mediaTry = $state(0);

  $effect(() => {
    const k = kind;
    const key = obj.key;
    void mediaTry;
    if ((k !== 'image' && k !== 'pdf') || tooBig) return;
    const ctrl = new AbortController();
    let url: string | null = null;
    mediaLoading = true;
    mediaError = '';
    mediaUrl = null;
    awsDownloadBlob(awsApi.s3DownloadPath(accountId, bucket, key, true), undefined, ctrl.signal)
      .then(({ blob }) => {
        if (ctrl.signal.aborted) return;
        // Never trust the object's stored Content-Type for what we render: a
        // blob URL is same-origin with the app, so an "image" or "pdf" served
        // as text/html would run as a page. Re-type from the DETECTED kind —
        // PDF always as application/pdf, images only as a raster type.
        const typed = k === 'pdf' ? new Blob([blob], { type: 'application/pdf' }) : rasterImageBlob(blob, key);
        if (!typed) {
          mediaError = 'This object isn’t a previewable raster image.';
          return;
        }
        url = URL.createObjectURL(typed);
        mediaUrl = url;
      })
      .catch((e) => {
        if (e instanceof DOMException && e.name === 'AbortError') return;
        mediaError = awsLoadText(e);
      })
      .finally(() => {
        if (!ctrl.signal.aborted) mediaLoading = false;
      });
    return () => {
      ctrl.abort();
      if (url) URL.revokeObjectURL(url);
      mediaUrl = null;
    };
  });
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (error) announce(`Couldn’t preview. ${error}`, { assertive: true }); });
  $effect(() => { if (mediaError) announce(`Couldn’t preview. ${mediaError}`, { assertive: true }); });
</script>

{#if loading}
  <Skeleton rows={6} />
{:else if error}
  <LoadState variant="compact" what="the preview" {error} empty onretry={onretry} />
{:else if tooBig}
  <div class="pv-note">
    <p>Too large to preview ({fmtBytes(size)}) — in-app preview is capped at 25 MB.</p>
    <button class="btn small" onclick={ondownload}>Download</button>
  </div>
{:else if kind === 'image' || kind === 'pdf'}
  {#if mediaLoading}
    <div><Skeleton rows={4} label="preview" /></div>
  {:else if mediaError}
    <LoadState variant="compact" what="the preview" error={mediaError} empty onretry={() => mediaTry++} />
  {:else if mediaUrl && kind === 'image'}
    <div class="pv-media"><img src={mediaUrl} alt={`Preview of ${obj.key}`} /></div>
  {:else if mediaUrl}
    <object class="pv-pdf" data={mediaUrl} type="application/pdf" title={`PDF preview of ${obj.key}`}>
      <p class="pv-dim">This PDF can’t be shown inline. <button class="btn small" onclick={ondownload}>Download</button></p>
    </object>
  {/if}
{:else if kind === 'binary'}
  <div class="pv-note">
    <p>No preview for this type ({data?.content_type ?? 'unknown type'}).</p>
    <button class="btn small" onclick={ondownload}>Download</button>
  </div>
{:else if kind === 'json' && json !== undefined}
  <div class="pv-tools">
    {#if json.ndjson}<span class="pv-dim">NDJSON ({Array.isArray(json.value) ? json.value.length : 0} lines)</span>{/if}
    <span class="pv-grow"></span>
    <button type="button" class="btn small" onclick={() => data?.text && void copyWithToast(data.text, 'preview content')}><Icon name="copy" size={12} /> Copy</button>
  </div>
  <div class="pv-body mono"><JsonTree value={json.value} /></div>
{:else if kind === 'csv' && csv?.rows.length}
  <div class="pv-tools">
    <button class="btn small" onclick={() => (csvRaw = !csvRaw)}>{csvRaw ? 'Table' : 'Raw'}</button>
    {#if !csvRaw}
      <span class="pv-dim">{csv.clipped ? `First ${csv.rows.length - 1} rows` : plural(csv.rows.length - 1, 'row')}</span>
    {/if}
    <span class="pv-grow"></span>
    <button type="button" class="btn small" onclick={() => data?.text && void copyWithToast(data.text, 'preview content')}><Icon name="copy" size={12} /> Copy</button>
  </div>
  {#if csvRaw}
    <pre class="pv-body pv-text">{data?.text ?? ''}</pre>
  {:else}
    <div class="pv-body" bind:this={csvWrapEl} bind:clientHeight={csvTw.viewH} onscroll={csvTw.onscroll}>
      <table class="pv-csv">
        <thead><tr>{#each csv.rows[0] as h, i (i)}<th>{h}</th>{/each}</tr></thead>
        <tbody>
          {#if csvWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={Math.max(1, csv.rows[0].length)} style:height="{csvWin.top}px"></td></tr>{/if}
          {#each csvBodyRows.slice(csvWin.start, csvWin.end) as row, ri (csvWin.start + ri)}
            <tr>{#each row as c, ci (ci)}<td>{c}</td>{/each}</tr>
          {/each}
          {#if csvWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={Math.max(1, csv.rows[0].length)} style:height="{csvWin.bottom}px"></td></tr>{/if}
        </tbody>
      </table>
    </div>
  {/if}
{:else}
  {#if data?.text}
    <div class="pv-tools">
      <span class="pv-grow"></span>
      <button type="button" class="btn small" onclick={() => data?.text && void copyWithToast(data.text, 'preview content')}><Icon name="copy" size={12} /> Copy</button>
    </div>
  {/if}
  <pre class="pv-body pv-text">{data?.text ?? ''}</pre>
{/if}
{#if !loading && !error && csv?.partial}
  <p class="pv-dim">The final record is incomplete. Only complete rows are counted.</p>
{/if}
{#if !loading && !error && data?.truncated && (kind === 'text' || kind === 'json' || kind === 'csv')}
  <p class="pv-dim">Truncated — showing the first 64 KB of {fmtBytes(size)}. Download for the whole object.</p>
{/if}

<style>
  .pv-dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    margin: 0;
  }
  .tw-spacer td { padding: 0; border: 0; }
  .pv-note {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    color: var(--text-dim);
    font-size: var(--fs-m);
  }
  .pv-note p {
    margin: 0;
  }
  .pv-tools {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .pv-grow {
    flex: 1;
  }
  .pv-body {
    font-size: var(--fs-s);
    overflow: auto;
    max-height: 60vh;
  }
  .pv-text {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: var(--font-mono);
    background: var(--bg);
    padding: 8px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
  }
  .pv-media {
    display: grid;
    place-items: center;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 8px;
    max-height: 70vh;
    overflow: auto;
  }
  .pv-media img {
    max-width: 100%;
    max-height: calc(70vh - 16px);
    object-fit: contain;
  }
  .pv-pdf {
    inline-size: 100%;
    block-size: 70vh;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
  }
  .pv-csv {
    border-collapse: collapse;
    font-size: var(--fs-s);
    font-family: var(--font-mono);
  }
  .pv-csv th,
  .pv-csv td {
    border: 1px solid var(--border);
    padding: 2px 6px;
    white-space: nowrap;
  }
  .pv-csv th {
    position: sticky;
    top: 0;
    background: var(--surface-2);
  }
</style>
