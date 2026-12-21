<script lang="ts">
  // The PR Summary's Conversation: general comment threads (GitHub review
  // summaries among them, with their verdict chip) and the new-comment
  // composer. The draft is the parent's (bound), so its leave-guard sees it.
  // Edit / delete / reactions come down from PrDetail via pr-comment-ctx.
  import { onDestroy, tick } from 'svelte';
  import type { PrComment, PrCommit } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import { scrollBehavior } from '../../lib/motion';
  import CommentThread from './CommentThread.svelte';
  import { isComposerSubmitKey } from './gitUiHelpers';
  import {
    findPostPushReplies,
    findUnansweredQuestions,
    hasUnverifiedPollPush,
    resolveUnansweredQuestionNavigation,
    type ObservedPushEvent,
  } from './prReviewSignals';

  interface Props {
    comments: PrComment[];
    inlineComments?: PrComment[];
    commits?: PrCommit[] | null;
    prAuthor?: string;
    headSha?: string | null;
    /** Authoritative recorded push boundary timestamp when available (OT-14.15). */
    explicitLastPushAt?: string | null;
    /** Push events (recorded vs poll-observed) so delayed polling surfaces unavailable (OT-14.15). */
    observedPushEvents?: readonly ObservedPushEvent[];
    /** Paths present in the current PR diff (null when diff not loaded yet; used to detect removed paths on H2, OT-14.14). */
    diffPaths?: ReadonlySet<string> | null;
    /** External request from PrInsightsPanel to focus & scroll to a conversation thread (OT-14.14). */
    jumpThreadRequest?: { threadId: string; seq: number } | null;
    onjumpfile?: (path: string, line?: number | null, side?: 'old' | 'new' | null) => void;
    number: number;
    repoLabel: string;
    providerName: string;
    /** `PrDetail.reactions_supported` — false: say so once, quietly. */
    reactionsSupported: boolean | undefined;
    draft: string;
    posting: boolean;
    onpost: () => void;
    onreply: (parentId: string, body: string) => Promise<void>;
    onresolve: (threadId: string, resolved: boolean) => Promise<void>;
  }
  let { comments, inlineComments = [], commits = null, prAuthor = '', headSha = null, explicitLastPushAt = null, observedPushEvents = [], diffPaths = null, jumpThreadRequest = null, onjumpfile, number, repoLabel, providerName, reactionsSupported, draft = $bindable(), posting, onpost, onreply, onresolve }: Props = $props();
  const noReactions = $derived(
    reactionsSupported === false ? `${providerName === 'Bitbucket' ? 'Bitbucket Cloud' : providerName} has no reactions` : null,
  );
  // Hide bodyless GitHub DISMISSED review markers from general comment bubbles
  // (their verdict is rendered cleanly in PrSideColumn's Reviewers section, OT-14.17).
  const visibleComments = $derived(
    comments.filter((c) => !(c.review_state === 'dismissed' && c.body.trim() === '')),
  );
  const allThreads = $derived([...visibleComments, ...inlineComments]);
  const postPush = $derived(
    findPostPushReplies(allThreads, commits, {
      headSha,
      prAuthor,
      explicitLastPushAt,
      observedPushEvents,
    }),
  );
  const pollPushUnavailable = $derived(
    !postPush.pushBoundaryAvailable && hasUnverifiedPollPush(observedPushEvents),
  );
  const unanswered = $derived(
    findUnansweredQuestions(allThreads, prAuthor, { headSha, lastPushAt: postPush.lastAuthorPushAt }),
  );
  let questionIdx = $state(0);
  let focusedThreadId = $state<string | null>(null);
  const activeQuestion = $derived(
    unanswered.items.length > 0 ? unanswered.items[questionIdx % unanswered.items.length] : null,
  );
  const unresolvedInline = $derived(inlineComments.filter((c) => !c.resolved));
  let inlineOpen = $state(false);
  let showAllInlineForJump = $state(false);
  const displayedInline = $derived(showAllInlineForJump ? inlineComments : unresolvedInline);

  async function focusConversationThread(threadId: string): Promise<void> {
    focusedThreadId = threadId;
    const inlineMatch = inlineComments.find((c) => (c.thread_id ?? c.id) === threadId);
    if (inlineMatch) {
      if (inlineMatch.resolved) showAllInlineForJump = true;
      inlineOpen = true;
      await tick();
    }
    const el =
      document.querySelector(`[data-thread-id="${CSS.escape(threadId)}"]`) ??
      document.querySelector(`[data-comment-root-id="${CSS.escape(inlineMatch?.id ?? threadId)}"]`);
    el?.scrollIntoView({ block: 'center', behavior: scrollBehavior() });
  }

  let handledJumpSeq = 0;
  $effect(() => {
    const req = jumpThreadRequest;
    if (!req || req.seq === handledJumpSeq) return;
    handledJumpSeq = req.seq;
    void focusConversationThread(req.threadId);
  });

  async function jumpToQuestion(step = 0): Promise<void> {
    if (unanswered.items.length === 0) return;
    questionIdx = (questionIdx + step + unanswered.items.length) % unanswered.items.length;
    const target = unanswered.items[questionIdx];
    const nav = resolveUnansweredQuestionNavigation(target, { inlineComments, diffPaths });
    if (nav.kind === 'jump_file' && onjumpfile) {
      focusedThreadId = target.threadId;
      onjumpfile(nav.path, nav.line, nav.side);
      return;
    }
    await focusConversationThread(target.threadId);
  }

  function postPushRepliesInThread(c: PrComment): PrComment[] {
    const out: PrComment[] = [];
    if (postPush.postPushCommentIds.has(c.id)) out.push(c);
    for (const r of c.replies ?? []) {
      if (postPush.postPushCommentIds.has(r.id)) out.push(r);
    }
    return out;
  }

  function onDraftKey(e: KeyboardEvent): void {
    if (isComposerSubmitKey(e)) {
      e.preventDefault();
      if (!posting && draft.trim() !== '') onpost();
    }
  }

  let scrollTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    if (scrollTimer !== null) {
      clearTimeout(scrollTimer);
      scrollTimer = null;
    }
  });

  function scrollIntoViewOnFocus(e: FocusEvent): void {
    const el = e.currentTarget as HTMLElement;
    if (scrollTimer !== null) clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      scrollTimer = null;
      if (el.isConnected) el.scrollIntoView({ block: 'center', behavior: scrollBehavior() });
    }, 250);
  }
