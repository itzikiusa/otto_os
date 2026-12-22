<script lang="ts">
  import { router } from '../../lib/router.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  // Questions tab — filters by status/category; inline edit, answer/discard,
  // delete, add question; multi-select + post to Jira/Confluence.
  import { product } from '../../lib/stores/product.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { publishReview } from './publishReviewStore.svelte';
  import PublishReviewDialog from './PublishReviewDialog.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import {
    CAT_OPTIONS,
    STATUS_OPTIONS,
    buildQuestionRowMenu,
    filterQuestions,
    questionCatLabel as catLabel,
    questionStatusLabel as statusLabel,
    questionStatusTone as statusTone,
    type CatFilter,
    type StatusFilter,
  } from './questionsHelpers';
  import type { ProductQuestion, NewQuestionReq, UpdateQuestionReq } from './types';

  // ── Load questions when tab becomes active ─────────────────────────────────
  // A failed load shows inline with Retry — never as "No questions yet".
  let loadError = $state<string | null>(null);
  async function load(): Promise<void> {
    const owns = product.captureSelection();
    loadError = null;
    try {
      await product.loadQuestions();
    } catch (e) {
      if (owns()) loadError = loadErrorText(e);
    }
  }
  $effect(() => {
    if (product.selectedId) void load();
  });

  let filterStatus = $state<StatusFilter>('all');
  let filterCat = $state<CatFilter>('all');

  const filtered = $derived(filterQuestions(product.questions, filterStatus, filterCat));

  // ── Multi-select ───────────────────────────────────────────────────────────
  let selectedIds = $state<Set<string>>(new Set());

  const visible = $derived(filtered.filter((q) => q.status !== 'answered' && q.status !== 'discarded'));
  const checked = $derived(visible.filter((q) => selectedIds.has(q.id)).length);

  function toggleSelect(id: string): void {
    const next = new Set(selectedIds);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selectedIds = next;
  }

  function toggleSelectAll(): void {
    const next = new Set(selectedIds);
    const all = visible.every((q) => next.has(q.id));
    for (const q of visible) {
      if (all) next.delete(q.id);
      else next.add(q.id);
    }
    selectedIds = next;
  }

  // Clear selection and in-progress edit/answer/add state when story changes.
  $effect(() => {
    product.selectedId;
    selectedIds = new Set();
    postingIds = false;
    editingId = answeringId = savingId = deletingId = null;
    editText = editRationale = editCategory = answerText = '';
    addWorking = addOpen = false;
    newText = newRationale = '';
    newCategory = 'scope';
  });

  // ── Inline edit state ──────────────────────────────────────────────────────
  let editingId = $state<string | null>(null);
  let editText = $state('');
  let editRationale = $state('');
  let editCategory = $state('');

  let editInitial = '';
  let answeringId = $state<string | null>(null);
  let answerText = $state('');
  let answerInitial = '';

  async function approveQuestionLeave(): Promise<boolean> {
    if (savingId || addWorking) return false;
    const owns = product.captureSelection();
    const dirty = (editingId && editInitial !== JSON.stringify([editText, editRationale, editCategory])) ||
      (answeringId && answerInitial !== answerText) || (addOpen && (newText || newRationale || newCategory !== 'scope'));
    if (dirty && !(await confirmer.ask('Discard your unsaved question changes?', {
      title: 'Discard changes?', confirmLabel: 'Discard', cancelLabel: 'Keep editing', danger: true,
    }))) return false;
    if (!owns()) return false;
    editingId = answeringId = null;
    addOpen = false;
    return true;
  }
  $effect(() => product.registerDraftLeave(approveQuestionLeave));
  $effect(() => router.guard(approveQuestionLeave));

  async function startEdit(q: ProductQuestion): Promise<void> {
    if (!(await approveQuestionLeave())) return;
    editingId = q.id;
    editText = q.text;
    editRationale = q.rationale ?? '';
    editCategory = q.category ?? '';
    editInitial = JSON.stringify([editText, editRationale, editCategory]);
  }

  async function startAnswer(q: ProductQuestion): Promise<void> {
    if (!(await approveQuestionLeave())) return;
    answeringId = q.id;
    answerInitial = answerText = q.answer ?? '';
  }

  // ── Add question form ──────────────────────────────────────────────────────
  let addOpen = $state(false);
  let newText = $state('');
  let newRationale = $state('');
  let newCategory = $state('scope');
  let addWorking = $state(false);

  function openAdd(): void {
    addOpen = true;
    newText = '';
    newRationale = '';
    newCategory = 'scope';
  }
  function closeAdd(): void {
    if (!addWorking) addOpen = false;
  }

  // ── Busy flags ─────────────────────────────────────────────────────────────
  let savingId = $state<string | null>(null);
  let postingIds = $state(false);
  let deletingId = $state<string | null>(null);

  // ── Actions ─────────────────────────────────────────────────────────────────

  async function saveQuestion(id: string, req: UpdateQuestionReq, failure: string): Promise<boolean> {
    if (savingId) return false;
    const owns = product.captureSelection();
    savingId = id;
    try {
      await product.updateQuestion(id, req);
      if (!owns()) return false;
      if (req.status === 'answered' || req.status === 'discarded') {
        const nextSel = new Set(selectedIds); nextSel.delete(id); selectedIds = nextSel;
      }
      return true;
    } catch (e) {
      if (owns()) toastError(failure, e);
      return false;
    } finally {
      if (owns()) savingId = null;
    }
  }

  async function saveEdit(): Promise<void> {
    const id = editingId, text = editText.trim();
    if (!id || !text) return;
    const snapshot = JSON.stringify([editText, editRationale, editCategory]);
    const req = { text, rationale: editRationale.trim(), category: editCategory.trim() || undefined };
    if (await saveQuestion(id, req, 'Couldn’t save question') && id === editingId) {
      editInitial = snapshot;
      if (snapshot === JSON.stringify([editText, editRationale, editCategory])) editingId = null;
    }
  }

  async function saveAnswer(): Promise<void> {
    const id = answeringId, snapshot = answerText;
    if (!id || !snapshot.trim()) return;
    if (await saveQuestion(id, { answer: snapshot.trim(), status: 'answered' }, 'Couldn’t save answer') && id === answeringId) {
      answerInitial = snapshot;
      if (snapshot === answerText) answeringId = null;
    }
  }

  function rowMenu(e: MouseEvent, q: ProductQuestion): void {
    const owns = product.captureSelection();
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      buildQuestionRowMenu(q, {
        onEdit: () => { if (owns()) void startEdit(q); },
        onReopen: () => { if (owns()) void saveQuestion(q.id, { status: 'open' }, 'Couldn’t reopen question'); },
        onDiscard: () => { if (owns()) void saveQuestion(q.id, { status: 'discarded' }, 'Couldn’t discard question'); },
        onDelete: () => { if (owns()) void deleteQ(q); },
      }),
    );
  }

  async function deleteQ(q: ProductQuestion): Promise<void> {
    const owns = product.captureSelection();
    if (!(await confirmer.ask(`Delete question?\n\n“${q.text}”`, { title: 'Delete question', confirmLabel: 'Delete', danger: true }))) return;
    if (!owns()) return;
    deletingId = q.id;
    try {
      await product.deleteQuestion(q.id);
      if (!owns()) return;
      const nextSel = new Set(selectedIds); nextSel.delete(q.id); selectedIds = nextSel;
    } catch (e) {
      if (owns()) toastError('Couldn’t delete question', e);
    } finally {
      if (owns()) deletingId = null;
    }
  }

  async function addQuestion(): Promise<void> {
    const text = newText.trim();
    if (!text || addWorking) return;
    const owns = product.captureSelection();
    addWorking = true;
    try {
      const req: NewQuestionReq = {
        text,
        rationale: newRationale.trim() || null,
        category: newCategory || null,
      };
      await product.addQuestion(req);
      if (!owns()) return;
      addOpen = false;
      toasts.success('Question added');
    } catch (e) {
      if (owns()) toastError('Couldn’t add question', e);
    } finally {
      if (owns()) addWorking = false;
    }
  }

  // Where a post lands — named on the button and in the confirm (patterns.md §5:
  // an outward action says where it goes, what is sent and who sees it).
  const story = $derived(product.detail?.story ?? null);
  const isJira = $derived(story?.source_kind === 'jira');
  const canPost = $derived(isJira || story?.source_kind === 'confluence');
  const postTarget = $derived(isJira ? (story?.source_key ?? 'Jira') : 'Confluence');

  async function postSelected(): Promise<void> {
    const current = product.captureSelection();
    if (postingIds || (!isJira && story?.source_kind !== 'confluence')) return;
    const rows = () => product.questions.filter((q) => selectedIds.has(q.id) && q.status !== 'answered' && q.status !== 'discarded');
    const selection = rows(), ids = selection.map((q) => q.id);
    if (ids.length === 0) return;
    const texts = selection.map((q) => `• ${q.text}`);
    const n = ids.length;
    const ok = await publishReview.ask({
      verb: 'Post comment', owner: 'questions', url: story?.url,
      title: `Post ${plural(n, 'question')} to ${postTarget}?`,
      where: `${isJira ? `Jira ${story?.source_key ?? ''}` : 'Confluence page'} “${story?.title ?? ''}” — as one comment`,
      what: texts.join('\n'),
      who: 'Everyone who can see it; Jira/Confluence notify its watchers.',
    });
    if (!ok || !current()) return;
    const latest = rows();
    if (latest.length !== ids.length || latest.some((q, i) => q.id !== ids[i] || texts[i] !== `• ${q.text}`)) {
      toasts.warn('The questions changed. Review them again before posting.');
      return;
    }
    postingIds = true;
    try {
      const posted = await product.postQuestions({ ids });
      if (!current()) return;
      selectedIds = new Set();
      if (posted === n) toasts.success(`Posted ${plural(posted, 'question')}`);
      else toasts.warn(`Posted ${posted} of ${n} questions`, 'Answered or discarded questions are skipped.');
      await load();
    } catch (e) {
      if (current()) toastError('Couldn’t post the questions', e);
    } finally {
      if (current()) postingIds = false;
    }
  }

  function fmtDate(s: string): string {
    try { return rel(s); } catch { return s; }
  }
