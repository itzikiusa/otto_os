<script lang="ts">
  // Notes tab — list, add, edit, delete internal notes for the selected story.
  import { rel } from '../../lib/stores/now.svelte';
  import { toastError } from '../../lib/toastError';
  import { router } from '../../lib/router.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { renderMarkdown } from '../../lib/md';
  import { confirmer } from '../../lib/confirm.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';
  import { editedRow } from '../../lib/heldRow.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { focusFirstField, refocusEditTrigger } from '../../lib/inlineEdit';
  import type { ProductNote, NewNoteReq } from './types';

  // ── Load notes when story is selected / changes ────────────────────────────
  // A failed load shows inline with Retry — never as "No notes yet".
  let loadError = $state<string | null>(null);
  let notesReqId = 0;
  async function load(): Promise<void> {
    const reqId = typeof notesReqId === 'number' ? ++notesReqId : 0;
    const isLatest = () => typeof notesReqId !== 'number' || reqId === notesReqId;
    const owns = product.captureSelection();
    try {
      await product.loadNotes();
      if (isLatest() && owns()) loadError = null;
    } catch (e) {
      if (isLatest() && owns()) loadError = loadErrorText(e);
    }
  }
  $effect(() => {
    product.selectedId;
    if (product.selectedId) {
      void load();
    }
  });
  $effect(() => product.onSync(() => product.loadNotes(true)));

  // ── Add note form ──────────────────────────────────────────────────────────
  let addOpen = $state(false);
  let newBody = $state('');
  let newSection = $state('');
  let addWorking = $state(false);

  let addOwner: (() => boolean) | null = null;
  function openAdd(): void {
    addOwner = product.captureSelection();
    addWorking = false;
    addOpen = true;
    newBody = '';
    newSection = '';
  }
  function closeAdd(): void {
    if (addWorking) return;
    addOwner = null;
    addOpen = false;
  }

  // ── Inline edit state ──────────────────────────────────────────────────────
  let editingId = $state<string | null>(null);
  let editBody = $state('');
  let editInitial = $state('');
  const edited = editedRow({
    rows: () => product.notes,
    id: () => editingId,
    text: (n) => n.body,
    dirty: () => editBody !== editInitial || savingId === editingId,
    refill: (n) => { editBody = editInitial = n.body; },
    close: () => { editingId = null; },
  });

  $effect(() => {
    product.selectedId;
    loadError = null;
    addWorking = false;
    addOpen = false;
    addOwner = null;
    editingId = null;
    editBody = '';
    editInitial = '';
  });

  async function approveNoteLeave(): Promise<boolean> {
    if (addWorking || (savingId && savingId === editingId)) return false;
    if (!(editingId && editBody !== editInitial) && !(addOpen && (newBody || newSection))) return true;
    const owns = product.captureSelection();
    const discard = await confirmer.ask('Discard your unsaved note changes?', {
      title: 'Discard note edits?', confirmLabel: 'Discard', cancelLabel: 'Keep editing', danger: true,
    });
    if (!discard || !owns()) return false;
    editingId = null;
    closeAdd();
    return true;
  }
  const noteDirty = () => !!(editingId && editBody !== editInitial) || !!(addOpen && (newBody || newSection));
  $effect(() => product.registerDraftLeave(approveNoteLeave, noteDirty));
  $effect(() => router.guard(approveNoteLeave));

  async function startEdit(n: ProductNote): Promise<void> {
    const owns = product.captureSelection();
    if (editingId !== n.id && !(await approveNoteLeave())) return;
    if (!owns()) return;
    editingId = n.id;
    editBody = n.body;
    editInitial = n.body;
  }
  // Inline-edit focus contract (lib/inlineEdit.ts): the editor takes focus on
  // open; Cancel and a successful save hand it back to the note's Edit button.
  function cancelEdit(): void {
    const id = editingId;
    editingId = null;
    editInitial = '';
    if (id) void refocusEditTrigger(`note-${id}`);
  }

  // ── Busy flags ─────────────────────────────────────────────────────────────
  let savingId = $state<string | null>(null);
  let deletingId = $state<string | null>(null);

  // ── Actions ─────────────────────────────────────────────────────────────────

  async function addNote(): Promise<void> {
    const body = newBody.trim(), owns = addOwner;
    if (!body || addWorking || !owns?.()) return;
    addWorking = true;
    try {
      const req: NewNoteReq = {
        body,
        section: newSection.trim() || null,
      };
      await product.addNote(req);
      if (!owns() || addOwner !== owns) return;
      addOpen = false;
      toasts.success('Note added');
    } catch (e) {
      if (owns() && addOwner === owns) toastError('Couldn’t add note', e);
    } finally {
      if (addOwner === owns) addWorking = false;
    }
  }

  async function saveEdit(nid: string): Promise<void> {
    const body = editBody.trim();
    if (!body) return;
    savingId = nid;
    try {
      await product.updateNote(nid, { body });
      if (editingId === nid) {
        editingId = null;
        editInitial = '';
        void refocusEditTrigger(`note-${nid}`);
      }
    } catch (e) {
      toastError('Couldn’t save note', e);
    } finally {
      if (savingId === nid) savingId = null;
    }
  }

  async function deleteNote(n: ProductNote): Promise<void> {
    const owns = product.captureSelection();
    const preview = n.body.length > 80 ? n.body.slice(0, 80) + '…' : n.body;
    if (!(await confirmer.ask(`Delete this note?\n\n“${preview}”`, { title: 'Delete note', confirmLabel: 'Delete', danger: true }))) return;
    if (!owns()) return;
    deletingId = n.id;
    try {
      await product.deleteNote(n.id);
    } catch (e) {
      toastError('Couldn’t delete note', e);
    } finally {
      if (deletingId === n.id) deletingId = null;
    }
  }

  // ── Helpers ────────────────────────────────────────────────────────────────

  function fmtDate(s: string): string {
    try { return rel(s); } catch { return s; }
  }
