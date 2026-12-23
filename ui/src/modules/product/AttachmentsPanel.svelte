<script lang="ts">
  // AttachmentsPanel — local story attachments with paste/drag-drop/file-picker,
  // thumbnails (image), iframe (PDF), file chip+download (other), "Mark as
  // mockup", and delete. Screenshot paste from clipboardData is the headline
  // feature: calling `uploadBlob(blob)` is the shared entry-point used by both
  // the panel's own paste handler and the body-textarea paste handler in
  // OverviewTab (which also splices a markdown ref into draftBody).
  import { formatBytes } from '../../lib/metric-format';

  import { product } from '../../lib/stores/product.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { toastError } from '../../lib/toastError';
  import { downloadLink } from '../../lib/downloadLink';
  import { toasts } from '../../lib/toast.svelte';
  import { kindLabel } from '../../lib/labels';
  import { acquireStoryAttachments, observeNearViewport, type AttachmentUrls } from './attachmentUrls.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { keepIfSame } from '../../lib/quietRead';
  import type { ProductAttachment } from './types';

  // ── Props ─────────────────────────────────────────────────────────────────

  interface Props {
    // Called by the parent when a blob is pasted into the body textarea so the
    // panel can show the optimistic thumbnail. Returns the created attachment.
    // `insertIntoBody` is handled by the parent (OverviewTab) itself.
    onAttachmentCreated?: (att: ProductAttachment) => void;
  }

  const { onAttachmentCreated }: Props = $props();

  // ── Local state (names prefixed to avoid collisions with OverviewTab state) ──

  let localAtts = $state.raw<ProductAttachment[]>([]);
  let localAttLoading = $state(false);

  const MAX_ATTACHMENT_BYTES = 25 * 1024 * 1024;

  // Shared story-scoped ref-counted object-URL cache (shared with OverviewTab).
  let lease = acquireStoryAttachments(product.selectedId);
  let atts = $state<AttachmentUrls>(lease.cache);

  // Upload-in-progress count (for optimistic thumbnails & concurrent paste/drop).
  let uploadingCount = $state(0);
  const uploading = $derived(uploadingCount > 0);
  let filePicker = $state<HTMLInputElement | null>(null);

  // Drag-over styling toggle.
  let dragOver = $state(false);

  // Screenshot index for unique filenames within a session.
  let screenshotIdx = $state(0);

  // ── Lifecycle ─────────────────────────────────────────────────────────────

  $effect(() => {
    const sid = product.selectedId;
    lease.release();
    lease = acquireStoryAttachments(sid);
    atts = lease.cache;
    localAtts = [];
    void loadAttachments();
  });

  $effect(() => {
    // Cleanup on unmount: release this panel's hold on the story's URLs.
    return () => lease.release();
  });

  // ── Helpers ───────────────────────────────────────────────────────────────

  /** Read a Blob with FileReader → base64 string (no data-URL prefix). */
  function fileToB64(blob: Blob): Promise<string> {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onerror = () => reject(reader.error);
      reader.onload = () => {
        const result = reader.result as string;
        // Strip the "data:<mime>;base64," prefix.
        const idx = result.indexOf(',');
        resolve(idx >= 0 ? result.slice(idx + 1) : result);
      };
      reader.readAsDataURL(blob);
    });
  }

  /** Load the attachment list from the server. */
  /** A failed load — inline with Retry, never as the "drop files here" hint. */
  let loadError = $state<string | null>(null);
  let attLoadSeq = 0;
  $effect(() => () => { attLoadSeq++; });
  async function loadAttachments(): Promise<void> {
    const seq = ++attLoadSeq;
    const owns = product.captureSelection();
    localAttLoading = true;
    loadError = null;
    try {
      const list = await product.listAttachments();
      if (seq !== attLoadSeq || !owns()) return;
      localAtts = list;
      if (typeof IntersectionObserver === 'undefined') {
        for (const att of list) {
          if (att.mime.startsWith('image/')) void loadAttThumb(att.id);
        }
      }
    } catch (e) {
      if (seq === attLoadSeq && owns()) loadError = loadErrorText(e);
    } finally {
      if (seq === attLoadSeq && owns()) localAttLoading = false;
    }
  }

  /** Attachments added, replaced or removed elsewhere (another window, an
   *  agent's mockup). An upload from here that lands meanwhile stays. */
  async function syncAttachments(): Promise<void> {
    if (localAttLoading) return;
    const seq = attLoadSeq, before = localAtts;
    const owns = product.captureSelection();
    const list = await product.listAttachments();
    if (seq !== attLoadSeq || !owns() || localAtts !== before) return;
    for (const old of before) {
      const now = list.find((a) => a.id === old.id);
      if (now?.updated_at === old.updated_at) continue;
      atts.forget(old.id);
      if (now?.mime.startsWith('image/')) void loadAttThumb(now.id);
    }
    localAtts = keepIfSame(before, list);
    loadError = null;
  }
  $effect(() => product.onSync(syncAttachments));

  /** Fetch a bounded thumbnail URL for an attachment card. */
  async function loadAttThumb(id: string): Promise<void> {
    await atts.loadThumb(id);
  }

  /** Fetch an authed full-resolution blob URL on demand (PDFs, downloads, retry). */
  async function loadAttUrl(id: string): Promise<void> {
    await atts.load(id);
  }

  function observeThumb(el: HTMLElement, id: string) {
    return observeNearViewport(el, () => void loadAttThumb(id));
  }

  /**
   * Upload a single Blob as an attachment. Used by:
   *   - Panel paste handler (image pasted directly here)
   *   - OverviewTab body-textarea paste handler (calls `panelRef.uploadBlob`)
   *   - Drag-drop handler
   *   - File-picker handler
   *
   * Captures the destination `storyId` before awaiting so switching stories
   * mid-upload never uploads to or mutates the newly selected story (Codex UX #88).
   */
  export async function uploadBlob(
    blob: Blob,
    opts: { filename?: string; kind?: string; storyId?: string } = {},
  ): Promise<ProductAttachment> {
    const targetStoryId = opts.storyId ?? product.selectedId;
    if (!targetStoryId) throw new Error('No story selected');
    const filename = opts.filename ?? (blob instanceof File ? blob.name : `file-${Date.now()}`);
    if (blob.size > MAX_ATTACHMENT_BYTES) {
      throw new Error(`“${filename}” is ${formatBytes(blob.size)}, which exceeds the 25 MB limit.`);
    }
    const mime = blob.type || 'application/octet-stream';
    const kind = opts.kind ?? (mime.startsWith('image/') ? 'image' : undefined);
    uploadingCount++;
    try {
      const data_b64 = await fileToB64(blob);
      const att = await product.uploadAttachment({ filename, mime, kind, data_b64 }, targetStoryId);
      if (product.selectedId === targetStoryId) {
        localAtts = [att, ...localAtts];
        // Load thumbnail preview for newly uploaded images.
        if (mime.startsWith('image/')) void loadAttThumb(att.id);
        onAttachmentCreated?.(att);
      }
      return att;
    } finally {
      uploadingCount = Math.max(0, uploadingCount - 1);
    }
  }

  /** Upload files from a FileList (drag-drop or file-picker), pinned to the story active at drop/pick time. */
  async function uploadFiles(files: FileList | File[]): Promise<void> {
    const targetStoryId = product.selectedId;
    if (!targetStoryId) return;
    for (const file of Array.from(files)) {
      try {
        await uploadBlob(file, { filename: file.name, storyId: targetStoryId });
      } catch (e) {
        toastError(`Couldn’t upload ${file.name}`, e);
      }
    }
  }

  /** Handle paste event directly on the panel (not in the body textarea). */
  function handlePanelPaste(e: ClipboardEvent): void {
    if (!e.clipboardData) return;
    const targetStoryId = product.selectedId;
    if (!targetStoryId) return;
    for (const item of Array.from(e.clipboardData.items)) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        e.preventDefault();
        const blob = item.getAsFile();
        if (!blob) continue;
        const idx = ++screenshotIdx;
        void (async () => {
          try {
            await uploadBlob(blob, { filename: `screenshot-${idx}.png`, kind: 'image', storyId: targetStoryId });
          } catch (ex) {
            toastError('Couldn’t upload the screenshot', ex);
          }
        })();
        break; // handle first image item only
      }
    }
  }

  /** Drag-over: allow drop. */
  function handleDragOver(e: DragEvent): void {
    e.preventDefault();
    dragOver = true;
  }
  function handleDragLeave(): void {
    dragOver = false;
  }

  /** Drop handler: upload all dropped files. */
  function handleDrop(e: DragEvent): void {
    e.preventDefault();
    dragOver = false;
    if (e.dataTransfer?.files?.length) {
      void uploadFiles(e.dataTransfer.files);
    }
  }

  /** File-picker change handler. */
  function handleFileInput(e: Event): void {
    const input = e.currentTarget as HTMLInputElement;
    if (input.files?.length) {
      void uploadFiles(input.files);
      input.value = ''; // reset so the same file can be re-selected
    }
  }

  /** Mark as mockup. */
  async function markAsMockup(att: ProductAttachment): Promise<void> {
    try {
      const updated = await product.patchAttachment(att.id, { kind: 'mockup' });
      localAtts = localAtts.map((a) => (a.id === att.id ? updated : a));
      toasts.info('Marked as mockup');
    } catch (e) {
      toastError('Couldn’t update attachment', e);
    }
  }

  /** Delete an attachment with confirm. */
  async function deleteAtt(att: ProductAttachment): Promise<void> {
    const ok = await confirmer.ask(`Delete “${att.filename}”?`, {
      title: 'Delete attachment',
      confirmLabel: 'Delete',
      danger: true,
    });
    if (!ok) return;
    try {
      await product.deleteAttachment(att.id);
      localAtts = localAtts.filter((a) => a.id !== att.id);
      // Revoke cached blob URL if any.
      atts.forget(att.id);
      toasts.info('Attachment deleted');
    } catch (e) {
      toasts.error('Couldn’t delete', loadErrorText(e));
    }
  }