</script>

{#if !product.selectedId}
  <div class="muted">No story selected.</div>
{:else}
  <div class="qtab">

    <!-- ── Toolbar ──────────────────────────────────────────────────────────── -->
    <div class="toolbar">
      <!-- Filters -->
      <select
        class="filter-sel"
        bind:value={filterStatus}
        aria-label="Filter by status"
      >
        {#each STATUS_OPTIONS as opt (opt.value)}
          <option value={opt.value}>{opt.label}</option>
        {/each}
      </select>

      <select
        class="filter-sel"
        bind:value={filterCat}
        aria-label="Filter by category"
      >
        {#each CAT_OPTIONS as opt (opt.value)}
          <option value={opt.value}>{opt.label}</option>
        {/each}
      </select>

      <span class="grow"></span>

      <!-- Post selected -->
      {#if canPost && selectedIds.size > 0}
        <button
          class="btn small primary"
          onclick={postSelected}
          disabled={postingIds || !!savingId || !!deletingId || !!editingId || !!answeringId}
        >
          {postingIds ? 'Posting…' : `Post ${selectedIds.size} to ${postTarget}…`}
        </button>
      {/if}

      <!-- Add question -->
      <button class="btn small" onclick={openAdd}><Icon name="plus" size={12} /> Add question</button>
    </div>

    <LoadState what="questions" loading={product.loadingQuestions} error={loadError} empty={product.questions.length === 0} onretry={() => void load()}>
      {#snippet emptyView()}<div class="muted">No questions yet. Use Add question to create one.</div>{/snippet}
    {#if filtered.length === 0}
      <div class="muted">No questions match the current filters.</div>
    {:else}
      <!-- Select-all row -->
      <div class="select-all-row">
        <label class="cb-label" title="Select / deselect all visible">
          <input
            type="checkbox"
            checked={checked === visible.length && checked > 0}
            disabled={!canPost || postingIds || !visible.length}
            indeterminate={checked > 0 && checked < visible.length}
            onchange={toggleSelectAll}
          />
          <span class="sel-count">
            {selectedIds.size > 0 ? `${selectedIds.size} selected` : `${plural(filtered.length, 'question')}`}
          </span>
        </label>
      </div>

      <!-- ── Question list ─────────────────────────────────────────────────── -->
      <div class="q-list">
        {#each filtered as q (q.id)}
          <div class="q-card" class:dimmed={q.status === 'discarded'}>

            <!-- Checkbox + header row -->
            <div class="q-header">
              <input
                type="checkbox"
                class="q-cb"
                disabled={!canPost || postingIds || q.status === 'answered' || q.status === 'discarded'}
                checked={selectedIds.has(q.id)}
                onchange={() => toggleSelect(q.id)}
                aria-label="Select question"
              />

              {#if editingId === q.id}
                <!-- ── Edit mode ─────────────────────────────────────────── -->
                <div class="edit-form">
                  <textarea dir="auto"
                    class="grow edit-text"
                    bind:value={editText}
                    style:--min-rows={3}
                    aria-label="Question"
                    placeholder="e.g. Does the limit reset weekly or on a rolling 7 days?"
                  ></textarea>
                  <input dir="auto"
                    class="edit-input"
                    bind:value={editRationale}
                    aria-label="Rationale (optional)"
                    placeholder="e.g. Changes how we store the reset date"
                  />
                  <select aria-label="Category" class="edit-sel" bind:value={editCategory}>
                    <option value="scope">Scope</option>
                    <option value="data">Data</option>
                    <option value="ux">UX</option>
                    <option value="edge-case">Edge case</option>
                    <option value="dependency">Dependency</option>
                    <option value="other">Other</option>
                  </select>
                  <div class="edit-actions">
                    <button
                      class="btn small primary"
                      onclick={saveEdit}
                      disabled={!!savingId || !editText.trim()}
                    >
                      {savingId === q.id ? 'Saving…' : 'Save'}
                    </button>
                    <button class="btn small ghost" onclick={() => (editingId = null)} disabled={savingId === q.id}>
                      Cancel
                    </button>
                  </div>
                </div>
              {:else}
                <!-- ── Read mode ─────────────────────────────────────────── -->
                <div class="q-body">
                  <div class="q-top">
                    <span class="q-text">{q.text}</span>
                    <div class="q-chips">
                      <span class="chip">{catLabel(q.category)}</span>
                      <StatusBadge tone={statusTone(q.status)} label={statusLabel(q.status)} />
                    </div>
                  </div>
                  {#if q.rationale}
                    <div class="q-rationale">{q.rationale}</div>
                  {/if}
                  {#if q.answer}
                    <div class="q-answer">
                      <span class="answer-label">Answer:</span>
                      {q.answer}
                    </div>
                  {/if}
                  {#if q.posted_ref}
                    <div class="q-ref">Posted: <span class="mono">{q.posted_ref}</span></div>
                  {/if}
                  <div class="q-meta">{fmtDate(q.created_at)}</div>
                </div>
              {/if}

              <!-- Per-question action buttons (only in read mode) -->
              {#if editingId !== q.id && answeringId !== q.id}
                <div class="q-actions">
                  <!-- One inline verb + ⋯ (Edit, Discard/Reopen, Delete). -->
                  <button
                    class="btn small ghost q-act"
                    onclick={() => startAnswer(q)}
                    disabled={!!savingId || !!deletingId || postingIds}
                    title="Answer / add context"
                  >{q.answer ? 'Edit answer' : 'Answer'}</button>
                  <button
                    class="icon-btn q-more"
                    onclick={(e) => rowMenu(e, q)}
                    disabled={!!savingId || !!deletingId || postingIds}
                    aria-label="More actions for this question"
                    title="More actions"
                    aria-haspopup="menu"
                  ><Icon name="more" size={14} /></button>
                </div>
              {/if}
            </div>

            <!-- ── Answer panel (inline) ─────────────────────────────────── -->
            {#if answeringId === q.id}
              <div class="answer-panel">
                <textarea dir="auto"
                  class="grow edit-text"
                  bind:value={answerText}
                  style:--min-rows={3}
                  aria-label="Answer"
                  placeholder="e.g. Yes — limits apply per brand, confirmed with compliance"
                ></textarea>
                <div class="edit-actions">
                  <button
                    class="btn small primary"
                    onclick={saveAnswer}
                    disabled={!!savingId || !answerText.trim()}
                  >
                    {savingId === q.id ? 'Saving…' : 'Save answer'}
                  </button>
                  <button class="btn small ghost" onclick={() => (answeringId = null)} disabled={savingId === q.id}>
                    Cancel
                  </button>
                </div>
              </div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
    </LoadState>

    <!-- ── Add question dialog ───────────────────────────────────────────── -->
    {#if addOpen}
      <Modal title="Add Question" width={480} onclose={closeAdd}>
        <div class="qt-add-body">
          <label class="form-label">Question <span class="req">*</span>
            <textarea dir="auto"
              class="grow form-textarea"
              bind:value={newText}
              style:--min-rows={3}
              placeholder="e.g. Does the limit reset weekly or on a rolling 7 days?"
              disabled={addWorking}
            ></textarea>
          </label>
          <label class="form-label">Rationale
            <input dir="auto"
              class="form-input"
              bind:value={newRationale}
              placeholder="e.g. Changes how we store the reset date"
              disabled={addWorking}
            />
          </label>
          <label class="form-label">Category
            <select class="form-select" bind:value={newCategory} disabled={addWorking}>
              <option value="scope">Scope</option>
              <option value="data">Data</option>
              <option value="ux">UX</option>
              <option value="edge-case">Edge case</option>
              <option value="dependency">Dependency</option>
              <option value="other">Other</option>
            </select>
          </label>
        </div>
        {#snippet footer()}
          <button class="btn" onclick={closeAdd} disabled={addWorking}>Cancel</button>
          <button
            class="btn primary"
            onclick={addQuestion}
            disabled={addWorking || !newText.trim()}
          >
            {addWorking ? 'Adding…' : 'Add question'}
          </button>
        {/snippet}
      </Modal>
    {/if}
  </div>
{/if}
<PublishReviewDialog owner="questions" />
<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }

  .qtab {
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
    flex-wrap: wrap;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--border);
  }
  .grow:not(textarea) {
    flex: 1;
    min-width: 8px;
  }
  .filter-sel {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px; block-size: 26px;
  }

  /* ── Select-all row ──────────────────────────────────────────────── */
  .select-all-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 0;
  }
  .cb-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    user-select: none;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .cb-label input {
    accent-color: var(--accent);
    cursor: pointer;
  }
  .sel-count {
    font-size: var(--fs-xs);
  }

  /* ── Question list ───────────────────────────────────────────────── */
  .q-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .q-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 8px;
    transition: border-color var(--dur-fast);
  }
  .q-card:hover {
    border-color: color-mix(in srgb, var(--accent) 35%, var(--border));
  }
  .q-card.dimmed {
    opacity: 0.55;
  }

  .q-header {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    /* Let the action buttons wrap onto their own row when the content column is
       narrow (phone portrait, or a phone-landscape 3-pane main column) — driven
       by `.q-body`'s flex-basis below, so it adapts to the COLUMN width, not just
       the viewport. On a wide column everything stays on one row. */
    flex-wrap: wrap;
  }
  .q-cb {
    flex-shrink: 0;
    margin-top: 2px;
    accent-color: var(--accent);
    cursor: pointer;
  }
  .q-body {
    /* Basis 240px: keep the text at a readable width and let `.q-actions` wrap
       below once the row can't hold text + all four buttons. */
    flex: 1 1 240px;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .q-top {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    flex-wrap: wrap;
  }
  .q-text {
    /* Basis 220px so the category/status chips drop BELOW the text on a narrow
       column (e.g. iPhone SE) instead of squeezing it to ~2 words per line. */
    flex: 1 1 220px;
    font-size: var(--fs-m);
    font-weight: 500;
    color: var(--text);
    line-height: 1.4;
    min-width: 0;
  }
  .q-chips {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .q-rationale {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
    font-style: italic;
  }
  .q-answer {
    font-size: var(--fs-s);
    color: var(--text);
    line-height: 1.45;
    padding: 6px 10px;
    background: var(--accent-faint);
    border-inline-start: 3px solid var(--accent);
    border-radius: 0 var(--radius-s) var(--radius-s) 0;
  }
  .answer-label {
    font-weight: 600;
    color: var(--accent-text);
    margin-inline-end: 4px;
  }
  .q-ref {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .q-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  /* ── Per-question action buttons ─────────────────────────────────── */
  .q-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }

  /* ── Phone: the row-actions wrap below the text automatically (see `.q-body`
        flex-basis). Here we only bump legibility + touch-target sizes. ─────── */
  @media (max-width: 640px) {
    .q-actions {
      gap: 6px;
    }
    .q-act {
      height: 32px;
      padding: 0 14px;
      font-size: var(--fs-m);
    }
    .q-text {
      font-size: var(--fs-l);
    }
    .q-rationale,
    .q-answer {
      font-size: var(--fs-m);
    }
  }

  /* ── Inline edit form ────────────────────────────────────────────── */
  .edit-form {
    flex: 1;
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
  .edit-input {
    width: 100%;
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    font-family: inherit;
  }
  .edit-sel {
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    align-self: flex-start;
  }
  .edit-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  /* ── Answer panel ────────────────────────────────────────────────── */
  .answer-panel {
    padding-inline-start: 28px; /* align under text, past checkbox */
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  /* ── Add question modal ──────────────────────────────────────────── */
  .qt-add-body {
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
  .form-select {
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    align-self: flex-start;
  }

  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
</style>
