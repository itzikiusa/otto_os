<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { formatDateTime, formatNumber } from '../../lib/intlCache';
  import { formatBytes } from '../../lib/metric-format';
  import { focusOnMount } from '../../lib/focusOnMount';
  // The expandable cell viewer: full value in a modal, SQL formatting toggle,
  // Copy, and — when the cell belongs to an editable column — an in-viewer
  // editor whose Save hands the draft to the normal cell-edit review flow.
  // Mounted by ResultsGrid while `flow.viewer` is set; the shared Modal owns
  // the sheet, focus trap, Esc and the pushModal registration.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import type { EditFlow } from './EditFlow.svelte';
  import { copyNumericText } from './spreadsheet-copy';
  import { precisionRisk } from './grid-inspection';
  function copyText(value: string, label: string) {
    if (precisionRisk(value)) void copyNumericText(value,label,false);
    else void copyWithToast(value,['Copied',label]);
  }
  import { copyWithToast } from './results-format';
  import { binaryCellBytes, bytesToHex, bytesToHexCompact } from '../../lib/database/binary-cells';
  import { prettySource, validJson } from '../../lib/database/blob-text';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { imageMime } from './grid-format';
  import { safeJsonParseResult } from '../../lib/safeJson';

  interface Props {
    flow: EditFlow;
  }
  let { flow }: Props = $props();
  // A path-level change parked on this column (Vertical view): saving a
  // whole-cell draft from here replaces it (EditFlow's conflict rule).
  const nestedPending = $derived.by(() => {
    const e = flow.viewer?.edit;
    const name = e ? flow.result?.columns[e.colIdx]?.name : undefined;
    return !!e && !!name && flow.pendingValue(e.rowIdx, e.colIdx) === undefined && flow.hasPendingUnder(e.rowIdx, name);
  });

  // A multi-MB value (a big Mongo document, a blob) laid out in one wrapping
  // <pre> took seconds to open. Show the head; "Show all" renders the rest on
  // request. Copy (and the editor) always use the FULL value.
  const VIEW_MAX = 256 * 1024;
  /** The viewer object the user asked to see in full (resets per cell). */
  let expandedFor = $state<object | null>(null);
  const blob = $derived(flow.viewer?.blob);
  const pretty = $derived(blob?.json ? prettySource(blob.source) : null);
  let mode = $state<'pretty' | 'source' | 'hex'>('pretty');
  const asHex = $derived(!blob || mode === 'hex');
  const activeText = $derived(blob && !asHex ? (mode === 'pretty' ? pretty ?? blob.source : blob.source) : flow.viewerText);
  const clipped = $derived(!!flow.viewer && expandedFor !== flow.viewer && activeText.length > VIEW_MAX);
  const shownText = $derived(clipped ? activeText.slice(0, VIEW_MAX) : activeText);
  function formatDraft(): void {
    const formatted = validJson(flow.viewerDraft) && prettySource(flow.viewerDraft);
    if (!formatted) {
      flow.viewerErr = 'Check that this is valid JSON and small enough to format.';
      return;
    }
    flow.viewerDraft = (flow.viewerDraft.startsWith('\ufeff') ? '\ufeff' : '') + formatted;
    flow.viewerErr = null;
  }
  const bytes = $derived(flow.viewer?.binary && !flow.result?.masked ? binaryCellBytes(flow.viewer.raw) : null);
  const HEX_MAX_BYTES = 64 * 1024;
  // C-202: an image blob is previewed; any blob can be saved with its original bytes.
  const imgMime = $derived(bytes ? imageMime(bytes) : null);
  function saveBytes(): void {
    if (bytes) downloadBlob(new Blob([bytes.slice()], { type: imgMime ?? 'application/octet-stream' }), `${flow.viewer?.colName || 'cell'}.${imgMime?.slice(6) ?? 'bin'}`);
  }
  const hexShown = $derived(bytes ? bytesToHex(clipped ? bytes.subarray(0, HEX_MAX_BYTES) : bytes) : '');

  const modalTitle = $derived.by(() => {
    const v = flow.viewer;
    if (!v) return 'Cell value';
    const parts: string[] = [];
    if (v.colName) parts.push(v.colName);
    if (v.rowIdx != null && v.rowIdx >= 0) parts.push(`Row #${v.rowIdx + 1}`);
    return parts.length > 0 ? parts.join(' · ') : 'Cell value';
  });

  /** Zero-copy UTF-8 byte length (avoids allocating a multi-MB Uint8Array via TextEncoder). */
  function utf8ByteLength(s: string): number {
    let bytes = 0;
    for (let i = 0; i < s.length; i++) {
      const code = s.charCodeAt(i);
      if (code < 0x80) bytes += 1;
      else if (code < 0x800) bytes += 2;
      else if (code >= 0xd800 && code <= 0xdbff) {
        bytes += 4;
        i++; // skip low surrogate
      } else bytes += 3;
    }
    return bytes;
  }

  const byteLen = $derived.by(() => {
    const v = flow.viewer;
    if (!v) return 0;
    if (bytes) return bytes.length;
    if (v.isNull) return 0;
    return utf8ByteLength(v.raw);
  });

  // JSON Pretty/Minify toggle (for both complex objects and JSON strings).
  let jsonMinified = $state(false);
  $effect(() => {
    void flow.viewer;
    jsonMinified = false;
    mode = 'pretty';
  });
  const parsedJson = $derived.by<unknown | undefined>(() => {
    const v = flow.viewer;
    if (!v || v.binary || v.isNull || v.sql) return undefined;
    const trimmed = v.raw.trim();
    if (!((trimmed.startsWith('{') && trimmed.endsWith('}')) || (trimmed.startsWith('[') && trimmed.endsWith(']')))) return undefined;
    if (trimmed.length > 512 * 1024) return undefined;
    const res = safeJsonParseResult<unknown>(trimmed);
    return res.ok ? res.value : undefined;
  });
  const displayText = $derived.by(() => {
    if (parsedJson !== undefined) {
      const full = jsonMinified ? JSON.stringify(parsedJson) : JSON.stringify(parsedJson, null, 2);
      return flow.viewer && expandedFor !== flow.viewer && full.length > VIEW_MAX ? full.slice(0, VIEW_MAX) : full;
    }
    return shownText;
  });
  const copyValue = $derived(
    parsedJson !== undefined
      ? (jsonMinified ? JSON.stringify(parsedJson) : JSON.stringify(parsedJson, null, 2))
      : flow.viewerText,
  );

  // Smart value decode strip: Unix epoch (sec/ms), ISO-8601 timestamp, UUID (incl. v7 timestamp).
  const smartDecode = $derived.by<{ label: string; items: { k: string; v: string }[] } | null>(() => {
    const v = flow.viewer;
    if (!v || v.binary || v.isNull) return null;
    const raw = v.raw.trim();
    if (!raw || raw.length > 64) return null;
    // UUID
    const uuidMatch = /^([0-9a-f]{8})-([0-9a-f]{4})-([1-8])([0-9a-f]{3})-([89ab][0-9a-f]{3})-([0-9a-f]{12})$/i.exec(raw);
    if (uuidMatch) {
      const ver = Number(uuidMatch[3]);
      const items: { k: string; v: string }[] = [{ k: 'Version', v: `UUID v${ver}` }];
      if (ver === 7) {
        const hexMs = uuidMatch[1] + uuidMatch[2];
        const ms = Number.parseInt(hexMs, 16);
        if (Number.isFinite(ms)) {
          const d = new Date(ms);
          if (!Number.isNaN(d.getTime())) items.push({ k: 'Timestamp (UTC)', v: d.toISOString() }, { k: 'Local', v: formatDateTime(d) });
        }
      }
      return { label: 'UUID', items };
    }
    return timestampInfo(raw);
  });

  function timestampInfo(raw: string) {
    const epoch = /^\d{10}$|^\d{13}$/.test(raw);
    // Offset-free wall times have no unambiguous instant. Normalize both
    // compact forms for WebKit before parsing.
    if (!epoch && !/^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}(?::?\d{2})?)$/.test(raw)) return null;
    const d = epoch
      ? new Date(Number(raw) * (raw.length === 10 ? 1000 : 1))
      : new Date(raw.replace(' ', 'T').replace(/([+-]\d{2})$/, '$1:00').replace(/([+-]\d{2})(\d{2})$/, '$1:$2'));
    if (Number.isNaN(d.getTime()) || (epoch && (d.getUTCFullYear() < 1970 || d.getUTCFullYear() > 2200))) return null;
    return {
      label: epoch ? (raw.length === 10 ? 'Unix epoch (s)' : 'Unix epoch (ms)') : 'Timestamp',
      items: [
        { k: 'Raw', v: raw },
        { k: 'Local · ' + Intl.DateTimeFormat().resolvedOptions().timeZone, v: formatDateTime(d) },
        { k: 'UTC', v: d.toISOString() },
        { k: 'Epoch ms', v: String(d.getTime()) },
      ],
    };
  }
