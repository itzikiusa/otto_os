<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The marks list — the body of the Browser's "Marks" Detail pane: one row
  // per DOM annotation ("mark") on the currently-open page, newest last. A thin renderer over `browser.annotations` — mutation
  // (edit comment / delete / send-to-session) goes through the `browser`
  // store, never the API module directly (matches the scheduledTasks /
  // runWithOtto convention). Live rows arrive via the `browser_annotation_added`
  // WS event, which the store applies in place — no polling here.

  import { tick } from 'svelte';
  import type { BrowserAnnotation } from '../../lib/api/types';
  import { focusAppContent } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import { browser } from '../../lib/stores/browser.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { editedRow } from '../../lib/heldRow.svelte';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SendToSession from './SendToSession.svelte';

  let {
    annotations,
    liveMode = false,
    remote = false,
    onfocusmark,
  }: {
    annotations: BrowserAnnotation[];
    /** True when rendered beside a live tab (tailors the empty-state hint). */
    liveMode?: boolean;
    /** A streamed (remote Chromium) tab: marks come from the page inspector. */
    remote?: boolean;
    /** Jump to the marked element in the page. */
    onfocusmark?: (selector: string) => void;
  } = $props();

  let railEl = $state<HTMLDivElement | null>(null);
  let editAreaEl = $state<HTMLTextAreaElement | null>(null);
  let editingId = $state<string | null>(null);
  let editText = $state('');
  let savingEdit = $state(false);

  // A mark edited or deleted in another window while its note is open here:
  // the typed text stays, with one line saying so.
  let editInitial = '', editUrl = '';
  const pageUrl = $derived(browser.activeTab?.url ?? '');
  const edited = editedRow({
    rows: () => annotations,
    id: () => (pageUrl === editUrl ? editingId : null),
    text: (a) => a.comment,
    dirty: () => editText !== editInitial || savingEdit,
    refill: (a) => { editText = editInitial = a.comment; },
    close: () => { editingId = null; },
  });

  async function startEdit(a: BrowserAnnotation): Promise<void> {
    editUrl = pageUrl;
    editingId = a.id;
    editText = editInitial = a.comment;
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

  {#if edited.rows.length === 0}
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
      {#each edited.rows as a, idx (a.id)}
        <li class="nr-row" data-mark-id={a.id}>
          <span class="swatch" style:background={a.color || 'var(--warning)'}></span>
          <div class="body">
            {#if onfocusmark}
              <button
                type="button"
                class="excerpt excerpt-btn"
                onclick={() => onfocusmark?.(a.selector)}
                title="Jump to marked passage"
              >{a.text}</button>
            {:else}
              <p class="excerpt">{a.text}</p>
            {/if}
            {#if editingId === a.id}
              <div class="edit">
                <textarea dir="auto" class="grow" style:--min-rows={3}
                  bind:this={editAreaEl}
                  bind:value={editText}
                  placeholder="Check this claim against the spec"
                  aria-label="Note for this mark"
                  onkeydown={(e) => {
                    if (e.key === 'Escape') { e.preventDefault(); cancelEdit(); }
                    else if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void saveEdit(a.id); }
                  }}
                ></textarea>
                <ChangedElsewhere change={edited.change} noun="mark" />
                <div class="edit-actions">
                  <button class="btn small" onclick={cancelEdit} disabled={savingEdit}>Cancel</button>
                  <button class="btn small primary" onclick={() => saveEdit(a.id)} disabled={savingEdit || edited.change === 'deleted'} title="Save note (⌘↩)">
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
    border: 1px solid var(--control-border);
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
