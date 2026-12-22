<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  // LearningsView — workspace-scoped knowledge base.
  // Patterns to follow (kind='pattern') vs Cases to avoid (kind='avoid').
  // Pending suggestions offer Accept. Paused rules retain their provenance.
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { learningDraft, type LearningFilter } from './learningDraft.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { untrack } from 'svelte';
  import { renderMarkdown } from '../../lib/md';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import LearningReferences from './LearningReferences.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { focusFirstField, refocusEditTrigger } from '../../lib/inlineEdit';
  import {
    checkLearningRefs,
    learningRefClass as refClass,
    learningRefHref as refHref,
    parseLearningRefs as parseRefs,
    parseLearningTags as parseTags,
  } from './learningRefs';
  import type { ProductLearning, NewLearningReq, UpdateLearningReq } from './types';

  // ── Filter (the view's own segmented control — no side rail) ─────────────────
  const draft = untrack(() => learningDraft(JSON.stringify([auth.realUser?.id, auth.me?.id, ws.currentId])));
  const FILTERS: { value: LearningFilter; label: string }[] = [
    { value: 'all', label: 'All' },
    { value: 'pattern', label: 'Patterns to follow' },
    { value: 'avoid', label: 'Cases to avoid' },
  ];

  let loaded = $state(false);

  let acceptingId = $state<string | null>(null);
  let deletingId = $state<string | null>(null);
  let togglingId = $state<string | null>(null);

  // Load all learnings on mount / when workspace changes.
  let loadSeq = 0;
  let loadedForWs: string | null = null;
  $effect(() => {
    const wsId = ws.currentId;
    if (!wsId) return;
    if (loaded && loadedForWs === wsId) return;
    untrack(() => void loadAll());
  });

  /** A failed load — inline with Retry, never as "No patterns yet". */
  let loadError = $state<string | null>(null);
  async function loadAll(): Promise<void> {
    const targetWs = ws.currentId;
    const seq = ++loadSeq;
    loadError = null;
    try {
      await product.loadLearnings(); // load ALL (active + inactive)
      if (seq !== loadSeq || ws.currentId !== targetWs) return;
      loaded = true;
      loadedForWs = targetWs ?? null;
    } catch (e) {
      if (seq !== loadSeq || ws.currentId !== targetWs) return;
      loadError = loadErrorText(e);
    }
  }

  const patterns = $derived(product.learnings.filter((l) => l.kind === 'pattern'));
  const avoids = $derived(product.learnings.filter((l) => l.kind === 'avoid'));

  const showPatterns = $derived(draft.filter === 'all' || draft.filter === 'pattern');
  const showAvoids = $derived(draft.filter === 'all' || draft.filter === 'avoid');

  const hasDraft = $derived(!!(draft.addTitle || draft.addBody || draft.addTags || draft.addRefs));
  async function discardDraft(): Promise<void> {
    if (!await confirmer.ask('Discard the unsaved learning?', { title: 'Discard draft', confirmLabel: 'Discard', danger: true })) return;
    draft.addOpen = false;
    draft.addTitle = draft.addBody = draft.addTags = draft.addRefs = '';
  }

  function toggleAdd(): void {
    // A fresh form follows the filter. Reopening a draft keeps its chosen kind.
    if (!draft.addOpen && !hasDraft) draft.addKind = draft.filter === 'avoid' ? 'avoid' : 'pattern';
    draft.addOpen = !draft.addOpen;
  }

  function revealSaved(saved: ProductLearning, previous: LearningFilter): void {
    if (draft.filter === previous && draft.filter !== 'all' && (saved.kind === 'pattern' || saved.kind === 'avoid')) draft.filter = saved.kind;
  }

  async function addLearning(): Promise<void> {
    if (!draft.addTitle.trim() || draft.adding) return;
    draft.adding = true;
    try {
      const refsArr = draft.addRefs.trim() ? checkLearningRefs(draft.addRefs).rows : undefined;
      const req: NewLearningReq = {
        kind: draft.addKind,
        title: draft.addTitle.trim(),
        body: draft.addBody.trim(),
        tags: draft.addTags.trim() || null,
        refs: refsArr,
      };
      const previous = draft.filter;
      revealSaved(await product.addLearning(req), previous);
      toasts.success('Learning added');
      draft.addOpen = false;
      draft.addTitle = '';
      draft.addBody = '';
      draft.addTags = '';
      draft.addRefs = '';
    } catch (e) {
      toastError('Couldn’t add learning', e);
    } finally {
      draft.adding = false;
    }
  }

  async function startEdit(l: ProductLearning): Promise<void> {
    if (draft.editSaving) return;
    if (draft.editingId && !await confirmer.ask('Opening another learning discards the current edit.', {
      title: 'Discard unsaved edits?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing',
    })) return;
    draft.editingId = l.id;
    draft.editKind = l.kind as 'pattern' | 'avoid';
    draft.editTitle = l.title;
    draft.editBody = l.body;
    draft.editTags = l.tags ?? '';
    const parsed = safeJsonParseResult(l.refs_json || '[]');
    draft.editRefs = parsed.ok ? JSON.stringify(parsed.value, null, 2) : (l.refs_json ?? '');
  }

  // Cancel and successful saves return keyboard focus to the row's Edit button.
  function cancelEdit(): void {
    const id = draft.editingId;
    draft.editingId = null;
    draft.editTitle = draft.editBody = draft.editTags = draft.editRefs = '';
    if (id) void refocusEditTrigger(`learning-${id}`);
  }

  async function saveEdit(id: string): Promise<void> {
    if (draft.editSaving || !draft.editTitle.trim()) return;
    draft.editSaving = true;
    try {
      const refsVal = checkLearningRefs(draft.editRefs).rows;
      const req: UpdateLearningReq = {
        kind: draft.editKind,
        title: draft.editTitle.trim(),
        body: draft.editBody.trim(),
        tags: draft.editTags.trim(),
        refs: refsVal,
      };
      const previous = draft.filter;
      revealSaved(await product.updateLearning(id, req), previous);
      toasts.success('Learning updated');
      cancelEdit();
    } catch (e) {
      toastError('Couldn’t save learning', e);
    } finally {
      draft.editSaving = false;
    }
  }

  async function toggleActive(l: ProductLearning): Promise<void> {
    if (togglingId) return;
    togglingId = l.id;
    try {
      await product.updateLearning(l.id, { active: !l.active });
    } catch (e) {
      toastError('Couldn’t toggle active', e);
    } finally {
      togglingId = null;
    }
  }

  async function accept(id: string): Promise<void> {
    if (acceptingId) return;
    acceptingId = id;
    try {
      await product.acceptLearning(id);
      toasts.success('Learning accepted — now active');
    } catch (e) {
      toastError('Couldn’t accept learning', e);
    } finally {
      acceptingId = null;
    }
  }

  /** Delete one learning — confirmed in the shared dialog, naming it (the old
   *  inline bar sat at the top of the page, far from the card it deleted). */
  async function askDelete(id: string): Promise<void> {
    if (deletingId) return;
    const l = product.learnings.find((x) => x.id === id);
    const ok = await confirmer.ask(
      `Delete the learning “${l?.title ?? 'untitled'}”? Future analyses stop using it. This can’t be undone.`,
      { title: 'Delete learning', confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
    deletingId = id;
    try {
      await product.deleteLearning(deletingId);
      toasts.info('Learning deleted');
    } catch (e) {
      toastError('Couldn’t delete learning', e);
    } finally {
      deletingId = null;
    }
  }
</script>

<div class="learnings-view">
  <!-- ── Header ────────────────────────────────────────────────────────────── -->
  <div class="lv-header">
    <div class="lv-title-row">
      <div class="segmented" role="group" aria-label="Show learnings">
        {#each FILTERS as f (f.value)}
          <button class:active={draft.filter === f.value} aria-pressed={draft.filter === f.value} onclick={() => (draft.filter = f.value)}>{f.label}</button>
        {/each}
      </div>
      <span class="lv-count" aria-live="polite">{draft.filter === 'all' ? '' : (draft.filter === 'pattern' ? patterns.length : avoids.length) + ' of '}{plural(product.learnings.length, 'learning')}</span>
      <span class="spacer"></span>
      <button
        class="btn small"
        onclick={toggleAdd}
        disabled={draft.adding}
        aria-expanded={draft.addOpen}
      >
        {#if !draft.addOpen && !hasDraft}<Icon name="plus" size={13} />{/if}
        {draft.addOpen ? 'Hide form' : hasDraft ? (draft.addKind === 'avoid' ? 'Resume case' : 'Resume pattern') : 'Add learning'}
      </button>
      <button
        class="icon-btn"
        onclick={loadAll}
        disabled={product.loadingLearnings}
        title="Refresh"
        aria-label="Refresh learnings"
      >
        <Icon name="refresh" size={13} />
      </button>
    </div>

  </div>

  <!-- ── Add form ───────────────────────────────────────────────────────────── -->
  {#if draft.addOpen}
    <fieldset class="form-card" disabled={draft.adding}>
      <div class="form-head">Add learning</div>
      <div class="form-row">
        <label class="field-label" for="add-kind">Kind</label>
        <select id="add-kind" class="mini-select" bind:value={draft.addKind}>
          <option value="pattern">Pattern to follow</option>
          <option value="avoid">Case to avoid</option>
        </select>
      </div>
      <div class="form-row col">
        <label class="field-label" for="add-title">Title *</label>
        <input dir="auto" id="add-title" class="field-input" type="text" bind:value={draft.addTitle} placeholder="Short title" />
      </div>
      <div class="form-row col">
        <label class="field-label" for="add-body">Body</label>
        <textarea style:--min-rows={4} dir="auto" id="add-body" class="grow field-textarea" bind:value={draft.addBody} placeholder="Detailed description (markdown)"></textarea>
      </div>
      <div class="form-row col">
        <label class="field-label" for="add-tags">Tags <span class="hint">(comma-separated)</span></label>
        <input dir="auto" id="add-tags" class="field-input" type="text" bind:value={draft.addTags} placeholder="api, auth, performance" />
      </div>
      <LearningReferences bind:value={draft.addRefs} />
      <div class="form-actions">
        <button class="btn primary" onclick={addLearning} disabled={draft.adding || !draft.addTitle.trim() || !!checkLearningRefs(draft.addRefs).error}>
          {draft.adding ? 'Adding…' : 'Add'}
        </button>
        <button class="btn ghost" disabled={draft.adding} onclick={() => (draft.addOpen = false)}>{hasDraft ? 'Hide draft' : 'Cancel'}</button>
        {#if hasDraft}<button class="btn ghost" disabled={draft.adding} onclick={discardDraft}>Discard draft…</button>{/if}
      </div>
    </fieldset>
  {/if}

  <!-- ── First load / failed load (nothing to show yet) ────────────────────── -->
  {#if (loadError || (product.loadingLearnings && !loaded)) && product.learnings.length === 0}
    <LoadState what="learnings" loading={product.loadingLearnings} error={loadError} empty onretry={() => void loadAll()} />
  {:else}
  <!-- ── Two-column layout ─────────────────────────────────────────────────── -->
  <div class="two-col" class:single-col={!showPatterns || !showAvoids}>

    <!-- Patterns to follow -->
    {#if showPatterns}
    <div class="col-section">
      <div class="col-header pattern-header">
        <Icon name="check" size={13} />
        <span class="col-title">Patterns to follow</span>
        {#if draft.filter === 'all'}<span class="col-count">{patterns.length}</span>{/if}
      </div>

      {#if patterns.length === 0}
        <div class="empty-col">No patterns yet.</div>
      {:else}
        {#each patterns as l (l.id)}
          {@const refs = parseRefs(l.refs_json)}
          {@const tags = parseTags(l.tags)}
          <div class="learning-card" class:inactive={!l.active}>
            {#if !l.active && l.suggestion_state === 'pending'}
              <div class="suggested-banner">
                <Icon name="zap" size={12} />
                AI-suggested · pending acceptance
              </div>
            {/if}

            {#if draft.editingId === l.id}
              <!-- Edit form inline -->
              <fieldset class="edit-form" disabled={draft.editSaving} use:focusFirstField>
                <div class="form-row">
                  <label class="field-label" for="ek-{l.id}">Kind</label>
                  <select id="ek-{l.id}" class="mini-select" bind:value={draft.editKind}>
                    <option value="pattern">Pattern to follow</option>
                    <option value="avoid">Case to avoid</option>
                  </select>
                </div>
                <div class="form-row col">
                  <label class="field-label" for="et-{l.id}">Title</label>
                  <input dir="auto" id="et-{l.id}" class="field-input" type="text" bind:value={draft.editTitle} />
                </div>
                <div class="form-row col">
                  <label class="field-label" for="eb-{l.id}">Body</label>
                  <textarea style:--min-rows={4} dir="auto" id="eb-{l.id}" class="grow field-textarea" bind:value={draft.editBody}></textarea>
                </div>
                <div class="form-row col">
                  <label class="field-label" for="etg-{l.id}">Tags</label>
                  <input dir="auto" id="etg-{l.id}" class="field-input" type="text" bind:value={draft.editTags} />
                </div>
                <LearningReferences bind:value={draft.editRefs} />
                <div class="form-actions">
                  <button class="btn primary small" onclick={() => saveEdit(l.id)} disabled={draft.editSaving || !draft.editTitle.trim() || !!checkLearningRefs(draft.editRefs).error}>{draft.editSaving ? 'Saving…' : 'Save'}</button>
                  <button class="btn ghost small" onclick={cancelEdit}>Cancel</button>
                </div>
              </fieldset>
            {:else}
              <!-- Card view -->
              <div class="card-header">
                <span class="card-title">{l.title}</span>
                <div class="card-actions">
                  {#if !l.active && l.suggestion_state === 'pending'}
                    <button
                      class="btn accept-btn small"
                      onclick={() => accept(l.id)}
                      disabled={acceptingId === l.id}
                      title="Accept this suggested learning"
                    >
                      {acceptingId === l.id ? 'Accepting…' : 'Accept'}
                    </button>
                  {:else}
                  <label class="toggle-wrap" title={l.active ? 'Active — click to deactivate' : 'Inactive — click to activate'}>
                    <input
                      type="checkbox"
                      class="toggle-input"
                      checked={l.active}
                      disabled={togglingId === l.id}
                      onchange={() => toggleActive(l)}
                    />
                    <span class="toggle-label">{l.active ? 'Active' : 'Reactivate'}</span>
                  </label>
                  {/if}
                  <button class="icon-act" disabled={draft.editSaving} onclick={() => void startEdit(l)} title="Edit" aria-label={`Edit ${l.title}`} data-edit-for={`learning-${l.id}`}>
                    <Icon name="edit" size={12} />
                  </button>
                  <button class="icon-act danger" onclick={() => askDelete(l.id)} disabled={deletingId === l.id} title="Delete" aria-label="Delete">
                    <Icon name="trash" size={12} />
                  </button>
                </div>
              </div>

              {#if l.body}
                <div class="card-body md-body">{@html renderMarkdown(l.body)}</div>
              {/if}

              {#if tags.length > 0}
                <div class="tags-row">
                  {#each tags as tag}
                    <span class="tag-chip"><Icon name="tag" size={12} />{tag}</span>
                  {/each}
                </div>
              {/if}

              {#if refs.length > 0}
                <div class="refs-row">
                  {#each refs as r}
                    {@const href = refHref(r)}
                    {#if href}
                      <a class="ref-badge {refClass(r.type)}" href={href} target="_blank" rel="noopener noreferrer">
                        <Icon name="link" size={12} />
                        {r.label || r.ref}
                      </a>
                    {:else}
                      <span class="ref-badge {refClass(r.type)}">
                        {r.label || r.ref}
                      </span>
                    {/if}
                  {/each}
                </div>
              {/if}
            {/if}
          </div>
        {/each}
      {/if}
    </div>
    {/if}

    <!-- Cases to avoid -->
    {#if showAvoids}
    <div class="col-section">
      <div class="col-header avoid-header">
        <Icon name="x" size={13} />
        <span class="col-title">Cases to avoid</span>
        {#if draft.filter === 'all'}<span class="col-count">{avoids.length}</span>{/if}
      </div>

      {#if avoids.length === 0}
        <div class="empty-col">No cases to avoid yet.</div>
      {:else}
        {#each avoids as l (l.id)}
          {@const refs = parseRefs(l.refs_json)}
          {@const tags = parseTags(l.tags)}
          <div class="learning-card avoid-card" class:inactive={!l.active}>
            {#if !l.active && l.suggestion_state === 'pending'}
              <div class="suggested-banner">
                <Icon name="zap" size={12} />
                AI-suggested · pending acceptance
              </div>
            {/if}

            {#if draft.editingId === l.id}
              <!-- Edit form inline -->
              <fieldset class="edit-form" disabled={draft.editSaving} use:focusFirstField>
                <div class="form-row">
                  <label class="field-label" for="ek2-{l.id}">Kind</label>
                  <select id="ek2-{l.id}" class="mini-select" bind:value={draft.editKind}>
                    <option value="pattern">Pattern to follow</option>
                    <option value="avoid">Case to avoid</option>
                  </select>
                </div>
                <div class="form-row col">
                  <label class="field-label" for="et2-{l.id}">Title</label>
                  <input dir="auto" id="et2-{l.id}" class="field-input" type="text" bind:value={draft.editTitle} />
                </div>
                <div class="form-row col">
                  <label class="field-label" for="eb2-{l.id}">Body</label>
                  <textarea style:--min-rows={4} dir="auto" id="eb2-{l.id}" class="grow field-textarea" bind:value={draft.editBody}></textarea>
                </div>
                <div class="form-row col">
                  <label class="field-label" for="etg2-{l.id}">Tags</label>
                  <input dir="auto" id="etg2-{l.id}" class="field-input" type="text" bind:value={draft.editTags} />
                </div>
                <LearningReferences bind:value={draft.editRefs} />
                <div class="form-actions">
                  <button class="btn primary small" onclick={() => saveEdit(l.id)} disabled={draft.editSaving || !draft.editTitle.trim() || !!checkLearningRefs(draft.editRefs).error}>{draft.editSaving ? 'Saving…' : 'Save'}</button>
                  <button class="btn ghost small" onclick={cancelEdit}>Cancel</button>
                </div>
              </fieldset>
            {:else}
              <!-- Card view -->
              <div class="card-header">
                <span class="card-title">{l.title}</span>
                <div class="card-actions">
                  {#if !l.active && l.suggestion_state === 'pending'}
                    <button
                      class="btn accept-btn small"
                      onclick={() => accept(l.id)}
                      disabled={acceptingId === l.id}
                      title="Accept this suggested learning"
                    >
                      {acceptingId === l.id ? 'Accepting…' : 'Accept'}
                    </button>
                  {:else}
                  <label class="toggle-wrap" title={l.active ? 'Active — click to deactivate' : 'Inactive — click to activate'}>
                    <input
                      type="checkbox"
                      class="toggle-input"
                      checked={l.active}
                      disabled={togglingId === l.id}
                      onchange={() => toggleActive(l)}
                    />
                    <span class="toggle-label">{l.active ? 'Active' : 'Reactivate'}</span>
                  </label>
                  {/if}
                  <button class="icon-act" disabled={draft.editSaving} onclick={() => void startEdit(l)} title="Edit" aria-label={`Edit ${l.title}`} data-edit-for={`learning-${l.id}`}>
                    <Icon name="edit" size={12} />
                  </button>
                  <button class="icon-act danger" onclick={() => askDelete(l.id)} disabled={deletingId === l.id} title="Delete" aria-label="Delete">
                    <Icon name="trash" size={12} />
                  </button>
                </div>
              </div>

              {#if l.body}
                <div class="card-body md-body">{@html renderMarkdown(l.body)}</div>
              {/if}

              {#if tags.length > 0}
                <div class="tags-row">
                  {#each tags as tag}
                    <span class="tag-chip"><Icon name="tag" size={12} />{tag}</span>
                  {/each}
                </div>
              {/if}

              {#if refs.length > 0}
                <div class="refs-row">
                  {#each refs as r}
                    {@const href = refHref(r)}
                    {#if href}
                      <a class="ref-badge {refClass(r.type)}" href={href} target="_blank" rel="noopener noreferrer">
                        <Icon name="link" size={12} />
                        {r.label || r.ref}
                      </a>
                    {:else}
                      <span class="ref-badge {refClass(r.type)}">
                        {r.label || r.ref}
                      </span>
                    {/if}
                  {/each}
                </div>
              {/if}
            {/if}
          </div>
        {/each}
      {/if}
    </div>
    {/if}
  </div>
  {/if}
</div>

<style>
  .learnings-view {
    display: flex;
    flex-direction: column;
    gap: 16px;
    width: 100%;
    min-height: 0;
  }

  /* Header */
  .lv-header {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex-shrink: 0;
  }
  .lv-title-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .lv-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    color: var(--text);
  }
  .lv-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: color-mix(in srgb, var(--text-dim) 10%, transparent);
    padding: 2px 8px;
    border-radius: 999px;
  }
  .spacer { flex: 1; }
  .dim-sm { font-size: var(--fs-xs); color: var(--text-dim); }



  .accept-btn {
    border-color: var(--success);
    color: var(--success);
    background: color-mix(in srgb, var(--success) 12%, transparent);
    font-weight: 600;
  }
  .accept-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--success) 22%, transparent);
  }

  fieldset { margin: 0; padding: 0; border: 0; min-inline-size: 0; }
  .form-card { display: grid; gap: var(--sp-3); grid-template-columns: minmax(0, 1fr); }
  .form-head {
    font-size: var(--fs-s);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .form-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .form-row.col {
    flex-direction: column;
    align-items: flex-start;
  }
  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .hint { font-weight: 400; text-transform: none; font-size: var(--fs-xs); }
  .field-input {
    width: 100%;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px;
    box-sizing: border-box;
  }
  .field-input:focus { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .field-textarea {
    width: 100%;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 6px 8px;
    resize: vertical;
    box-sizing: border-box;
    font-family: inherit;
    line-height: 1.5;
  }
  .field-textarea:focus { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .field-textarea.mono { font-family: var(--font-mono); font-size: var(--fs-xs); }
  .mini-select {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 2px 6px;
  }
  .form-actions {
    display: flex;
    gap: 8px;
  }

  /* Two-column layout */
  .two-col {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 16px;
    align-items: start;
  }
  .two-col.single-col {
    grid-template-columns: 1fr;
  }
  @media (max-width: 640px) {
    .two-col { grid-template-columns: 1fr; }
  }

  /* Column sections */
  .col-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .col-header {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 12px;
    border-radius: var(--radius-s);
    margin-bottom: 2px;
  }
  .pattern-header {
    background: var(--accent-soft);
    border: 1px solid var(--accent-soft-strong);
    color: var(--accent-text);
  }
  .avoid-header {
    background: color-mix(in srgb, var(--danger) 10%, transparent);
    border: 1px solid color-mix(in srgb, var(--danger) 25%, transparent);
    color: var(--danger);
  }
  .col-title {
    font-size: var(--fs-s);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .col-count {
    font-size: var(--fs-xs);
    opacity: 0.7;
    background: color-mix(in srgb, currentColor 15%, transparent);
    padding: 1px 6px;
    border-radius: 999px;
  }
  .empty-col {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 16px 12px;
    text-align: center;
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
    font-style: italic;
  }

  /* Learning card */
  .learning-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 6px;
    transition: opacity var(--dur-enter);
  }
  .learning-card.inactive {
    opacity: 0.72;
    border-style: dashed;
    background: color-mix(in srgb, var(--text-dim) 4%, var(--surface));
  }
  .avoid-card {
    border-color: color-mix(in srgb, var(--danger) 22%, var(--border));
  }

  /* AI-suggested banner */
  .suggested-banner {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--warning);
    background: color-mix(in srgb, var(--warning) 14%, transparent);
    border: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
    border-radius: var(--radius-s);
    padding: 2px 8px;
    text-transform: uppercase;
    letter-spacing: .06em;
  }

  /* Card header */
  .card-header {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }
  .card-title {
    flex: 1;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    line-height: 1.35;
  }
  .card-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }

  /* Toggle */
  .toggle-wrap {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
    user-select: none;
  }
  .toggle-input {
    accent-color: var(--accent);
    cursor: pointer;
  }
  .toggle-label {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }

  /* Icon action buttons */
  .icon-act {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    transition: background var(--dur-fast), color var(--dur-fast);
  }
  .icon-act:hover { background: var(--hover); color: var(--text); }
  .icon-act.danger:hover { background: color-mix(in srgb, var(--danger) 15%, transparent); color: var(--danger); }
  .icon-act:disabled { opacity: var(--disabled-opacity); cursor: not-allowed; }

  /* Card body (markdown) */
  .card-body {
    font-size: var(--fs-s);
    line-height: 1.55;
    color: var(--text-dim);
  }

  /* Tags */
  .tags-row {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .tag-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    padding: 2px 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    color: var(--text-dim);
  }

  /* Refs */
  .refs-row {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .ref-badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    padding: 2px 8px;
    border-radius: 999px;
    font-weight: 500;
    text-decoration: none;
    border: 1px solid transparent;
    transition: opacity var(--dur-fast);
  }
  .ref-badge:hover { opacity: 0.8; }
  /* Sources are kinds, not states: neutral chips (components.md §4 — no
     per-source hues); links read as links in --accent-text. */
  .ref-jira,
  .ref-confluence,
  .ref-url {
    background: var(--surface-2);
    border-color: var(--border);
    color: var(--accent-text);
  }
  .ref-other {
    background: color-mix(in srgb, var(--text-dim) 10%, transparent);
    border-color: var(--border);
    color: var(--text-dim);
  }

  /* Edit form (inline) */
  .edit-form {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  /* Markdown */
  .md-body :global(h1),
  .md-body :global(h2),
  .md-body :global(h3) {
    margin: 0.8em 0 0.3em;
    font-weight: 600;
    color: var(--text);
  }
  .md-body :global(p) { margin: 0 0 0.5em; }
  .md-body :global(ul),
  .md-body :global(ol) { padding-inline-start: 1.4em; margin: 0 0 0.5em; }
  .md-body :global(li) { margin-bottom: 0.15em; }
  .md-body :global(code) {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
  .md-body :global(a) { color: var(--accent-text); text-decoration: none; }
  .md-body :global(a:hover) { text-decoration: underline; }

  /* Responsive */
  @media (max-width: 640px) {
    .lv-title-row { flex-wrap: wrap; }
    .card-header { flex-direction: column; }
  }
</style>