</script>

{#if !product.selectedId}
  <div class="muted">No story selected.</div>
{:else}
  <div class="ntab">

    <!-- ── Toolbar ──────────────────────────────────────────────────────────── -->
    <div class="toolbar">
      <span class="grow"></span>
      <button class="btn small primary" onclick={openAdd}><Icon name="plus" size={12} /> Add note</button>
    </div>

    <!-- ── Notes list ───────────────────────────────────────────────────────── -->
    <!-- A failed refresh keeps the notes on screen with a stale bar (LoadState). -->
    <LoadState what="notes" loading={product.loadingNotes} error={loadError} empty={edited.rows.length === 0} onretry={() => void load()}>
      {#snippet emptyView()}
        <div class="muted">No notes yet. Use Add note to capture a thought.</div>
      {/snippet}
        <div class="n-list">
          {#each edited.rows as n (n.id)}
            <div class="n-card">

              <!-- Card header: section chip + meta + actions -->
              <div class="n-header">
                <div class="n-meta-row">
                  {#if n.section}
                    <span class="section-chip">{n.section}</span>
                  {/if}
                  <span class="n-meta" title={n.author_id ? `Author id: ${n.author_id}` : undefined}>{fmtDate(n.created_at)}</span>
                </div>
                {#if editingId !== n.id}
                  <div class="n-actions">
                    <button
                      class="btn small ghost"
                      onclick={() => startEdit(n)}
                      disabled={savingId === n.id || deletingId === n.id}
                      data-edit-for={`note-${n.id}`}
                      aria-label={`Edit note${n.section ? ` ${n.section}` : ''} from ${fmtDate(n.created_at)}`}
                      title="Edit"
                    >Edit</button>
                    <button
                      class="btn small danger"
                      onclick={() => deleteNote(n)}
                      disabled={savingId === n.id || deletingId === n.id}
                      title="Delete"
                    >
                      {deletingId === n.id ? 'Deleting…' : 'Delete'}
                    </button>
                  </div>
                {/if}
              </div>

              <!-- Body or inline edit -->
              {#if editingId === n.id}
                <div class="edit-wrap" use:focusFirstField>
                  <textarea dir="auto"
                    class="grow edit-text"
                    bind:value={editBody}
                    style:--min-rows={4}
                    aria-label="Note (Markdown)"
                    placeholder="e.g. **Decision:** limits are per brand, not per player"
                    disabled={savingId === n.id}
                  ></textarea>
                  <ChangedElsewhere change={edited.change} noun="note" />
                  <div class="edit-actions">
                    <button
                      class="btn small primary"
                      onclick={() => saveEdit(n.id)}
                      disabled={savingId === n.id || !editBody.trim() || edited.change === 'deleted'}
                    >
                      {savingId === n.id ? 'Saving…' : 'Save'}
                    </button>
                    <button
                      class="btn small ghost"
                      onclick={cancelEdit}
                      disabled={savingId === n.id}
                    >Cancel</button>
                  </div>
                </div>
              {:else}
                <div class="n-body md-body">{@html renderMarkdown(n.body)}</div>
              {/if}
            </div>
          {/each}
        </div>
    
    </LoadState>

    <!-- ── Add note modal ────────────────────────────────────────────────────── -->
    {#if addOpen}
      <Modal title="Add note" width={480} onclose={closeAdd}>
        <div class="nt-add-body">
          <label class="form-label">Note <span class="req">*</span>
            <textarea dir="auto"
              class="grow form-textarea"
              bind:value={newBody}
              style:--min-rows={5}
              placeholder="e.g. **Decision:** limits are per brand, not per player"
              disabled={addWorking}
            ></textarea>
          </label>
          <label class="form-label">Section (optional)
            <input dir="auto"
              class="form-input"
              bind:value={newSection}
              placeholder="e.g. scope, edge-cases, decisions"
              disabled={addWorking}
            />
          </label>
        </div>
        {#snippet footer()}
          <button class="btn" onclick={closeAdd} disabled={addWorking}>Cancel</button>
          <button
            class="btn primary"
            onclick={addNote}
            disabled={addWorking || !newBody.trim()}
          >
            {addWorking ? 'Adding…' : 'Add note'}
          </button>
        {/snippet}
      </Modal>
    {/if}
  </div>
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }

  .ntab {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 860px;
    width: 100%;
    position: relative;
  }

  /* ── Toolbar ─────────────────────────────────────────────────────── */
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--border);
  }
  .grow:not(textarea) {
    flex: 1;
  }

  /* ── Notes list ──────────────────────────────────────────────────── */
  .n-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .n-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 8px;
    transition: border-color var(--dur-fast);
  }
  .n-card:hover {
    border-color: color-mix(in srgb, var(--accent) 30%, var(--border));
  }

  .n-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
  .n-meta-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    flex: 1;
  }
  .section-chip {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .n-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .n-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }

  /* ── Inline edit ─────────────────────────────────────────────────── */
  .edit-wrap {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .edit-text {
    width: 100%;
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    resize: vertical;
    font-family: inherit;
    line-height: 1.4;
  }
  .edit-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  /* ── Add note modal ──────────────────────────────────────────────── */
  .nt-add-body {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .form-label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .req {
    color: var(--danger);
    font-weight: 600;
  }
  .form-textarea,
  .form-input {
    width: 100%;
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-family: inherit;
    resize: vertical;
    line-height: 1.4;
  }
  .form-input {
    resize: none;
  }
</style>
