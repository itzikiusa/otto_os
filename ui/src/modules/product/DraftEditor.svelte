<script lang="ts">
  // The draft story's Overview body (two columns): the title/body editor with
  // Save and the publish bar on the left; transcripts and attachments on the
  // right. Split out of OverviewTab (architecture-5-04). The parent owns the
  // publish dialog (`onpublish`); this owns the unsaved-draft form, its
  // per-field reseeding and the leave guard.
  import { getDraftNavigation } from './draftNavigation';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { onMount, tick, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { product } from '../../lib/stores/product.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { router } from '../../lib/router.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { reseedDraft, type DraftSeed } from './draftSeed';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';
  import AttachmentsPanel from './AttachmentsPanel.svelte';
  import StoryTranscripts from './StoryTranscripts.svelte';
  import type { ProductAttachment, ProductStory, ProductStoryVersion } from './types';

  interface Props {
    story: ProductStory;
    /** The editable source version (null for a draft with no body yet). */
    source: ProductStoryVersion | null;
    onpublish: (mode: 'story' | 'rfc') => void;
  }
  let { story, source, onpublish }: Props = $props();
  const isDraft = $derived(story?.source_kind === 'draft');

  // ── Draft edit state ─────────────────────────────────────────────────────
  const navigation = getDraftNavigation();
  let body: HTMLTextAreaElement;
  onMount(() => {
    const saved = navigation.position;
    navigation.position = undefined;
    if (!saved || saved.id !== story.id || saved.version !== (source?.id ?? null)) return;
    void tick().then(() => {
      if (!body?.isConnected) return;
      body.setSelectionRange(saved.start, saved.end);
      body.scrollTop = saved.scrollTop;
    });
  });

  async function discover(tab: 'questions' | 'analysis'): Promise<void> {
    const owns = product.captureSelection();
    if (draftDirty && !(await saveDraft())) return;
    if (!owns()) return;
    await tick();
    if (!owns() || draftDirty) return;
    navigation.position = { id: story.id, version: source?.id ?? null,
      start: body.selectionStart, end: body.selectionEnd, scrollTop: body.scrollTop };
    await product.changeTab(tab);
  }

  function publishMenu(e: MouseEvent): void {
    const owns = product.captureSelection();
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Publish as Jira story…', action: () => { if (owns()) void publishDraft('story'); } },
      { label: 'Publish as Confluence RFC…', action: () => { if (owns()) void publishDraft('rfc'); } },
    ]);
  }

  let draftTitle = $state('');
  let draftBody = $state('');
  /** The draft form differs from the saved draft (Save enabled; leaving asks). */
  const draftDirty = $derived(
    isDraft && !!story && (draftTitle !== story.title || draftBody !== (source?.body_md ?? '')),
  );
  async function approveDraftLeave(): Promise<boolean> {
    if (draftSaving) return false;
    if (!draftDirty) return true;
    const title = draftTitle, text = draftBody;
    const allowed = await confirmer.ask('You have unsaved changes to this draft. Leaving now discards them.', {
      title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing',
    });
    if (draftSaving || draftTitle !== title || draftBody !== text) return false;
    if (allowed) { draftTitle = story?.title ?? ''; draftBody = source?.body_md ?? ''; }
    return allowed;
  }
  $effect(() => product.registerDraftLeave(approveDraftLeave, () => draftDirty));
  $effect(() => router.guard(approveDraftLeave));
  let draftSaving = $state(false);

  // ── AttachmentsPanel ref + screenshot paste counter ───────────────────────
  // panelRef exposes uploadBlob(blob, opts) for the textarea paste handler.
  let panelRef = $state<{ uploadBlob: (blob: Blob, opts?: { filename?: string; kind?: string }) => Promise<ProductAttachment> } | null>(null);
  // Session-local counter for unique screenshot filenames.
  let bodyScreenshotIdx = $state(0);

  // Seed the draft form ONCE per story, then only per UNEDITED field
  // (r3-02-07). `product.detail` is replaced by updateStory / patchStory /
  // loadDetail / ActionCard; re-seeding on every replacement overwrote the
  // user's unsaved draft and collapsed the transcripts. Plain (non-reactive)
  // bookkeeping: the story id + the values last seeded into each field.
  let seeded: DraftSeed = { id: null, title: '', body: '' };
  let changedElsewhere = $state(false);
  function seedForm(): void {
    const s = story;
    const src = source;
    const draft = isDraft;
    untrack(() => {
      const id = s?.id ?? null;
      if (!draft || !s) {
        seeded = { ...seeded, id };
        return;
      }
      const next: DraftSeed = { id, title: s.title, body: src?.body_md ?? '' };
      // Even a return to the old seed is a new edit after Save was pressed.
      if (draftSaving && seeded.id === id) { seeded = next; return; }
      // The saved draft moved on while this form holds other text.
      if (seeded.id !== id) changedElsewhere = false;
      else if (next.title !== seeded.title || next.body !== seeded.body) {
        changedElsewhere = (draftTitle !== seeded.title && draftTitle !== next.title && next.title !== seeded.title) ||
          (draftBody !== seeded.body && draftBody !== next.body && next.body !== seeded.body);
      }
      const form = reseedDraft(seeded, { title: draftTitle, body: draftBody }, next);
      draftTitle = form.title;
      draftBody = form.body;
      seeded = next;
    });
  }
  $effect(() => seedForm());

  async function saveDraft(): Promise<boolean> {
    if (draftSaving) return false;
    draftSaving = true;
    try {
      await product.updateDraft({ title: draftTitle, body_md: draftBody });
      changedElsewhere = false;
      await tick(); // Let the acknowledged detail reseed while the snapshot is protected.
      toasts.success('Draft saved');
      return true;
    } catch (e) {
      toastError('Couldn’t save the draft', e);
      return false;
    } finally {
      draftSaving = false;
    }
  }

  /** Save unsaved edits before opening PublishDialog so the preview & outward
   *  write never silently send stale/empty saved content. */
  async function publishDraft(mode: 'story' | 'rfc'): Promise<void> {
    if (draftSaving) return;
    if (draftDirty) {
      const owns = product.captureSelection();
      const saved = await saveDraft();
      if (!saved || !owns()) return;
      await tick();
      if (!owns() || draftDirty) return; // New edits arrived during the save.
    }
    onpublish(mode);
  }

  /**
   * Paste handler for the draft body `<textarea>`. When the clipboard contains
   * an image, upload it via the AttachmentsPanel's uploadBlob action, then
   * splice `![filename](attachment:<id>)` at the caret so the markdown body
   * references the attachment portably (not a blob URL).
   */
  async function handleBodyPaste(e: ClipboardEvent): Promise<void> {
    if (!e.clipboardData) return;
    for (const item of Array.from(e.clipboardData.items)) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        e.preventDefault();
        const blob = item.getAsFile();
        if (!blob || !panelRef) return;
        const idx = ++bodyScreenshotIdx;
        const filename = `screenshot-${idx}.png`;
        try {
          const textarea = e.currentTarget as HTMLTextAreaElement;
          const caretPos = textarea.selectionStart ?? draftBody.length;
          const att = await panelRef.uploadBlob(blob, { filename, kind: 'image' });
          // Splice the markdown reference at the caret position.
          const token = `![${att.filename}](attachment:${att.id})`;
          draftBody =
            draftBody.slice(0, caretPos) + token + draftBody.slice(caretPos);
        } catch (ex) {
          toastError('Couldn’t upload the screenshot', ex);
        }
        return; // only handle the first image item
      }
    }
  }