</script>

<div
  class="att-panel"
  class:drag-over={dragOver}
  role="region"
  aria-label="Story attachments"
  onpaste={handlePanelPaste}
  ondragover={handleDragOver}
  ondragleave={handleDragLeave}
  ondrop={handleDrop}
>
  <!-- Header row -->
  <div class="att-header-row">
    <span class="att-panel-title">Attachments</span>
    <!-- A real button (keyboard-reachable) drives the hidden file input. -->
    <button class="btn small" title="Attach files" disabled={uploading} onclick={() => filePicker?.click()}>
      <Icon name="plus" size={12} /> {uploading ? 'Uploading…' : 'File'}
    </button>
    <input
      bind:this={filePicker}
      class="att-file-input"
      type="file"
      multiple
      tabindex="-1"
      aria-hidden="true"
      onchange={handleFileInput}
      disabled={uploading}
    />
  </div>

  <!-- Drop-zone hint when empty -->
  {#if (localAttLoading || loadError) && localAtts.length === 0}
    <LoadState what="attachments" variant="compact" loading={localAttLoading} error={loadError} empty onretry={() => void loadAttachments()} />
  {:else if localAtts.length === 0 && !uploading}
    <div class="att-drop-hint">
      Drop files here, choose File, or paste a screenshot (⌘⌃⇧4)
    </div>
  {/if}

  <!-- Uploading indicator -->
  {#if uploading}
    <div class="att-uploading">Uploading…</div>
  {/if}

  <!-- Attachment list -->
  {#if localAtts.length > 0}
    {#if loadError}
      <LoadState what="attachments" variant="compact" loading={localAttLoading} error={loadError} onretry={() => void loadAttachments()} />
    {/if}
    <div class="att-list">
      {#each localAtts as att (att.id)}
        <div class="att-item">
          <!-- Name + meta -->
          <div class="att-meta-row">
            <span class="att-fname" title={att.filename}>{att.filename}</span>
            <span class="att-size">{formatBytes(att.size_bytes)}</span>
            {#if att.kind && att.kind !== 'image'}
              <span class="att-kind-badge">{kindLabel(att.kind)}</span>
            {/if}
          </div>

          <!-- Preview area -->
          {#if att.mime.startsWith('image/')}
            {@const previewSrc = atts.thumbs[att.id] ?? atts.urls[att.id]}
            <div class="att-preview" use:observeThumb={att.id}>
              {#if previewSrc}
                <img
                  class="att-img"
                  src={previewSrc}
                  alt={att.filename}
                />
              {:else if atts.loading[att.id]}
                <Skeleton rows={1} height={64} label="the preview" />
              {:else if atts.errors[att.id]}
                <LoadState
                  what={att.filename}
                  error={atts.errors[att.id]}
                  empty
                  onretry={() => loadAttThumb(att.id)}
                />
              {:else}
                <button
                  class="att-load-btn"
                  onclick={() => loadAttThumb(att.id)}
                >
                  Load preview
                </button>
              {/if}
            </div>
          {:else if att.mime === 'application/pdf'}
            <div class="att-preview att-pdf-wrap">
              {#if atts.urls[att.id]}
                <iframe
                  class="att-pdf"
                  src={atts.urls[att.id]}
                  title={att.filename}
                  sandbox="allow-scripts allow-same-origin"
                ></iframe>
              {:else if atts.errors[att.id]}
                <LoadState
                  what={att.filename}
                  error={atts.errors[att.id]}
                  empty
                  onretry={() => loadAttUrl(att.id)}
                />
              {:else}
                <button
                  class="att-load-btn"
                  onclick={() => loadAttUrl(att.id)}
                  disabled={atts.loading[att.id]}
                >
                  {atts.loading[att.id] ? 'Loading preview…' : 'Preview PDF'}
                </button>
              {/if}
            </div>
          {:else}
            <!-- Non-image, non-PDF: file chip + download -->
            <div class="att-file-chip">
              <span class="att-chip-icon" aria-hidden="true"><Icon name="file" size={14} /></span>
              <span class="att-chip-name">{att.filename}</span>
              {#if atts.urls[att.id]}
                <a
                  class="att-dl-link"
                  href={atts.urls[att.id]}
                  download={att.filename}
                  onclick={downloadLink}
                >Download</a>
              {:else if !atts.errors[att.id]}
                <button
                  class="att-load-btn"
                  onclick={() => loadAttUrl(att.id)}
                  disabled={atts.loading[att.id]}
                >
                  {atts.loading[att.id] ? 'Preparing…' : 'Download'}
                </button>
              {/if}
            </div>
            {#if atts.errors[att.id]}
              <LoadState
                what={att.filename}
                error={atts.errors[att.id]}
                empty
                onretry={() => loadAttUrl(att.id)}
              />
            {/if}
          {/if}

          <!-- Action row -->
          <div class="att-action-row">
            {#if att.kind !== 'mockup'}
              <button
                class="att-action-btn"
                onclick={() => markAsMockup(att)}
                title="Mark as mockup"
              >Mark as mockup</button>
            {:else}
              <span class="att-kind-badge mockup-badge">mockup</span>
            {/if}
            <button
              class="att-action-btn att-delete-btn"
              onclick={() => deleteAtt(att)}
              title="Delete attachment"
              aria-label="Delete {att.filename}"
            >Delete</button>
          </div>
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .att-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    margin-top: 12px;
    background: var(--surface);
    transition: border-color var(--dur-fast), background var(--dur-fast);
  }
  .att-panel.drag-over {
    border-color: var(--accent);
    background: var(--accent-faint);
  }

  .att-header-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
  }
  .att-panel-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .att-file-input {
    display: none;
  }

  .att-uploading {
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-style: italic;
    padding: 4px 0;
  }
  .att-drop-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: center;
    padding: 10px 0;
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
  }

  .att-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .att-item {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px 10px;
    background: var(--bg);
  }
  .att-meta-row {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }
  .att-fname {
    font-size: var(--fs-s);
    font-weight: 500;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
  }
  .att-size {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .att-kind-badge {
    font-size: var(--fs-xs);
    padding: 1px 4px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
    border: 1px solid var(--accent-soft-strong);
    flex-shrink: 0;
  }
  .mockup-badge {
    background: color-mix(in srgb, var(--warning) 14%, transparent);
    color: var(--warning);
    border-color: color-mix(in srgb, var(--warning) 28%, transparent);
  }

  /* Preview containers */
  .att-preview {
    margin: 6px 0 4px;
    min-height: 40px;
  }
  .att-img {
    max-width: 100%;
    max-height: 200px;
    border-radius: var(--radius-s);
    object-fit: contain;
    display: block;
  }
  .att-pdf-wrap {
    height: 200px;
  }
  .att-pdf {
    width: 100%;
    height: 100%;
    border: none;
    border-radius: var(--radius-s);
  }
  .att-load-btn {
    font-size: var(--fs-xs);
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .att-load-btn:hover {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .att-load-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }

  /* File chip for non-image, non-PDF */
  .att-file-chip {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 0;
  }
  .att-chip-icon {
    display: inline-flex;
    align-items: center;
    color: var(--text-dim);
  }
  .att-chip-name {
    font-size: var(--fs-s);
    color: var(--text-dim);
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .att-dl-link {
    font-size: var(--fs-xs);
    color: var(--accent-text);
    text-decoration: underline;
    cursor: pointer;
    flex-shrink: 0;
  }

  /* Action row */
  .att-action-row {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 4px;
  }
  .att-action-btn {
    font-size: var(--fs-xs);
    padding: 2px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    transition: border-color var(--dur-fast), color var(--dur-fast);
  }
  .att-action-btn:hover {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .att-delete-btn:hover {
    border-color: var(--danger);
    color: var(--danger);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .att-load-btn,
    .att-action-btn {
      min-height: var(--hit-min);
      padding: 6px 10px;
    }
  }
</style>
