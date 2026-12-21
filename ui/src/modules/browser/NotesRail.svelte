<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The marks list — the body of the Browser's "Marks" Detail pane: one row
  // per DOM annotation ("mark") on the currently-open page, newest last. A thin renderer over `browser.annotations` — mutation
  // (edit comment / delete / send-to-session) goes through the `browser`
  // store, never the API module directly (matches the scheduledTasks /
  // runWithOtto convention). Live rows arrive via the `browser_annotation_added`
  // WS event, which the store applies in place — no polling here.

  import { tick } from 'svelte';
  import type { BrowserAnnotation, BrowserPage } from '../../lib/api/types';
  import { focusAppContent } from '../../lib/announce.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SendToSession from './SendToSession.svelte';
  import * as browserApi from '../../lib/api/browser';
  import { ws } from '../../lib/stores/workspace.svelte';
  import {
    buildVaultNoteFromSelectedMarks,
    detectFrameContext,
    groupUnresolvedByDomain,
    loadAnnotationFrameMeta,
    removeAnnotationFrameMeta,
  } from './annotationTools';
  import type { ReaderMarkResolution } from './ReaderView.svelte';
  import {
    compareExcerptAgainstPage,
    formatProvenanceAttribution,
    readAnnotationProvenance,
    readPageProvenance,
    removeImmutableProvenance,
    shortDigest,
    type ProvenanceComparison,
  } from './provenance';

  let {
    annotations,
    liveMode = false,
    remote = false,
    currentPage = null,
    workspaceUnresolvedIds,
    getSelectorText,
    getMarkResolutions,
    onfocusmark,
    onnavigateurl,
    onexportvault,
    onexportselected,
  }: {
    annotations: BrowserAnnotation[];
    /** True when rendered beside a live tab (tailors the empty-state hint). */
    liveMode?: boolean;
    /** A streamed (remote Chromium) tab: marks come from the page inspector. */
    remote?: boolean;
    /** Active reader page for live provenance drift & diff comparison (OT-23.01). */
    currentPage?: BrowserPage | null;
    /** Workspace-wide unresolved mark IDs recorded across visited URLs (OT-23.08). */
    workspaceUnresolvedIds?: ReadonlySet<string>;
    /** Optional reader DOM lookup for the current text of a saved selector. */
    getSelectorText?: (selector: string) => string | null;
    /** Optional reader or live resolution diagnostics (OT-23.06/07/08/26). */
    getMarkResolutions?: () => Record<string, ReaderMarkResolution>;
    /** Jump to the marked element in the page. */
    onfocusmark?: (selector: string) => void;
    /** Navigate to an unresolved mark's originating page URL (OT-23.08). */
    onnavigateurl?: (url: string) => void;
    /** Export synthesized Vault markdown for selected marks (legacy fallback). */
    onexportvault?: (anchor: HTMLElement, url: string, markdown: string) => Promise<void>;
    /** Export ONLY the selected annotation IDs to a single Vault note (OT-23.09). */
    onexportselected?: (anchor: HTMLElement, url: string, selectedIds: string[], summary: string) => Promise<void>;
  } = $props();

  let expandedDiffIds = $state<Record<string, boolean>>({});
  let expandedLiveDomIds = $state<Record<string, boolean>>({});
  let selectedIds = $state<Record<string, boolean>>({});
  let groupUnresolved = $state(false);
  let workspaceAnnotations = $state.raw<BrowserAnnotation[]>([]);
  const currentPageProv = $derived(readPageProvenance(currentPage));
  const resolutions = $derived(getMarkResolutions?.() ?? {});

  // Drop stale mark selections whenever the active page URL changes.
  let lastNotesUrl = '';
  $effect(() => {
    const url = currentPage?.url ?? browser.activeTab?.url ?? '';
    if (lastNotesUrl && lastNotesUrl !== url) {
      selectedIds = {};
      expandedLiveDomIds = {};
    }
    lastNotesUrl = url;
  });

  // Load all workspace annotations when workspace-wide unresolved marks exist
  // or when the user opens the Unresolved grouped view (OT-23.08).
  $effect(() => {
    const wid = ws.currentId;
    const hasWorkspaceUnresolved = (workspaceUnresolvedIds?.size ?? 0) > 0;
    if (!wid || (!groupUnresolved && !hasWorkspaceUnresolved)) return;
    let canceled = false;
    void browserApi
      .listAnnotations(wid)
      .then((all) => {
        if (!canceled) workspaceAnnotations = all;
      })
      .catch(() => {});
    return () => {
      canceled = true;
    };
  });

  const unresolvedIdSet = $derived.by(() => {
    const set = new Set<string>(workspaceUnresolvedIds ?? []);
    for (const a of annotations) {
      const r = resolutions[a.id];
      if (r && r.reanchor.status === 'unresolved') set.add(a.id);
    }
    return set;
  });

  const allKnownAnnotations = $derived.by(() => {
    if (workspaceAnnotations.length === 0) return annotations;
    const byId = new Map<string, BrowserAnnotation>();
    for (const a of workspaceAnnotations) byId.set(a.id, a);
    for (const a of annotations) byId.set(a.id, a);
    return Array.from(byId.values());
  });

  const unresolvedGroups = $derived(groupUnresolvedByDomain(allKnownAnnotations, unresolvedIdSet));
  const chosenMarkIds = $derived(
    annotations.filter((a) => selectedIds[a.id]).map((a) => a.id),
  );

  function toggleSelected(id: string): void {
    selectedIds = { ...selectedIds, [id]: !selectedIds[id] };
  }

  function toggleLiveDom(id: string): void {
    expandedLiveDomIds = { ...expandedLiveDomIds, [id]: !expandedLiveDomIds[id] };
  }

  async function exportSelectedMarks(e: MouseEvent): Promise<void> {
    const anchor = e.currentTarget as HTMLElement;
    const ids = chosenMarkIds.length > 0 ? chosenMarkIds : annotations.map((a) => a.id);
    const activeUrl = currentPage?.url || annotations[0]?.url || '';
    const exported = buildVaultNoteFromSelectedMarks({
      noteTitle: currentPage?.title ? `${currentPage.title} — Research Marks` : 'Browser Research Marks',
      selectedIds: ids,
      annotations,
      activePageUrl: currentPage?.url,
      allowCrossPage: !currentPage?.url,
    });
    if (exported.exportedCount === 0) {
      toasts.warn('No marks selected for this page');
      return;
    }
    // OT-23.09: Prefer the explicit selected-IDs Vault path so ONLY the selected
    // marks are persisted once and omitted marks are excluded.
    if (onexportselected && activeUrl) {
      const scopedIds = annotations
        .filter((a) => ids.includes(a.id) && (!currentPage?.url || a.url === currentPage.url))
        .map((a) => a.id);
      const pageSummary = browser.summary || currentPage?.markdown?.slice(0, 2000) || `Selected marks from ${activeUrl}`;
      await onexportselected(anchor, activeUrl, scopedIds, pageSummary);
    } else if (onexportvault && activeUrl) {
      await onexportvault(anchor, activeUrl, exported.markdown);
    } else {
      await copyWithToast(exported.markdown, `${plural(exported.exportedCount, 'mark')} Vault note`);
    }
  }

  function formatCapturedAt(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso.slice(0, 16);
    return d.toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  }

  function provenanceCheck(a: BrowserAnnotation): {
    prov: ReturnType<typeof readAnnotationProvenance>;
    comparison: ProvenanceComparison | null;
  } {
    const prov = readAnnotationProvenance(a);
    if (!currentPage || !currentPageProv || currentPage.url !== a.url) {
      return { prov, comparison: null };
    }
    const comparison = compareExcerptAgainstPage(
      prov,
      currentPage.markdown || '',
      currentPageProv.fetched_at,
      {
        currentContentSha256: currentPageProv.content_sha256,
        currentSelectorText: getSelectorText?.(a.selector) ?? null,
      },
    );
    return { prov, comparison };
  }

  function toggleDiff(id: string): void {
    expandedDiffIds = { ...expandedDiffIds, [id]: !expandedDiffIds[id] };
  }

  let railEl = $state<HTMLDivElement | null>(null);
  let editAreaEl = $state<HTMLTextAreaElement | null>(null);
  let editingId = $state<string | null>(null);
  let editText = $state('');
  let savingEdit = $state(false);

  async function startEdit(a: BrowserAnnotation): Promise<void> {
    editingId = a.id;
    editText = a.comment;
    await tick();
    editAreaEl?.focus({ preventScroll: true });
  }

  async function focusEditButtonFor(id: string): Promise<void> {
    await tick();
    railEl?.querySelector<HTMLButtonElement>(`li[data-mark-id="${CSS.escape(id)}"] .edit-btn`)?.focus();
  }

  async function saveEdit(id: string): Promise<void> {
    if (savingEdit) return;
    savingEdit = true;
    try {
      await browser.updateAnnotationComment(id, editText);
      editingId = null;
      await focusEditButtonFor(id);
    } catch (e) {
      toastError('Couldn’t update note', e);
    } finally {
      savingEdit = false;
    }
  }

  function cancelEdit(): void {
    const id = editingId;
    editingId = null;
    if (id) void focusEditButtonFor(id);
  }

  async function remove(id: string): Promise<boolean> {
    const mark = annotations.find(a => a.id === id);
    if (!mark || !await confirmer.ask(`Delete this mark and its note? “${mark.text.slice(0, 180)}”`, { title: 'Delete mark', confirmLabel: 'Delete mark', danger: true })) return false;
    if (!annotations.some(a => a.id === id)) return false;
    try {
      await browser.deleteAnnotation(id);
      removeImmutableProvenance(mark.workspace_id, id);
      removeAnnotationFrameMeta(mark.workspace_id, id);
      return true;
    } catch (e) {
      toastError('Couldn’t delete mark', e);
      return false;
    }
  }

  async function removeAndFocus(id: string, idx: number): Promise<void> {
    const deleted = await remove(id);
    if (!deleted) return;
    await tick();
    const rows = railEl?.querySelectorAll<HTMLLIElement>('.nr-row');
    if (rows && rows.length > 0) {
      const targetRow = rows[Math.min(idx, rows.length - 1)];
      targetRow?.querySelector<HTMLButtonElement>('.actions button')?.focus();
    } else {
      void focusAppContent();
    }
  }
