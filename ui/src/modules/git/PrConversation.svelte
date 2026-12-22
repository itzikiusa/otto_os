<script lang="ts">
  // The PR Summary's Conversation: general comment threads (GitHub review
  // summaries among them, with their verdict chip) and the new-comment
  // composer. The draft is the parent's (bound), so its leave-guard sees it.
  // Edit / delete / reactions come down from PrDetail via pr-comment-ctx.
  import { onDestroy } from 'svelte';
  import type { PrComment } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import CommentThread from './CommentThread.svelte';
  import { isComposerSubmitKey } from './gitUiHelpers';

  interface Props {
    comments: PrComment[];
    inlineComments?: PrComment[];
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
  let { comments, inlineComments = [], onjumpfile, number, repoLabel, providerName, reactionsSupported, draft = $bindable(), posting, onpost, onreply, onresolve }: Props = $props();
  const noReactions = $derived(
    reactionsSupported === false ? `${providerName === 'Bitbucket' ? 'Bitbucket Cloud' : providerName} has no reactions` : null,
  );
  const unresolvedInline = $derived(inlineComments.filter((c) => !c.resolved));
  let inlineOpen = $state(false);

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
  <h3 class="prd-h">Conversation <span class="dim">{comments.length}</span></h3>
  {#if noReactions}<p class="dim prd-note" data-testid="pr-no-reactions">{noReactions}</p>{/if}
  {#if unresolvedInline.length > 0}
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
          {#each unresolvedInline as c (c.id)}
            <div class="pc-inline-item">
              <CommentThread
                comment={c}
                {onreply}
                {onresolve}
                onjump={c.path && onjumpfile ? () => onjumpfile(c.path!, c.line, c.side) : undefined}
              />
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
  {#each comments as c (c.id)}
    <div class="card prd-thread">
      <CommentThread comment={c} {onreply} {onresolve} />
    </div>
  {:else}
    <p class="dim prd-none">No comments yet.</p>
  {/each}
  <div class="new-comment card">
    <textarea dir="auto" class="grow input" style:--min-rows={3} style:--max-rows={16} bind:value={draft} disabled={posting} aria-label="New comment" placeholder="Leave a comment… (⌘↵ to post)" onkeydown={onDraftKey} onfocus={scrollIntoViewOnFocus}></textarea>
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
