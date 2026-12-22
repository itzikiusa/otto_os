<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { ScratchComment } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { leaf } from '../../../lib/scratches/mockupFiles';
  import type { ReviewNotes } from './reviewNotes.svelte';
  interface Props {
    feedback: ReviewNotes;
    entry: string;
    fragment: string;
    canPin: boolean;
    canPost: boolean;
    onplace: () => void;
    onjump: (note: ScratchComment) => void;
    onclose: () => void;
  }
  let { feedback, entry, fragment, onplace, onjump, onclose, canPost, canPin }: Props = $props();
  let resolved = $state(false);
  let all = $state(false);
  const visible = $derived(feedback.notes.filter(c => (all || c.entry === entry) && (resolved || !c.resolved)));
  const editable = $derived(auth.can('agents','edit'));
  const target = $derived((entry || leaf(feedback.path)) + (fragment ? '#' + fragment : ''));

  async function add(e: Event) {
    e.preventDefault();
    if (canPost && await feedback.add(entry, fragment)) {
      resolved = false;
      all = false;
    }
  }
</script>

<aside data-testid="mockup-comments" aria-label="Review comments">
  <div class="review-row top">
    <strong>Comments · {feedback.count} open</strong>
    <button type="button" class="icon-btn" aria-label="Close comments" title="Close comments" onclick={onclose}><Icon name="x" size={14} /></button>
  </div>
  <div class="scroll">
    {#if editable && canPost}
      <form onsubmit={add}>
        <label for="review-draft" title={target} dir="auto">{target}</label>
        {#if feedback.pin}
          <div class="review-row pinned">
            <Icon name="pin" size={13} /><span>{feedback.pin.label || 'Pinned position'}</span>
            <button class="icon-btn" type="button" aria-label="Remove pin" title="Remove pin" disabled={feedback.busy} onclick={() => feedback.pin = null}><Icon name="x" size={12} /></button>
          </div>
        {/if}
        <textarea dir="auto" class="grow input" id="review-draft" placeholder="What would you change?" aria-label="New comment" style:--min-rows={3} maxlength="4000"
          onkeydown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) void add(e); }}
          disabled={feedback.busy} bind:value={feedback.draft}></textarea>
        <div class="review-row">
          {#if canPin}
            <button type="button" class="btn ghost small" disabled={feedback.busy} onclick={onplace}><Icon name="pin" size={13} />{feedback.pin ? 'Move pin' : 'Pin on page'}</button>
          {/if}
          <button type="submit" class="btn primary small send" disabled={!feedback.draft.trim() || feedback.busy}>Add comment</button>
        </div>
      </form>
    {:else if !canPost}
      <p>Open an HTML page to add feedback.</p>
    {:else}
      <p>You have view access.</p>
    {/if}
    {#if feedback.failure}<p class="error" use:announceShown={{text: feedback.failure, assertive: true}}>{feedback.failure}</p>{/if}
    {#if feedback.error}<LoadState what="comments" error={feedback.error} variant="compact" empty onretry={() => feedback.retry()} />{/if}
    <div class="review-row filters">
      {#if entry}<label><input type="checkbox" bind:checked={all} /> All pages</label>{/if}
      <label><input type="checkbox" bind:checked={resolved} /> Show resolved</label>
    </div>
    {#each visible.toReversed() as note (note.id)}
      <article class:resolved={note.resolved}>
        <button type="button" class="location" title="Show in preview" onclick={() => onjump(note)}>
          <Icon name={note.pin ? 'pin' : 'file'} size={13} />
          <span dir="auto">{note.entry || leaf(note.path)}{note.fragment ? '#' + note.fragment : ''}</span>
        </button>
        {#if note.pin?.label}<blockquote>{note.pin.label}</blockquote>{/if}
        <p dir="auto">{note.body}</p>
        <div class="review-row">
          <time datetime={note.created_at}>{new Date(note.created_at).toLocaleString(undefined, { dateStyle: 'short', timeStyle: 'short' })}</time>
          {#if editable}<button type="button" class="btn ghost small" disabled={feedback.busy} onclick={() => void feedback.toggle(note)}>{note.resolved ? 'Reopen' : 'Resolve'}</button>{/if}
        </div>
      </article>
    {:else}
      {#if !feedback.error}
        <p use:announceShown={feedback.loading ? "" : "No comments here"}>{feedback.loading ? 'Loading comments…' : resolved ? 'No comments yet.' : 'No open comments here.'}</p>
      {/if}
    {/each}
  </div>
  <footer>
    <button class="btn small" type="button" disabled={!feedback.count} onclick={() => void feedback.copyOpen()}><Icon name="copy" size={13} />Copy all open comments</button>
    <span>Private to your Otto account</span>
  </footer>
</aside>

<style>
  aside { block-size: 100%; min-inline-size: 0; display: flex; flex-direction: column; border-inline-start: 1px solid var(--border); background: var(--surface); }
  .scroll { flex: 1; overflow: auto; padding-inline: var(--sp-5); overflow-wrap: anywhere; }
  .top, footer { padding: var(--sp-5); }
  .review-row { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); flex-wrap: wrap; }
  form, footer { display: grid; gap: var(--sp-3); }
  form { grid-template-columns: minmax(0, 1fr); }
  textarea { inline-size: 100%; block-size: auto; resize: vertical; min-block-size: 72px; padding: var(--sp-3); }
  .send { margin-inline-start: auto; }
  .filters { margin-block: var(--sp-5); }
  label, .pinned, time, footer span, blockquote { font-size: var(--fs-s); color: var(--text-dim); }
  label { display: flex; align-items: center; gap: var(--sp-2); }
  .pinned span, .location span { flex: 1; min-inline-size: 0; }
  article, footer { border-block-start: 1px solid var(--border); }
  article { padding-block: var(--sp-4); }
  article p { white-space: pre-wrap; margin-block: var(--sp-4); user-select: text; }
  article.resolved { color: var(--text-dim); }
  .location { display: flex; inline-size: 100%; gap: var(--sp-3); border: 0; background: transparent; padding: var(--sp-2) 0; text-align: start; color: var(--accent-text); font-size: var(--fs-s); }
  .location:hover { text-decoration: underline; }
  blockquote { margin: var(--sp-2) 0; padding-inline-start: var(--sp-4); border-inline-start: 2px solid var(--border); }
  footer { text-align: center; }
  .error { color: var(--danger); }
  @media (pointer: coarse) { aside button { min-block-size: 40px; } }
</style>
