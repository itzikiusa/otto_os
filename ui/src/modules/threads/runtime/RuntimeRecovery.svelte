<script lang="ts">
  import { tick } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { runtimeDrafts, type RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
  import { addComposerContext } from './composerContext';
  import { EXCERPT_UNITS, recentContext, recentMessages } from './recentMessages';
  import type { RuntimeProjection } from './projection';

  // This dialog only prepares the next send. Cancel never writes a draft.
  let { sessionId, draft, projection, agent, ready, onprepared, onrestore }: {
    sessionId: string;
    draft: RuntimeComposerDraft;
    projection: RuntimeProjection | null;
    agent: string;
    ready: boolean;
    onprepared: () => void;
    onrestore?: () => void;
  } = $props();
  const fullNotice = 'Remove a context item before adding recent messages.';
  const staleNotice = 'This thread changed. Close this window and review the conversation again.';
  let preview = $state.raw<ReturnType<typeof recentMessages> | null>(null);
  let excerpt = $state('');
  let restore = $state(false);
  let source = $state('');
  const stamp = $derived(JSON.stringify([sessionId, agent, projection?.session?.account_id, projection?.turns.at(-1)?.id]));
  const stale = $derived(!ready || source !== stamp);
  const canRestore = $derived(!!onrestore && !draft.text && !draft.images.length && !draft.context.length);
  const full = $derived(draft.context.length >= 32 && !draft.context.some(c => c.id === 'recovery:' + sessionId));

  export function open(): void {
    if (!ready || !projection) return;
    source = stamp;
    preview = recentMessages(projection);
    excerpt = preview.text;
    restore = canRestore;
  }

  function prepare(include: boolean): void {
    if (stale || !runtimeDrafts.owns(sessionId, draft) || (include && (!excerpt.trim() || full))) return;
    const restoreRequest = restore && canRestore ? onrestore : null;
    if (include) draft.context = addComposerContext(draft.context, recentContext(sessionId, excerpt));
    draft.freshContext = true;
    draft.startError = null;
    draft.flushSave();
    preview = null;
    restoreRequest?.();
    void tick().then(onprepared);
  }
</script>

{#if preview}
  <Modal title="Start fresh with {agent}" width={620} onclose={() => (preview = null)}>
    <div class="recovery" data-testid="runtime-recovery">
      <p>The next message opens a new conversation in this thread. Your history and draft stay here. Review the draft before sending.</p>
      {#if preview?.count}
        <label>
          <span>Recent messages</span>
          <textarea bind:value={excerpt} dir="auto" spellcheck="false" rows={9} maxlength={EXCERPT_UNITS} aria-label="Recent messages"></textarea>
        </label>
        <p class="note">Text from completed turns can include pasted files. Tool output, reasoning and attachments are left out.{preview.limited ? ' Some messages were shortened or left out.' : ''}</p>
        {#if full}<p class="warning" use:announceShown={fullNotice}>{fullNotice}</p>{/if}
      {:else}
        <p class="note">There are no completed messages to carry over in the loaded conversation.</p>
      {/if}
      {#if canRestore}
        <label class="restore"><input type="checkbox" bind:checked={restore} />Restore the failed request and its attachments for editing</label>
      {/if}
      {#if stale}<p class="warning" use:announceShown={staleNotice}>{staleNotice}</p>{/if}
    </div>
    {#snippet footer()}
      <button type="button" class="btn ghost" onclick={() => (preview = null)}>Cancel</button>
      <button type="button" class="btn" class:primary={!preview?.count} disabled={stale} onclick={() => prepare(false)}>Start fresh</button>
      {#if preview?.count}
        <button type="button" class="btn primary" disabled={stale || full || !excerpt.trim()} onclick={() => prepare(true)}>Add to draft</button>
      {/if}
    {/snippet}
  </Modal>
{/if}

<style>
  .recovery { display: grid; gap: var(--sp-4); font-size: var(--fs-m); }
  .recovery p { margin: 0; overflow-wrap: anywhere; }
  .recovery label { display: grid; min-inline-size: 0; gap: var(--sp-2); }
  .recovery .restore { display: flex; align-items: center; }
  .recovery .note { color: var(--text-dim); font-size: var(--fs-s); }
  .recovery .warning { color: var(--danger); }
  .recovery textarea {
    inline-size: 100%;
    max-block-size: 35dvh;
    resize: vertical;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    font: inherit;
    line-height: 1.5;
    color: var(--text);
    background: var(--bg);
    padding: var(--sp-3);
  }
</style>