</script>

{#if flow.viewer}
  <Modal title={modalTitle} width={720} onclose={() => flow.closeViewer()}>
    <div class="cell-viewer">
      <div class="cv-head">
        <span class="cv-sub mono">
          {#if flow.viewer.typeHint}{flow.viewer.typeHint} · {/if}{flow.viewer.isNull ? 'NULL' : flow.viewer.binary && !bytes ? 'Size unavailable' : formatBytes(byteLen)}
        </span>
        <div class="cv-tools">
          {#if blob && flow.viewerEditing}
            <div class="segmented" role="group" aria-label="Save as">
              <button type="button" aria-pressed={flow.viewerJson} class:active={flow.viewerJson} onclick={() => { flow.viewerJson = true; flow.viewerErr = null; }}>JSON</button>
              <button type="button" aria-pressed={!flow.viewerJson} class:active={!flow.viewerJson} onclick={() => { flow.viewerJson = false; flow.viewerErr = null; }}>Text</button>
            </div>
            {#if flow.viewerJson}<button class="btn small" onclick={formatDraft}>Format JSON</button>{/if}
          {:else if blob}
            <div class="segmented" role="group" aria-label="View bytes as">
              {#if pretty !== null}
                <button type="button" aria-pressed={mode === 'pretty'} class:active={mode === 'pretty'} onclick={() => mode = 'pretty'}>Pretty JSON</button>
              {/if}
              <button type="button" aria-pressed={!asHex && (mode === 'source' || pretty === null)} class:active={!asHex && (mode === 'source' || pretty === null)} onclick={() => mode = 'source'}>Source</button>
              <button type="button" aria-pressed={asHex} class:active={asHex} onclick={() => mode = 'hex'}>Hex</button>
            </div>
            {#if !asHex}
              <button class="btn small" onclick={() => copyText(activeText, 'Full text copied')}>Copy text</button>
            {/if}
          {/if}
          {#if flow.viewer.sql}
            <button
              class="btn small cv-toggle"
              class:active={flow.viewer.formatted}
              aria-pressed={!!flow.viewer.formatted}
              onclick={() => (flow.viewer && (flow.viewer.formatted = !flow.viewer.formatted))}
              title="Toggle SQL formatting"
            >
              <Icon name="grid" size={12} />{flow.viewer.formatted ? 'Formatted' : 'Raw'}
            </button>
          {/if}
          {#if parsedJson !== undefined}
            <button
              class="btn small cv-toggle"
              class:active={!jsonMinified}
              aria-pressed={!jsonMinified}
              onclick={() => (jsonMinified = !jsonMinified)}
              title="Toggle Pretty / Minified JSON"
            >
              <Icon name="format" size={12} />{jsonMinified ? 'Minified' : 'Pretty JSON'}
            </button>
          {/if}
          {#if flow.viewer.edit && !flow.viewerEditing && !(blob && asHex)}
            <button class="btn small" onclick={() => flow.startViewerEdit()} title="Edit this cell value">
              <Icon name="edit" size={12} />Edit
            </button>
          {/if}
          {#if bytes && !flow.viewerEditing}
            {#if asHex}
            <button class="btn small" onclick={() => bytes && copyWithToast(bytesToHexCompact(bytes), ['Copied', 'Bytes copied as hex'])} title="Copy the bytes as hex"><Icon name="file" size={12} />Copy as hex</button>
            <button class="btn small" onclick={() => copyWithToast(flow.viewerText, ['Copied', 'Bytes copied as base64'])} title="Copy the bytes as base64"><Icon name="file" size={12} />Copy as base64</button>
            {/if}
            <button class="btn small" onclick={saveBytes} title="Save the bytes to a file"><Icon name="download" size={12} />Save as file</button>
          {:else if flow.viewer.isNull}
            <button class="btn small" onclick={() => copyWithToast('NULL', ['Copied', 'SQL NULL copied'])} title="Copy SQL NULL literal"><Icon name="copy" size={12} />Copy SQL NULL</button>
            <button class="btn small" onclick={() => copyWithToast('null', ['Copied', 'JSON null copied'])} title="Copy JSON null literal"><Icon name="copy" size={12} />Copy JSON null</button>
          {:else if !bytes && !flow.viewer.binary}
            <button class="btn small" onclick={() => copyText(copyValue, 'Full cell value copied')} title="Copy full value"><Icon name="file" size={12} />Copy</button>
          {/if}
        </div>
      </div>
      {#if smartDecode}
        <div class="cv-decode" data-testid="cv-smart-decode">
          <span class="cv-decode-tag">{smartDecode.label}</span>
          {#each smartDecode.items as item (item.k)}
            <span class="cv-decode-item">
              <span class="cv-decode-k">{item.k}:</span>
              <code class="mono">{item.v}</code>
            </span>
          {/each}
        </div>
      {/if}
      {#if blob}
        <div class="cv-binary">
          UTF-8{(flow.viewerEditing ? flow.viewerJson : blob.json) ? ' · JSON' : ' · Text'}
          {#if !flow.viewer.edit} · Read-only
          {:else if flow.viewerEditing} · Changes are staged for review. Empty text saves zero bytes.
          {:else if flow.viewer.edit && flow.pendingValue(flow.viewer.edit.rowIdx, flow.viewer.edit.colIdx) !== undefined} · Pending change
          {/if}
        </div>
      {:else if bytes}
        <div class="cv-binary">Binary · {formatNumber(bytes.length)} {bytes.length === 1 ? 'byte' : 'bytes'} · Read-only hex</div>
      {:else if flow.viewer.binary}
        <div class="cv-binary">Read-only · The full bytes are unavailable. Check whether this result is shortened or masked.</div>
      {/if}
      {#if nestedPending}
        <div class="cv-pending">Nested change pending on this field — saving a whole value here replaces it.</div>
      {/if}
      {#if flow.viewerEditing}
        <textarea dir="ltr" aria-label="Cell value"
          class="cv-edit mono" aria-invalid={!!flow.viewerErr} aria-describedby="cv-error"
          bind:value={flow.viewerDraft}
          spellcheck="false"
          use:focusOnMount
          onkeydown={(e) => {
            if (e.key === 'Escape') { e.stopPropagation(); flow.closeViewer(); } // a changed draft is parked (C-277)
            if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) flow.saveViewerEdit();
          }}
        ></textarea>
        <div id="cv-error" class="cv-err" role="alert">{flow.viewerErr ?? ''}</div>
        <div class="cv-foot">
          <span class="grow"></span>
          <button class="btn small ghost" onclick={() => { flow.viewerEditing = false; flow.viewerErr = null; }}>Cancel</button>
          <button class="btn small primary" onclick={() => flow.saveViewerEdit()} title="Validate and stage the update (⌘⏎)">{blob ? 'Stage change' : 'Save…'}</button>
        </div>
      {:else}
        {#if imgMime}<img class="cv-img" src="data:{imgMime};base64,{flow.viewer.raw}" alt="Image preview of {flow.viewer.colName ?? 'the cell'}" />{/if}
        <pre class="cv-body mono" dir="ltr">{bytes && asHex ? hexShown : displayText}</pre>
        {#if clipped}
          <div class="cv-more">
            <span>Showing the beginning of this value. Copy includes the full value.</span>
            <button class="btn small ghost" onclick={() => (expandedFor = flow.viewer)}>Show all</button>
          </div>
        {/if}
      {/if}
    </div>
  </Modal>
{/if}

<style>
  /* The Raw/Formatted toggle's pressed state (the button itself is the shared .btn.small). */
  .cv-toggle.active {
    border-color: var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .cell-viewer {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
  }
  .cv-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .cv-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cv-tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
  }
  .cv-decode {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .cv-decode-tag {
    font-weight: 600;
    color: var(--accent-text);
  }
  .cv-decode-item {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
  }
  .cv-decode-k {
    color: var(--text-dim);
  }
  .cv-body {
    margin: 0;
    overflow: auto;
    font-size: var(--fs-s);
    line-height: 1.55;
    user-select: text;
    white-space: pre-wrap;
    word-break: break-word;
  }
  /* In-viewer editor (JSON/long text): fills the same band as .cv-body. */
  .cv-edit {
    flex: 1;
    min-height: 220px;
    padding: 10px;
    font-size: var(--fs-s);
    line-height: 1.55;
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    resize: none;
    white-space: pre;
  }
  .cv-foot {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .cv-err {
    color: var(--danger);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .cv-err:empty { display: none; }
  .cv-more {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cv-img {
    max-inline-size: 100%;
    max-block-size: 240px;
    object-fit: contain;
    align-self: flex-start;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .cv-binary {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cv-pending {
    padding: 4px 8px;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: color-mix(in srgb, var(--status-warn) 12%, transparent);
    border-radius: var(--radius-s);
  }
</style>
