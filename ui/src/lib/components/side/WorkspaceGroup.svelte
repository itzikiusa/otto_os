<script lang="ts">
  // One workspace of the Agents and Threads lists: a quiet heading that folds,
  // with its count and "New … in this workspace", over that workspace's rows.
  import type { Snippet } from 'svelte';
  import Icon from '../Icon.svelte';
  import InboxFold from '../InboxFold.svelte';

  interface Props {
    name: string;
    count: number;
    expanded: boolean;
    testid: string;
    /** Absent while a filter holds every group open. */
    ontoggle?: () => void;
    newLabel: string;
    onnew: () => void;
    children: Snippet;
  }
  let { name, count, expanded, testid, ontoggle, newLabel, onnew, children }: Props = $props();
</script>

<div class="wg">
  <InboxFold label={name} {count} {expanded} sticky folder flat {testid} {ontoggle} {children} />
  <button type="button" class="icon-btn wg-new reveal-on-hover" aria-label={newLabel} title={newLabel} onclick={onnew}><Icon name="plus" size={12} /></button>
</div>

<style>
  .wg { position: relative; flex-shrink: 0; }
  .wg-new { position: absolute; inset-block-start: 2px; inset-inline-end: 24px; z-index: var(--z-sticky); inline-size: 22px; block-size: 22px; }
  @media (pointer: coarse), (max-width: 640px) {
    .wg :global(.if-fold.folder), .wg :global(.if-head) { min-block-size: 44px; padding-inline-end: 52px; }
    .wg-new { inset-block-start: 0; inset-inline-end: 0; inline-size: 44px; block-size: 44px; opacity: 1; }
  }
</style>
