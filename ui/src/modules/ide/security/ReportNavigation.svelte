<script lang="ts">
  import { router } from '../../../lib/router.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { ReportReturn } from './reportReturn';

  let { reportReturn, onBack, jump, draftButton }: {
    reportReturn: ReportReturn;
    onBack: () => void;
    jump?: () => void;
    draftButton?: HTMLButtonElement;
  } = $props();
  let back: HTMLButtonElement;
  let skip = $state<HTMLButtonElement>();
  const draft = $derived(!router.pendingTarget && router.parts.join('/') === 'ide/security' ? draftButton : undefined);

  // A refresh can remove the jump while it owns focus.
  $effect.pre(() => {
    if (!jump && skip && document.activeElement === skip) back.focus({ preventScroll: true });
  });
  const hintId = $props.id();

  function moveToDraft(event: KeyboardEvent) {
    if (!draft || event.key !== 'ArrowDown' || event.altKey || event.ctrlKey || event.metaKey ||
        event.shiftKey || event.isComposing || event.defaultPrevented || draft.disabled ||
        !draft.getClientRects().length || draft.closest('[inert], [aria-hidden="true"]')) return;
    event.preventDefault();
    draft.focus();
  }
</script>

{#if jump}
  <button type="button" class="btn small skip-results" onclick={jump}
    aria-label="Go to findings" aria-keyshortcuts={draft ? 'ArrowDown' : undefined}
    aria-describedby={draft ? hintId : undefined}
    bind:this={skip}
    onkeydown={moveToDraft}>
    Go to findings
    {#if draft}<span aria-hidden="true">↓ Draft button</span>{/if}
  </button>
  {#if draft}<span hidden id={hintId}>Down arrow focuses the draft button</span>{/if}
{/if}
<button type="button" class="btn small ghost back" data-report-back bind:this={back} use:reportReturn.focusEntry onclick={onBack} aria-label="Back to IDE" title="Back to IDE">
  <Icon name="chevronLeft" size={14} /><span>Back to IDE</span>
</button>

<style>
  /* Reserve space while focused so the jump never covers the title. */
  .skip-results:not(:focus) { position: absolute; clip-path: inset(50%); pointer-events: none; }
  .skip-results:focus { flex-direction: column; gap: 0; line-height: 1.15; block-size: auto; }
  .skip-results span { font-size: var(--fs-xs); color: var(--text-dim); }
  .back:dir(rtl) :global(svg) { transform: scaleX(-1); }
  @media (max-width: 640px) { .back span { display: none; } }
</style>
