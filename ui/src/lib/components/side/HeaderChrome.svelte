<script lang="ts">
  // The shell's controls inside the page's top header row:
  //   part="lead"   on a phone ☰ (the Navigator drawer) or the list's ‹ Back;
  //                 on desktop / tablet "Show <pane>" while a list pane is hidden
  //   part="trail"  the on-demand Side panel toggle, always the row's last control
  // History arrows and the bell stay in the Rail / Navigator (or the drawer).
  import Icon from '../Icon.svelte';
  import PhoneBack from './PhoneBack.svelte';
  import { ui } from '../../stores/ui.svelte';
  import { viewport } from '../../stores/viewport.svelte';
  import { SIDE_PANEL } from '../../rightTabs';

  interface Props {
    part: 'lead' | 'trail';
    /** The Navigator is a drawer here (a phone): ☰ opens it. */
    drawer?: boolean;
    back?: { label: string; onclick: () => void } | null;
    show?: { label: string; onclick: () => void } | null;
  }
  let { part, drawer = false, back = null, show = null }: Props = $props();
  const touch = $derived(!viewport.isDesktop);
</script>

{#if part === 'trail'}
  <button
    type="button"
    class="icon-btn hc-btn ph-side"
    class:desktop={!touch}
    class:on={ui.rightOpenNow}
    onclick={() => ui.toggleRight()}
    title={ui.rightOpenNow ? `Hide ${SIDE_PANEL} (⌘J)` : `Show ${SIDE_PANEL} (⌘J)`}
    aria-label={SIDE_PANEL}
    aria-expanded={ui.rightOpenNow}
    aria-keyshortcuts="Meta+J"
    data-testid="open-side-panel"
  >
    <Icon name="panel" size={touch ? 20 : 16} />
  </button>
{:else}
  {#if back}
    <PhoneBack label={back.label} onclick={back.onclick} />
  {:else if drawer}
    <button
      type="button"
      class="icon-btn hc-btn"
      onclick={() => (ui.navDrawerOpen = !ui.navDrawerOpen)}
      title="Open navigator"
      aria-label="Open navigator"
      aria-haspopup="dialog"
      aria-expanded={ui.navDrawerOpen}
      data-testid="open-navigator"
    >
      <Icon name="sidebar" size={20} />
    </button>
  {/if}
  {#if show}
    <button type="button" class="icon-btn hc-show" onclick={show.onclick} title="Show {show.label} (⌘B)" aria-label="Show {show.label}" aria-keyshortcuts="Meta+B" data-testid="show-list-pane">
      <Icon name="sidebar" size={16} />
    </button>
  {/if}
{/if}

<style>
  /* 44 px targets on touch; 28 px unified toolbar size on desktop. */
  .hc-btn {
    flex: none;
    inline-size: 38px;
    block-size: min(44px, var(--ph-h, 44px));
  }
  .hc-btn.desktop {
    inline-size: 28px;
    block-size: 28px;
  }
  /* The Side panel toggle: accent-tinted while the panel is open. */
  .hc-btn.on {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  /* "Show <pane>": the header row's 28 px icon button (PageHeader's ⋯ size). */
  .hc-show {
    inline-size: 28px;
    block-size: 28px;
  }
</style>