</script>

<div class="two-col draft-layout">
  <!-- Left: title + body editor + save + publish bar -->
  <div class="col-left">
    <div class="draft-section">
      <div class="draft-hint">
        {#if navigation.outside(story.id)}
          “{story.title}” is outside your filter. <button class="link" onclick={navigation.showCurrent}>Show current</button>
        {:else}
          Next: explore the story with
          <button class="link" disabled={draftSaving} onclick={() => discover('analysis')}>{draftDirty ? 'Save and open Analysis' : 'Analysis'}</button>
          or
          <button class="link" disabled={draftSaving} onclick={() => discover('questions')}>{draftDirty ? 'Save and open Questions' : 'Questions'}</button>
        {/if}
      </div>

      <div class="field">
        <label class="label" for="draft-title">Title</label>
        <input dir="auto"
          id="draft-title"
          class="input wide-input"
          bind:value={draftTitle}
          placeholder="e.g. Players can set a weekly deposit limit"
          spellcheck="false"
        />
      </div>

      <div class="field">
        <label class="label" for="draft-body">Body (Markdown)</label>
        <textarea dir="auto"
          id="draft-body" bind:this={body}
          class="textarea"
          bind:value={draftBody}
          rows={14}
          placeholder="e.g. As a player, I want to cap my weekly deposits… (or paste meeting notes)"
          spellcheck="false"
          onpaste={handleBodyPaste}
        ></textarea>
      </div>

      {#if changedElsewhere && draftDirty}<ChangedElsewhere change="changed" noun="draft" />{/if}
      <div class="draft-save-row">
        <span class="ellipsis" title={draftTitle}>{draftTitle || 'Untitled'}</span>
        <button
          class="btn"
          onclick={saveDraft}
          disabled={draftSaving || !draftDirty}
          title={draftDirty ? undefined : 'No unsaved changes'}
        >
          {draftSaving ? 'Saving…' : draftDirty ? 'Save draft' : 'Saved'}
        </button>
        <button class="btn primary" aria-haspopup="menu" disabled={draftSaving} onclick={publishMenu}>Publish…</button>
      </div>
      <div class="publish-bar">
        <button class="btn" disabled={draftSaving} onclick={() => void publishDraft('rfc')}>
          Publish as Confluence RFC…
        </button>
        <button class="btn primary" disabled={draftSaving} onclick={() => void publishDraft('story')}>
          Publish as Jira story…
        </button>
      </div>
    </div>
  </div>

  <!-- Right: Transcripts + Attachments -->
  <div class="col-right">
    <StoryTranscripts />

    <!-- Attachments panel: paste/drag/file-picker with previews. -->
    <!-- bind:this captures the exported uploadBlob action. -->
    <AttachmentsPanel bind:this={panelRef} />
  </div>
</div>

<style>
  /* ── Two-column grid ───────────────────────────────────────── */
  .two-col {
    display: grid;
    grid-template-columns: minmax(0, 1.6fr) minmax(0, 1fr);
    gap: 20px;
    align-items: start;
  }
  .col-left {
    min-width: 0;
  }
  .col-right {
    min-width: 0;
  }

  /* Responsive: collapse to a single column at tablet width and below */
  @media (max-width: 1024px) {
    .two-col {
      grid-template-columns: 1fr;
    }
  }

  /* ── Draft editing ─────────────────────────────────────────── */
  .draft-section {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding-top: 4px;
  }
  .draft-hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    background: var(--accent-faint);
    border: 1px solid var(--accent-soft-strong);
    border-radius: var(--radius-s);
    padding: 8px 12px;
    line-height: 1.5;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .label {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  /* Shared .input (app.css); these two span their form's width. */
  .wide-input {
    width: 100%;
    box-sizing: border-box;
  }
  .textarea {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    font-family: var(--font-mono);
    padding: 8px 10px;
    outline: none;
    width: 100%;
    box-sizing: border-box;
    resize: vertical;
    line-height: 1.55;
  }
  .textarea:focus {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .link { color: var(--accent-text); text-decoration: underline; font: inherit; background: none; border: none; cursor: pointer; padding: 0; }
  .draft-save-row {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    justify-content: flex-end;
  }
  .draft-save-row > span { min-inline-size: 0; margin-inline-end: auto; color: var(--text-dim); }
  .draft-save-row .primary { display: none; }
  @media (max-width: 1024px) {
    .draft-section .publish-bar { display: none; }
    .draft-save-row .primary { display: inline-flex; }
    .draft-save-row { position: sticky; inset-block-end: 0; background: var(--surface); padding-block: var(--sp-2); z-index: 1; }
    .draft-section .textarea { block-size: clamp(120px, 29dvh, 320px); }
  }
  /* Save is a quiet, neutral action; the publish bar below owns the one
     filled button in this pane. */

  /* ── Publish bar ───────────────────────────────────────────── */
  .publish-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 14px;
    border-top: 1px solid var(--border);
    flex-wrap: wrap;
  }
</style>
