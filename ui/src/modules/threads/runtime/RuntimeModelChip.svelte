<script lang="ts">
  // The composer's model chip ("Claude Code · High"): opens the model and
  // effort picker for the next turn (RuntimeThread owns the popover).
  import ProviderIcon, { hasProviderIcon } from '../../../lib/components/ProviderIcon.svelte';

  interface Props {
    provider: string;
    label: string;
    expanded: boolean;
    disabled: boolean;
    showIcon: boolean;
    testId: string;
    onprefetch: () => void;
    onopen: () => void;
    el?: HTMLButtonElement | null;
  }
  let { provider, label, expanded, disabled, showIcon, testId, onprefetch, onopen, el = $bindable(null) }: Props = $props();
</script>

<button
  bind:this={el}
  type="button"
  class="rt-agent"
  class:iconed={showIcon && hasProviderIcon(provider)}
  aria-haspopup="dialog"
  aria-expanded={expanded}
  aria-label="Model for the next turn: {label}"
  title="Model and effort for the next turn · {label}"
  data-testid={testId}
  {disabled}
  onpointerenter={onprefetch}
  onclick={onopen}
>
  {#if showIcon && hasProviderIcon(provider)}<ProviderIcon {provider} size={13} />{/if}
  <span class="ellipsis" dir="auto">{label}</span>
</button>

<style>
  .rt-agent {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-inline-size: 100%;
    min-inline-size: 0;
    block-size: 28px;
    padding-inline: 6px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    font: inherit;
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rt-agent:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
  .rt-agent:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  /* Touch: a taller target without growing the desktop chip. */
  @media (pointer: coarse) {
    .rt-agent {
      block-size: calc(var(--hit-min) + 8px);
      min-inline-size: calc(var(--hit-min) + 8px);
    }
  }
  /* Give the label the width of the redundant icon on narrow screens.
     Keep the icon when the keyboard layout hides the label. */
  @container (max-inline-size: 380px) {
    :global(.th-page:not(.kb-tight)) .rt-agent {
      padding-inline: 2px;
      font-size: var(--fs-xs);
    }
    :global(.th-page:not(.kb-tight) .rt-foot:not(:has(.rt-alt))) .rt-agent.iconed > :global(svg) {
      display: none;
    }
  }
  /* Keep the picker reachable next to the two delivery buttons, including
     while the software keyboard is open (a phone held sideways too: the
     text shares that row). */
  :global(.th-page.kb-tight) .rt-agent.iconed {
    justify-content: center;
    flex-shrink: 0;
  }
  :global(.th-page.kb-tight) .rt-agent.iconed > .ellipsis {
    display: none;
  }
  @container (max-inline-size: 480px) {
    :global(.rt-foot:has(.rt-alt)) .rt-agent.iconed {
      justify-content: center;
      flex-shrink: 0;
    }
    :global(.rt-foot:has(.rt-alt)) .rt-agent.iconed > .ellipsis {
      display: none;
    }
  }
</style>
