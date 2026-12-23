<script lang="ts">
  // The header's one sync button: its label is the branch's next step (Fetch,
  // Pull 3, Push 2, Publish — syncStep.ts) and its arrow holds every other sync
  // action. While one runs, the arrow's place is Cancel. GitToolbar owns the
  // actions, their guards and their reasons; this only draws them.
  import Icon from '../../lib/components/Icon.svelte';
  import type { SyncStep } from './syncStep';

  interface Props {
    step: SyncStep;
    busy: boolean;
    disabled: boolean;
    title: string;
    /** Commits are ready and nothing else is pending: the header's accent. */
    primary?: boolean;
    /** The remote refused the last automatic fetch's sign-in. */
    refused?: boolean;
    onrun: () => void;
    onpeek?: () => void;
    onmenu: (e: MouseEvent) => void;
    /** Why there is nothing to list (no remote): the arrow is off and says so. */
    noMenu?: string;
    /** Set while a cancellable network operation runs. */
    oncancel?: () => void;
  }
  let { step, busy, disabled, title, primary = false, refused = false, onrun, onpeek, onmenu, noMenu, oncancel }: Props = $props();

  const ICON = { fetch: 'refresh', pull: 'gitPull', push: 'gitPush' } as const;
</script>

<div class="git-sync" role="group" aria-label="Sync" data-keep>
  <button
    type="button"
    class="btn small git-sync-main"
    class:primary
    class:refused
    data-verb={step.verb}
    data-testid="git-sync"
    aria-busy={busy}
    {disabled}
    {title}
    onclick={onrun}
    onpointerenter={onpeek}
    onfocus={onpeek}
  >
    <span class="git-sync-icon">{#if busy}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name={ICON[step.verb]} size={14} />{/if}</span>
    <span>{step.label}{#if step.count > 0}{' '}<span class="git-sync-count">{step.count}</span>{/if}</span>
  </button>
  {#if oncancel}
    <button type="button" class="btn small git-sync-more" data-testid="git-cancel-network" aria-label="Cancel" title="Stop the running {step.verb}" onclick={oncancel}
    ><Icon name="x" size={12} /></button>
  {:else}
    <button type="button" class="btn small git-sync-more" class:primary aria-haspopup="menu" aria-label="Sync options" disabled={!!noMenu} title={noMenu ?? 'Fetch, pull with another mode, or push'} onclick={onmenu}
    ><Icon name="chevronDown" size={12} /></button>
  {/if}
</div>

<style>
  .git-sync { display: inline-flex; align-items: center; flex: none; }
  .git-sync-main {
    gap: 6px;
    white-space: nowrap;
    border-start-end-radius: 0;
    border-end-end-radius: 0;
  }
  /* Not on the accent: the words would be unreadable there. */
  .git-sync-main.refused:not(.primary) { color: var(--warning); }
  .git-sync-icon { display: inline-grid; place-items: center; flex: none; inline-size: 14px; block-size: 14px; }
  .git-sync-count { font-weight: 600; font-variant-numeric: tabular-nums; }
  .git-sync .git-sync-more {
    margin-inline-start: -1px;
    padding-inline: 6px;
    border-start-start-radius: 0;
    border-end-start-radius: 0;
  }
  @media (pointer: coarse) {
    .git-sync :global(.btn) { min-block-size: 44px; }
    .git-sync .git-sync-more { min-inline-size: 44px; }
  }
</style>