</script>

<section class="prd-comments">
  <h3 class="prd-h">Conversation <span class="dim">{visibleComments.length}</span></h3>
  {#if noReactions}<p class="dim prd-note" data-testid="pr-no-reactions">{noReactions}</p>{/if}
  {#if unanswered.totalUnanswered > 0 && activeQuestion}
    <div class="card pc-qbar" data-testid="pr-unanswered-bar">
      <Icon name="help" size={13} />
      <div class="pc-qbar-body">
        <span class="pc-qbar-title">{plural(unanswered.totalUnanswered, 'unanswered question')}</span>
        <span class="dim pc-qbar-excerpt">{activeQuestion.askedBy}: {activeQuestion.excerpt}</span>
      </div>
      <div class="pc-qbar-actions">
        <button type="button" class="btn small ghost" onclick={() => void jumpToQuestion(0)}>Jump</button>
        {#if unanswered.totalUnanswered > 1}
          <button type="button" class="btn small ghost" aria-label="Next unanswered question" title="Next unanswered question" onclick={() => void jumpToQuestion(1)}>
            <Icon name="chevronRight" size={12} />
          </button>
        {/if}
      </div>
    </div>
  {/if}
  {#if postPush.entries.length > 0}
    <div class="pc-postpush" data-testid="pr-post-push-banner">
      <Badge tone="info" label="{plural(postPush.entries.length, 'reply', 'replies')} after last push" />
    </div>
  {:else if pollPushUnavailable && postPush.pushBoundaryNote}
    <p class="dim prd-note" data-testid="pr-post-push-unavailable">{postPush.pushBoundaryNote}</p>
  {/if}
  {#if displayedInline.length > 0}
    <div class="card pc-inline">
      <button
        type="button"
        class="pc-inline-toggle"
        aria-expanded={inlineOpen}
        onclick={() => (inlineOpen = !inlineOpen)}
      >
        <Icon name={inlineOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <span>Unresolved inline threads ({unresolvedInline.length})</span>
      </button>
      {#if inlineOpen}
        <div class="pc-inline-list">
          {#each displayedInline as c (c.id)}
            {@const matchedPostPush = postPushRepliesInThread(c)}
            {@const tid = c.thread_id ?? c.id}
            <div
              class="pc-inline-item"
              class:pc-focused={focusedThreadId === tid}
              data-thread-id={tid}
              data-comment-root-id={c.id}
              data-post-push-ids={matchedPostPush.length > 0 ? matchedPostPush.map((m) => m.id).join(',') : undefined}
            >
              <CommentThread
                comment={c}
                {onreply}
                {onresolve}
                postPushCommentIds={postPush.postPushCommentIds}
                onjump={c.path && onjumpfile && (diffPaths === null || diffPaths.has(c.path)) ? () => onjumpfile(c.path!, c.line, c.side) : undefined}
              />
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
  {#each visibleComments as c (c.id)}
    {@const matchedPostPush = postPushRepliesInThread(c)}
    {@const tid = c.thread_id ?? c.id}
    <div
      class="card prd-thread"
      class:pc-focused={focusedThreadId === tid}
      data-thread-id={tid}
      data-comment-root-id={c.id}
      data-post-push-ids={matchedPostPush.length > 0 ? matchedPostPush.map((m) => m.id).join(',') : undefined}
    >
      <CommentThread comment={c} {onreply} {onresolve} postPushCommentIds={postPush.postPushCommentIds} />
    </div>
  {:else}
    <p class="dim prd-none">No comments yet.</p>
  {/each}
  <div class="new-comment card">
    <textarea dir="auto" class="input" rows="3" bind:value={draft} disabled={posting} aria-label="New comment" placeholder="Leave a comment… (⌘↵ to post)" onkeydown={onDraftKey} onfocus={scrollIntoViewOnFocus}></textarea>
    <div class="row prd-compose-foot">
      <span class="hint dim pc-hint">Posts to PR #{number} on {repoLabel} · visible to the author and reviewers</span>
      <button class="btn small pc-post" disabled={posting || draft.trim() === ''} title="Post comment (⌘↵)" onclick={onpost}>
        {posting ? 'Posting…' : 'Post comment'}
      </button>
    </div>
  </div>
</section>

<style>
  .prd-h {
    margin: 0 0 8px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .prd-note { margin: 0 0 8px; font-size: var(--fs-xs); }
  .pc-qbar { display: flex; align-items: center; gap: 8px; padding: 8px 12px; margin-block-end: 8px; color: var(--warning); }
  .pc-qbar-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .pc-qbar-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .pc-qbar-excerpt { font-size: var(--fs-xs); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pc-qbar-actions { display: inline-flex; align-items: center; gap: 4px; flex: none; }
  .pc-postpush { margin-block-end: 8px; }
  .pc-focused { outline: 1px solid var(--accent-solid); outline-offset: 1px; border-radius: var(--radius-s); }
  .pc-inline { margin-bottom: 10px; padding: 6px 12px; }
  .pc-inline-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 4px 0;
    border: none;
    background: none;
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
    text-align: start;
  }
  .pc-inline-list { border-top: 1px solid var(--border); margin-top: 4px; padding-top: 4px; }
  .pc-inline-item + .pc-inline-item { border-top: 1px solid var(--separator); }
  .prd-thread { padding: 4px 14px 8px; margin-bottom: 8px; }
  .prd-none { font-size: var(--fs-s); margin: 0 0 8px; }
  .new-comment { padding: 12px; }
  .new-comment textarea { width: 100%; }
  .prd-compose-foot { justify-content: flex-end; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 8px; }
  .pc-hint { flex: 1 1 220px; min-width: 0; font-size: var(--fs-xs); }
  @media (max-width: 1024px) {
    .new-comment textarea { font-size: var(--fs-l); }
  }
  @media (pointer: coarse) {
    .pc-post { min-block-size: 44px; }
  }
</style>
