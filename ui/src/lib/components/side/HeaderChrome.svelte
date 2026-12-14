<script lang="ts">
  import { ottoPane } from '../../desktop';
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
  import { sidePanelChrome } from '../../stores/sidePanelChrome.svelte';

  interface Props {
    part: 'lead' | 'trail' | 'panel';
    oncollapse?: () => void;
    /** The Navigator is a drawer here (a phone): ☰ opens it. */
    drawer?: boolean;
    back?: { label: string; onclick: () => void } | null;
    show?: { label: string; onclick: () => void } | null;
  }
  let { part, oncollapse, drawer = false, back = null, show = null }: Props = $props();
  const touch = $derived(!viewport.isDesktop);
  // This header hosts the toggle: the status bar drops its duplicate.
  $effect(() => (part === 'lead' ? undefined : sidePanelChrome.claim(part)));
  // The tabs' live badges, aggregated while the panel is closed.
  const attention = $derived(ui.pagePanel || ui.sidePanelOpen ? null : (sidePanelChrome.badges?.attention ?? null));
</script>

{#if part === 'panel' || (part === 'trail' && !sidePanelChrome.docked)}
  <button
    type="button"
    class="icon-btn hc-btn ph-side"
    class:desktop={!touch}
    class:on={ui.sidePanelOpen}
    onclick={oncollapse ?? (() => ui.toggleRight())}
    title={ui.sidePanelOpen ? `Hide ${SIDE_PANEL} (⌘J)` : `Show ${SIDE_PANEL} (⌘J)${attention ? ` · ${attention.text}` : ''}`}
    aria-label={SIDE_PANEL}
    aria-expanded={ui.sidePanelOpen}
    aria-controls={ui.pagePanel?.id ?? 'side-panel-content'}
    aria-keyshortcuts="Meta+J"
    data-testid="open-side-panel"
  >
    <Icon name={ui.sidePanelOpen ? 'panelOpen' : 'panel'} size={touch ? 20 : 16} />
    {#if attention}<span class="hc-dot tone-{attention.tone}" aria-hidden="true"></span>{/if}
  </button>
{:else if part === 'lead'}
  {#if back}
    <PhoneBack label={back.label} onclick={back.onclick} />
  {:else if drawer && !ottoPane}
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
    position: relative;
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
  .hc-dot {
    position: absolute;
    inset-block-start: 3px;
    inset-inline-end: 3px;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    box-shadow: 0 0 0 1.5px var(--bg);
  }
  .hc-dot.tone-error { background: var(--badge-solid-fail); }
  .hc-dot.tone-working { background: var(--status-working); }
  .hc-dot.tone-warn { background: var(--badge-solid-needs); }
  .hc-dot.tone-subtle { background: var(--accent); }
  /* "Show <pane>": the header row's 28 px icon button (PageHeader's ⋯ size). */
  .hc-show {
    inline-size: 28px;
    block-size: 28px;
  }
</style>
