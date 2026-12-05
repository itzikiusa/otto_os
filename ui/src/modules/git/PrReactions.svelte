<script lang="ts">
  // Emoji reactions under one PR comment: a pill per reaction (yours
  // highlighted, tap to toggle) and an "add reaction" button whose eight
  // choices open in the shared, viewport-clamped context menu.
  import type { PrComment } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { plural } from '../../lib/plural';
  import type { PrCommentActions } from './pr-comment-ctx';
  import { REACTIONS, reactedByMe, reactionEmoji } from './pr-comments';

  interface Props {
    comment: PrComment;
    actions: PrCommentActions;
  }
  let { comment, actions }: Props = $props();
  const list = $derived(comment.reactions ?? []);
  const label = (key: string): string => REACTIONS.find((r) => r.key === key)?.label ?? key;

  function pick(e: MouseEvent): void {
    ctxMenu.show(
      e,
      REACTIONS.map((r) => ({
        label: `${r.emoji}  ${r.label}`,
        checked: reactedByMe(list, r.key),
        action: () => void actions.react(comment, r.key),
      })),
    );
  }
</script>

<div class="rx" role="group" aria-label="Reactions">
  {#each list as r (r.key)}
    <button class="chip rx-button" aria-pressed={r.me}
      aria-label="{label(r.key)}: {plural(r.count, 'reaction')}{r.me ? ', including yours' : ''}"
      title={r.me ? `Remove your ${label(r.key)} reaction` : `React with ${label(r.key)}`}
      onclick={() => void actions.react(comment, r.key)}>
      <span aria-hidden="true">{reactionEmoji(r.key)}</span><span class="num">{r.count}</span>
    </button>
  {/each}
  <button class="chip rx-button" aria-haspopup="menu" aria-label="Add a reaction" title="Add a reaction" onclick={pick}>
    <span aria-hidden="true">☺︎+</span>
  </button>
</div>

<style>
  .rx {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-block: 4px 2px;
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .rx-button {
      min-block-size: var(--hit-min);
      min-inline-size: var(--hit-min);
      justify-content: center;
    }
  }
</style>
