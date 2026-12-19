<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import DiffNoteEditor from './DiffNoteEditor.svelte';
  import { noteWhere } from './runtime/reviewNotes';
  import { reviewNotes } from './runtime/reviewNotes.svelte';
  import { sameAnchor, type NoteAnchor, type ReviewDrafts } from './runtime/reviewDrafts.svelte';

  let { drafts, threadId, active }: { drafts: ReviewDrafts; threadId: string; active: NoteAnchor | null } = $props();
  let selected = $state.raw<NoteAnchor | null>(null);
  const rest = $derived(drafts.list.filter(n => !active || !sameAnchor(n, active)));
  const where = (anchor: NoteAnchor) => `${anchor.path} · ${noteWhere(anchor)}`;

  function finish(comment?: string): void {
    if (!selected) return;
    if (comment) reviewNotes.add(threadId, { ...selected, comment });
    drafts.remember(selected, '');
    selected = null;
  }
</script>

{#if drafts.failed || reviewNotes.failed}
  <LoadState what="review notes" variant="compact" errorTitle="Review notes not saved" empty
    error="Keep this window open and retry to save your changes on this device."
    onretry={() => { if (reviewNotes.failed) reviewNotes.persist(); if (drafts.failed) drafts.persist(); }} />
{/if}
{#if rest.length}
  <div class="unfinished">
    {#each rest as n}
      <button type="button" class="btn small ghost" data-testid="diff-resume-note" title={where(n)} onclick={() => (selected = n)}>
        Continue note <bdi class="ellipsis" dir="ltr">{where(n)}</bdi>
      </button>
    {/each}
  </div>
{/if}
{#if selected}
  <Modal title="Continue note" onclose={() => (selected = null)}>
    <p>Original lines from {selected.target === 'working' ? 'the working tree' : selected.target}</p>
    <pre class="mono" dir="ltr">{selected.quote}</pre>
    <DiffNoteEditor where={where(selected)} initial={drafts.text(selected)}
      onchange={v => selected && drafts.remember(selected, v)} onsave={finish} oncancel={() => finish()} />
  </Modal>
{/if}

<style>
  .unfinished { flex-shrink: 0; max-block-size: min(20vh, 8rem); overflow-y: auto; padding: var(--sp-1) var(--sp-2); }
  .unfinished { display: flex; flex-direction: column; align-items: flex-start; }
  .unfinished button { max-inline-size: 100%; flex-shrink: 0; }
  pre { max-block-size: 24vh; overflow: auto; background: var(--bg); padding: var(--sp-2); }
  p { overflow-wrap: anywhere; }
</style>