</script>

<div class="notes-rail" bind:this={railEl}>

  {#if annotations.length > 0 || unresolvedGroups.length > 0}
    <div class="nr-toolbar">
      {#if annotations.length > 0}
        <button
          type="button"
          class="btn small"
          onclick={(e) => void exportSelectedMarks(e)}
          title="Export selected marks to a single referenced Vault note"
          data-testid="marks-export-vault-btn"
        >
          <Icon name="note" size={12} />
          <span>Export {chosenMarkIds.length > 0 ? chosenMarkIds.length : annotations.length} to Vault</span>
        </button>
      {/if}
      {#if unresolvedGroups.length > 0}
        <button
          type="button"
          class="btn small"
          aria-pressed={groupUnresolved}
          onclick={() => (groupUnresolved = !groupUnresolved)}
          data-testid="marks-unresolved-group-btn"
        >
          <span>{groupUnresolved ? 'Show page marks' : `Unresolved (${unresolvedIdSet.size})`}</span>
        </button>
      {/if}
    </div>
  {/if}

  {#if groupUnresolved && unresolvedGroups.length > 0}
    <div class="nr-domain-groups" data-testid="marks-unresolved-by-domain">
      {#each unresolvedGroups as grp (grp.domain)}
        <div class="nr-domain-group">
          <div class="nr-domain-head">
            <strong>{grp.domain}</strong>
            <span class="prov-date">{plural(grp.count, 'unresolved mark')}</span>
          </div>
          <ul class="list">
            {#each grp.annotations as a (a.id)}
              <li class="nr-row" data-mark-id={a.id}>
                <div class="body">
                  {#if onnavigateurl && a.url !== (currentPage?.url || browser.activeTab?.url)}
                    <button
                      type="button"
                      class="excerpt excerpt-btn"
                      onclick={() => onnavigateurl?.(a.url)}
                      title={`Open ${a.url}`}
                    >{a.text}</button>
                  {:else}
                    <p class="excerpt">{a.text}</p>
                  {/if}
                  <span class="prov-date" dir="ltr">{a.url}</span>
                </div>
              </li>
            {/each}
          </ul>
        </div>
      {/each}
    </div>
  {:else if annotations.length === 0}
    <p class="empty">
      {#if remote}
        No marks yet. Open the page inspector from ⋯, pick an element, then choose Mark element.
      {:else if liveMode}
        No marks yet. Turn on the target picker in the toolbar, then click an element on the page to mark it.
      {:else}
        No marks yet. Turn on Mark passage above the page, then click a passage to mark it.
      {/if}
    </p>
  {:else}
    <ul class="list">
      {#each annotations as a, idx (a.id)}
        {@const meta = provenanceCheck(a)}
        {@const res = resolutions[a.id]}
        {@const storedFrame = loadAnnotationFrameMeta(a.workspace_id, a.id)}
        {@const frameInfo = detectFrameContext({
          selector: a.selector,
          pageUrl: a.url,
          frameUrl: storedFrame?.frameUrl,
          frameName: storedFrame?.frameName,
          inaccessible: storedFrame?.inaccessible,
        })}
        <li class="nr-row" data-mark-id={a.id}>
          <input
            type="checkbox"
            class="nr-check"
            checked={!!selectedIds[a.id]}
            onchange={() => toggleSelected(a.id)}
            aria-label="Select mark for Vault export"
          />
          <span class="swatch" style:background={a.color || 'var(--warning)'}></span>
          <div class="body">
            {#if onfocusmark}
              <button
                type="button"
                class="excerpt excerpt-btn"
                onclick={() => onfocusmark?.(res?.reanchor.resolvedSelector || a.selector)}
                title="Jump to marked passage"
              >{a.text}</button>
            {:else}
              <p class="excerpt">{a.text}</p>
            {/if}
            <div class="prov-row" title={formatProvenanceAttribution(meta.prov)} data-testid="mark-provenance">
              <span class="prov-date">Saved {formatCapturedAt(meta.prov.fetched_at)}</span>
              <span class="prov-hash">#{shortDigest(meta.prov.content_sha256, 8)}</span>
              {#if frameInfo.isInFrame}
                <span class="prov-pill warn" data-testid="mark-frame-indicator">{frameInfo.label}</span>
              {/if}
              {#if res?.multiMatch.ambiguousMultiMatch}
                <span class="prov-pill changed" title={res.multiMatch.notification ?? ''} data-testid="mark-multimatch-indicator">
                  Matches {res.multiMatch.matchCount} elements
                </span>
              {/if}
              {#if res?.reanchor.status === 'reanchored'}
                <span class="prov-pill ok" data-testid="mark-reanchored-indicator">
                  Re-anchored ({res.reanchor.confidence}%)
                </span>
              {:else if res?.reanchor.status === 'unresolved'}
                <span class="prov-pill changed" data-testid="mark-unresolved-indicator">Unresolved</span>
              {/if}
              {#if meta.comparison?.status === 'verified'}
                <span class="prov-pill ok">Verified</span>
              {:else if meta.comparison?.status === 'page_changed_quote_intact'}
                <span class="prov-pill warn">Page updated</span>
              {:else if meta.comparison?.status === 'excerpt_changed'}
                <span class="prov-pill changed">Source changed</span>
                <button
                  type="button"
                  class="prov-diff-btn"
                  aria-expanded={!!expandedDiffIds[a.id]}
                  onclick={() => toggleDiff(a.id)}
                >{expandedDiffIds[a.id] ? 'Hide diff' : 'View diff'}</button>
              {/if}
              {#if res?.liveComparison.boundToActivePage}
                <button
                  type="button"
                  class="prov-diff-btn"
                  aria-expanded={!!expandedLiveDomIds[a.id]}
                  onclick={() => toggleLiveDom(a.id)}
                  data-testid="mark-live-compare-btn"
                >{expandedLiveDomIds[a.id] ? 'Hide DOM' : 'Compare DOM'}</button>
              {/if}
            </div>
            {#if res?.multiMatch.ambiguousMultiMatch && res.multiMatch.previews.length > 0}
              <div class="prov-diff" data-testid="mark-multimatch-previews">
                <div class="prov-diff-meta">{res.multiMatch.notification}</div>
                {#each res.multiMatch.previews as prev, pIdx (pIdx)}
                  <div class="prov-diff-line">{pIdx + 1}. {prev}</div>
                {/each}
              </div>
            {/if}
            {#if expandedLiveDomIds[a.id] && res?.liveComparison}
              <div class="prov-diff" data-testid="mark-live-compare-panel">
                <div class="prov-diff-meta">
                  Reader vs live DOM ({res.liveComparison.status}{res.liveComparison.liveTag ? ` · <${res.liveComparison.liveTag}>` : ''})
                </div>
                {#if res.liveComparison.status === 'unavailable'}
                  <div class="prov-diff-line">Live DOM element is unavailable for comparison on this page.</div>
                {:else if res.liveComparison.status === 'missing_in_live'}
                  <div class="prov-diff-line">Saved selector did not match any element in the live DOM.</div>
                {:else if res.liveComparison.diffLines.length === 0}
                  <div class="prov-diff-line">Reader selection matches the live DOM element verbatim.</div>
                {:else}
                  {#each res.liveComparison.diffLines as line, lIdx (lIdx)}
                    <div
                      class="prov-diff-line"
                      class:removed={line.startsWith('- ')}
                      class:added={line.startsWith('+ ')}
                    >{line}</div>
                  {/each}
                {/if}
              </div>
            {/if}
            {#if meta.comparison?.status === 'excerpt_changed' && expandedDiffIds[a.id]}
              <div class="prov-diff" data-testid="mark-provenance-diff">
                <div class="prov-diff-meta">
                  Saved {formatCapturedAt(meta.comparison.saved_fetched_at)} vs current {formatCapturedAt(meta.comparison.current_fetched_at)}
                </div>
                {#each meta.comparison.diff_lines as line, lineIdx (lineIdx)}
                  <div
                    class="prov-diff-line"
                    class:removed={line.startsWith('- ')}
                    class:added={line.startsWith('+ ')}
                  >{line}</div>
                {/each}
              </div>
            {/if}
            {#if editingId === a.id}
              <div class="edit">
                <textarea dir="auto"
                  bind:this={editAreaEl}
                  bind:value={editText}
                  placeholder="Check this claim against the spec"
                  aria-label="Note for this mark"
                  rows="2"
                  onkeydown={(e) => {
                    if (e.key === 'Escape') { e.preventDefault(); cancelEdit(); }
                    else if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void saveEdit(a.id); }
                  }}
                ></textarea>
                <div class="edit-actions">
                  <button class="btn small" onclick={cancelEdit} disabled={savingEdit}>Cancel</button>
                  <button class="btn small primary" onclick={() => saveEdit(a.id)} disabled={savingEdit} title="Save note (⌘↩)">
                    {savingEdit ? 'Saving…' : 'Save note'}
                  </button>
                </div>
              </div>
            {:else if a.comment}
              <p class="comment">{a.comment}</p>
            {/if}
          </div>
          <div class="actions">
            {#if editingId !== a.id}
              <button class="icon-btn edit-btn" title="Edit note" aria-label="Edit note" onclick={() => void startEdit(a)}>
                <Icon name="edit" size={12} />
              </button>
            {/if}
            <SendToSession annotationId={a.id} />
            <button class="icon-btn" title="Delete mark" aria-label="Delete mark" onclick={() => void removeAndFocus(a.id, idx)}>
              <Icon name="trash" size={12} />
            </button>
          </div>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .notes-rail {
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .nr-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    flex-wrap: wrap;
  }
  .nr-check {
    margin-block-start: 4px;
    flex-shrink: 0;
  }
  .nr-domain-groups {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .nr-domain-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-block: 4px;
    font-size: var(--fs-xs);
  }
  .nr-domain-head strong {
    font-weight: 600;
    color: var(--text);
  }
  .empty {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    padding: 8px 2px;
    line-height: 1.5;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    border-block-start: 1px solid var(--separator);
  }
  .nr-row {
    display: flex;
    gap: 6px;
    padding: 10px 4px;
    border-block-end: 1px solid var(--separator);
  }
  .nr-row:focus-within { background: var(--accent-soft); }
  .nr-row:focus-within .excerpt-btn { color: var(--accent-text); }
  .swatch {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    margin-top: 6px;
    flex-shrink: 0;
  }
  .body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .excerpt {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text);
    overflow: hidden;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
  }
  .excerpt-btn {
    padding: 0;
    border: none;
    background: none;
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .excerpt-btn:hover {
    color: var(--accent-text);
  }
  .comment {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    white-space: pre-wrap;
  }
  .prov-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .prov-hash {
    font-family: var(--font-mono);
  }
  .prov-pill {
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    font-weight: 500;
  }
  .prov-pill.ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .prov-pill.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .prov-pill.changed {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .prov-diff-btn {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
  }
  .prov-diff {
    margin-block-start: 2px;
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .prov-diff-meta {
    font-family: inherit;
    color: var(--text-dim);
    margin-block-end: 2px;
  }
  .prov-diff-line {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    padding-inline: 4px;
    border-radius: var(--radius-s);
  }
  .prov-diff-line.removed {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .prov-diff-line.added {
    background: var(--success-soft);
    color: var(--success);
  }
  .edit {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .edit textarea {
    width: 100%;
    box-sizing: border-box;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 6px 8px;
    font: inherit;
    font-size: var(--fs-s);
    resize: vertical;
  }
  .edit-actions {
    display: flex;
    justify-content: flex-end;
    gap: 4px;
  }
  .actions {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex-shrink: 0;
  }
  .actions :global(.icon-btn) {
    width: 24px;
    height: 24px;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .actions :global(.icon-btn) { min-width: 36px; min-height: 36px; }
  }
</style>
