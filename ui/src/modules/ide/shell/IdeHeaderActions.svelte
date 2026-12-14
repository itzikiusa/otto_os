<script lang="ts">
  // The IDE header's actions — ONE toolbar row, one primary action (Run), the
  // rest under ⋯ (AGENTS.md "Less is more"; review G13). Security can
  // collapse into PageHeader's overflow when room is tight.
  //   workbench: [launch cluster: config ▾ · Run · Debug · Stop · ⚙] [Security] [Agent] [⋯]
  //   stack:     [Run] [Agent] [⋯]
  // Search, Git, Maven/Gradle, Share, colour scheme, Settings and Coverage
  // live in the ⋯ menu (ideShellMenus.ts).
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { ide } from '../ideStore.svelte';
  import { ideAgent } from '../store/ideAgentController.svelte';
  import type { IdeStackPane } from './ideLayout.svelte';
  import type { QuickSchemePrefs } from './ideShellCommands';

  const IdeRunToolbarLazy = lazyComponent(() => import('./IdeRunToolbar.svelte'));
  const loadShellMenus = () => import('./ideShellMenus');

  interface Props {
    stack: boolean;
    quickPrefs: QuickSchemePrefs;
    onTriggerAgent: () => void;
    onAttachFolder: () => void;
    onShowPane: (pane: IdeStackPane) => void;
    onOpenScratches: () => void;
    /** Desktop button or a single menu item on compact screens. */
    onOpenSecurity?: () => void;
    onToggleAgentDock: () => void;
  }
  let {
    stack,
    quickPrefs = $bindable(),
    onTriggerAgent,
    onAttachFolder,
    onShowPane,
    onOpenScratches,
    onOpenSecurity,
    onToggleAgentDock,
  }: Props = $props();
  const menuOnly = $derived(stack || !viewport.isDesktop);

  function openMore(e: MouseEvent): void {
    const anchor = e.currentTarget instanceof HTMLElement ? e.currentTarget : e;
    void loadShellMenus().then((m) =>
      m.showIdeMoreMenu(anchor, {
        onTriggerAgent,
        onAttachFolder,
        stack,
        onShowPane,
        onOpenScratches,
        onOpenSecurity: menuOnly ? onOpenSecurity : undefined,
        scheme: { cur: quickPrefs, onChange: (next) => (quickPrefs = next) },
      }),
    );
  }
</script>

{#if ide.hasTarget}
  <LazyMount lazy={IdeRunToolbarLazy} what="launch controls" quiet props={{ compact: stack }} />
{/if}

<!-- Keep the button after the lazy toolbar to prevent a missed click.
     A restored project can be selected before its target root is ready. -->
{#if !menuOnly && onOpenSecurity}
  <button type="button" class="btn small ghost" data-icon="shield" onclick={onOpenSecurity}>
    <Icon name="shield" size={14} /> Security
  </button>
{/if}

{#if ide.hasTarget}
  <!-- The Detail pane's toggle: an icon for what it holds (never the panel glyph). -->
  <button
    type="button"
    class={stack ? 'icon-btn ide-tool-toggle' : 'btn small ghost ide-tool-toggle'}
    data-keep
    data-icon="assistant"
    aria-pressed={ideAgent.panelOpen}
    aria-label={stack ? 'AI agent' : undefined}
    title="Toggle AI Agent (⇧⌘L)"
    onclick={onToggleAgentDock}
    data-testid="ide-toggle-agent"
  >
    <Icon name="assistant" size={stack ? 16 : 13} />
    {#if !stack}Agent{/if}
    {#if ideAgent.contexts.length > 0}
      <Badge tone="accent" label={String(ideAgent.contexts.length)} />
    {/if}
  </button>
{/if}

<button
  type="button"
  class="icon-btn ide-more-btn"
  data-keep
  aria-label="More actions"
  title="More actions"
  aria-haspopup="menu"
  onclick={openMore}
  data-testid="ide-more-btn"
>
  <Icon name="more" size={14} />
</button>

<style>
  .ide-tool-toggle[aria-pressed='true'] { background: var(--accent-soft); border-color: var(--accent-line); color: var(--accent-text); }
  /* A finger-sized ⋯ on touch screens (the desktop icon button is 28 px). */
  @media (pointer: coarse) {
    .ide-more-btn { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
