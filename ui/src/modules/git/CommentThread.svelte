<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  // One PR comment + its replies (recursive). Optional reply affordance; inside
  // a PR (pr-comment-ctx) also edit / delete your own comment and reactions.
  // A GitHub review summary wears its verdict chip and can only be replied to.
  import CommentThread from './CommentThread.svelte';
  import type { PrComment } from '../../lib/api/types';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { renderPrMarkdown } from './prMarkdown';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { focusFirstField } from '../../lib/inlineEdit';
  import { loadErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  import { fmtLocalDateTime } from '../../lib/dateFmt';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import PrReactions from './PrReactions.svelte';
  import { prCommentActions } from './pr-comment-ctx';
  import { isReviewSummary, replyingTo, reviewChip } from './pr-comments';
  import { isComposerSubmitKey, prCommentPostHint } from './gitUiHelpers';

  interface Props {
    comment: PrComment;
    onreply?: (parentId: string, body: string) => Promise<void>;
    /** Resolve/reopen the thread on the provider. Only offered on thread heads
     *  that carry a provider thread_id. */
    onresolve?: (threadId: string, resolved: boolean) => Promise<void>;
    /** Jump to the comment's file/line in the Files tab. */
    onjump?: () => void;
    /** Individual comment/reply IDs posted strictly after the author's last recorded push (OT-14.15). */
    postPushCommentIds?: ReadonlySet<string>;
    depth?: number;
    /** The thread head (set on replies): names who a reply-to-a-reply answers. */
    root?: PrComment;
  }
  let { comment, onreply, onresolve, onjump, postPushCommentIds, depth = 0, root }: Props = $props();
  const isPostPush = $derived(Boolean(postPushCommentIds?.has(comment.id)));

  const actions = prCommentActions();
  const summary = $derived(isReviewSummary(comment));
  const chip = $derived(comment.review_state ? reviewChip(comment.review_state) : null);
  const answers = $derived(root ? replyingTo(comment, root) : null);
  const canEdit = $derived(!!actions && comment.can_edit === true && !summary);
  const showReactions = $derived(!!actions && !summary && actions.reactionsSupported());

  // Edit in place: the body swaps for the composer, pre-filled.
  let editing = $state(false);
  let editText = $state('');
  let editBusy = $state(false);
  let editError = $state<string | null>(null);
  $effect(() => guardUnsaved(() => editing && editText !== comment.body, { what: 'comment edit' }));
  function ownMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Edit', icon: 'edit', action: () => { editText = comment.body; editError = null; editing = true; } },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void actions?.remove(comment) },
    ]);
  }
  async function saveEdit(): Promise<void> {
    if (!actions || editBusy || editText.trim() === '') return;
    editBusy = true;
    editError = null;
    try {
      await actions.edit(comment, editText.trim());
      editing = false;
    } catch (e) {
      editError = loadErrorText(e);
    } finally {
      editBusy = false;
    }
  }

  let replying = $state(false);
  let replyText = $state('');
  let busy = $state(false);
  let replyError = $state<string | null>(null);
  $effect(() => guardUnsaved(() => replying && replyText.trim() !== '', { what: 'comment reply' }));
  let resolveBusy = $state(false);

  // Thread status lives on the head comment; replies inherit the container.
  const isHead = $derived(depth === 0);
  const canResolve = $derived(isHead && onresolve != null && comment.thread_id != null);

  // On a phone the desktop 18px-per-level indent quickly eats the narrow width
  // for deep reply chains; halve it under ≤1024 via the shared viewport store
  // (no per-comment matchMedia listener).
  const indent = $derived(Math.min(depth, 4) * (viewport.isMobile ? 9 : 18));

  function onEditKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (!editBusy) editing = false;
    } else if (isComposerSubmitKey(e)) {
      e.preventDefault();
      void saveEdit();
    }
  }
  function onReplyKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (!busy) replying = false;
    } else if (isComposerSubmitKey(e)) {
      e.preventDefault();
      void submitReply();
    }
  }
  function onLocClick(e: MouseEvent): void {
    if (!comment.path) return;
    const locStr = comment.line !== null ? `${comment.path}:${comment.line}` : comment.path;
    if (onjump && !e.shiftKey) {
      onjump();
    } else {
      void copyWithToast(locStr, 'Location');
    }
  }

  async function submitReply(): Promise<void> {
    if (busy || !onreply || replyText.trim() === '') return;
    busy = true;
    replyError = null;
    try {
      await onreply(comment.id, replyText.trim());
      replying = false;
      replyText = '';
    } catch (e) {
      replyError = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  async function toggleResolved(): Promise<void> {
    if (!onresolve || comment.thread_id == null) return;
    resolveBusy = true;
    try {
      await onresolve(comment.thread_id, !comment.resolved);
    } finally {
      resolveBusy = false;
    }
  }
</script>

<div
  class="cmt"
  class:cmt-post-push={isPostPush}
  style="margin-inline-start: {indent}px"
  data-comment-id={comment.id}
  data-post-push={isPostPush ? 'true' : undefined}
>
  <div class="cmt-head">
    <span class="cmt-avatar">{comment.author.slice(0, 1).toUpperCase()}</span>
    <span class="cmt-author">{comment.author}</span>
    {#if isPostPush}
      <Badge tone="info" label="After push" testid="comment-post-push-badge" />
    {/if}
    {#if comment.path && comment.line !== null && depth === 0}
      <button
        type="button"
        class="chip mono cmt-loc cmt-loc-btn"
        title={onjump ? `Jump to ${comment.path}:${comment.line} (Shift-click to copy)` : `Copy ${comment.path}:${comment.line}`}
        onclick={onLocClick}
      >{comment.path}:{comment.line}</button>
    {/if}
    {#if isHead && comment.resolved}
      <span class="chip ok cmt-status" title="This thread is resolved on the provider">Resolved</span>
    {/if}
    {#if chip}<span class="cmt-review tone-{chip.tone}" title="GitHub review">{chip.label}</span>{/if}
    <span class="cmt-date dim" title={fmtLocalDateTime(comment.created_at)}>{rel(comment.created_at)}</span>
    {#if canEdit && !editing}
      <button class="btn small ghost cmt-more" aria-haspopup="menu" aria-label="Comment actions" title="Edit or delete your comment" onclick={ownMenu}>
        <Icon name="more" size={14} />
      </button>
    {/if}
  </div>
  {#if answers}<div class="cmt-answers dim" dir="auto">↪ replying to {answers}</div>{/if}
  {#if editing}
    <div class="cmt-actions">
      <textarea dir="auto" class="input" rows="3" bind:value={editText} disabled={editBusy} aria-label="Edit comment" onkeydown={onEditKey} use:focusFirstField></textarea>
      {#if editError}<p class="reply-error" use:announceShown={{ text: `Couldn’t save the comment. ${editError}`, assertive: true }}>Couldn’t save the comment. {editError}</p>{/if}
      <div class="cmt-compose-foot">
        <span class="cmt-compose-hint dim">{prCommentPostHint(actions?.postTarget?.(), 'edit')}</span>
        <button class="btn small" disabled={editBusy} onclick={() => (editing = false)}>Cancel</button>
        <button class="btn small primary" disabled={editBusy || editText.trim() === ''} title="Save comment (⌘↵)" onclick={saveEdit}>{editBusy ? 'Saving…' : 'Save'}</button>
      </div>
    </div>
  {:else}
    <div class="cmt-body md-body">
      <!-- renderPrMarkdown (lib/md renderMarkdown) escapes HTML before transforming -->
      {@html renderPrMarkdown(comment.body)}
    </div>
  {/if}
  {#if showReactions && actions}<div class="cmt-rx"><PrReactions {comment} {actions} /></div>{/if}
  {#if onreply || canResolve}
    <div class="cmt-actions">
      {#if replying}
        <textarea dir="auto" class="input" rows="2" bind:value={replyText} disabled={busy} aria-label="Reply" placeholder="Reply…" onkeydown={onReplyKey} use:focusFirstField></textarea>
        {#if replyError}<p class="reply-error" use:announceShown={{ text: `Couldn’t post reply. ${replyError}`, assertive: true }}>Couldn’t post reply. {replyError} Try Reply again.</p>{/if}
        <div class="cmt-compose-foot">
          <span class="cmt-compose-hint dim">{prCommentPostHint(actions?.postTarget?.(), 'reply')}</span>
          <button class="btn small" disabled={busy} onclick={() => (replying = false)}>Cancel</button>
          <button class="btn small primary" disabled={busy || replyText.trim() === ''} title="Post reply (⌘↵)" onclick={submitReply}>
            {busy ? 'Posting…' : 'Reply'}
          </button>
        </div>
      {:else}
        <div class="row cmt-action-row">
          {#if onreply}
            <button class="btn small ghost" onclick={() => (replying = true)}>Reply</button>
          {/if}
          {#if canResolve}
            <button
              class="btn small ghost"
              disabled={resolveBusy}
              title={comment.resolved ? 'Reopen this thread on the provider' : 'Mark this thread resolved on the provider'}
              onclick={toggleResolved}
            >{resolveBusy ? '…' : comment.resolved ? 'Reopen' : 'Resolve'}</button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  {#each comment.replies as r (r.id)}
    <CommentThread comment={r} {onreply} {postPushCommentIds} depth={depth + 1} root={root ?? comment} />
  {/each}
</div>

<style>
  .reply-error { margin: 0; color: var(--danger); font-size: var(--fs-s); }
  .cmt {
    padding: 8px 0 2px;
  }
  .cmt-head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 2px;
    flex-wrap: wrap;
  }
  .cmt-avatar {
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: var(--accent-soft-strong);
    color: var(--accent-text);
    font-size: var(--fs-xs);
    font-weight: 600;
    display: grid;
    place-items: center;
  }
  .cmt-author {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .cmt-date {
    font-size: var(--fs-xs);
  }
  .cmt-loc-btn {
    cursor: pointer;
    color: var(--accent-text);
  }
  .cmt-loc-btn:hover {
    background: var(--accent-soft);
  }
  .cmt-more { margin-inline-start: auto; padding-inline: 6px; }
  .cmt-review {
    padding: 0 8px;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .tone-success { color: var(--success); background: var(--success-soft); }
  .tone-warning { color: var(--warning); background: var(--warning-soft); }
  .tone-info { color: var(--info); background: var(--info-soft); }
  .tone-dim { color: var(--text-dim); background: var(--surface-2); }
  .cmt-answers { font-size: var(--fs-xs); margin-inline-start: 24px; }
  .cmt-rx { margin-inline-start: 24px; }
  @media (max-width: 1024px), (pointer: coarse) {
    .cmt-more { min-height: 44px; min-width: 44px; justify-content: center; }
  }
  .cmt-body {
    font-size: var(--fs-s);
    margin-inline-start: 24px;
  }
  .cmt-actions {
    margin: 4px 0;
    margin-inline-start: 24px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-width: 480px;
  }
  .cmt-compose-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px;
  }
  .cmt-compose-hint {
    flex: 1 1 180px;
    min-width: 0;
    font-size: var(--fs-xs);
  }

  /* ── Mobile + tablet (≤1024px) ──────────────────────────────────────────────
     The location chip can hold a long "path:line"; let it shrink + ellipsis so
     it never forces the head row (or the page) wider than the viewport. The
     reply box + buttons go full-width and grow their touch height on a phone. */
  @media (max-width: 1024px) {
    .cmt-loc {
      display: inline-block;
      min-width: 0;
      max-width: 100%;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      box-sizing: border-box;
    }
    .cmt-actions { max-width: 100%; }
    /* Markdown body can hold long unbroken tokens (URLs, paths) or wide images;
       break them and cap image width so a comment never pushes the page wider
       than the viewport. (Code blocks already side-scroll in their own box via
       the global .md-body pre rule.) */
    .cmt-body {
      overflow-wrap: anywhere;
      word-break: break-word;
    }
    .cmt-body :global(img) {
      max-width: 100%;
      height: auto;
    }
  }
  @media (max-width: 640px) {
    .cmt-body, .cmt-answers, .cmt-rx { margin-inline-start: 0; }
    .cmt-actions { margin-inline-start: 0; }
    .cmt-actions button { min-block-size: var(--hit-min); }
  }
</style>
