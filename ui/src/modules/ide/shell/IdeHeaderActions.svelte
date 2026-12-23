<script lang="ts">
  // The IDE header's actions — ONE toolbar row, one primary action (Run), the
  // rest under ⋯ (AGENTS.md "Less is more"; review G13). Security can
  // collapse into PageHeader's overflow when room is tight.
  //   workbench: [search field] [launch cluster: config ▾ · Run or Stop · Debug] [Security] [Agent] [⋯]
  //   stack:     [Run] [Agent] [⋯]
  // Git, Maven/Gradle, Share, colour scheme, Settings and Coverage
  // live in the ⋯ menu (ideShellMenus.ts).
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { plural } from '../../../lib/plural';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { ide } from '../ideStore.svelte';
  import { projectSecurity } from '../security/projectSecurity.svelte';
  import { ideAgent } from '../store/ideAgentController.svelte';
  import type { IdeStackPane } from './ideLayout.svelte';
  import type { QuickSchemePrefs } from './ideShellCommands';
  import { ideShortcutLabel } from './ideShortcuts';

  const IdeSearchFieldLazy = lazyComponent(() => import('./IdeSearchField.svelte'));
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
    /** The project tabs take the row: search is its icon. */
    compactSearch?: boolean;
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
    compactSearch = false,
  }: Props = $props();
  const menuOnly = $derived(stack || !viewport.isDesktop);
  const findings = $derived(projectSecurity.problems.length);
  const agentKey = $derived(ideShortcutLabel('toggleAgent', ide.keymapPreset));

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
  {#if !stack}<LazyMount lazy={IdeSearchFieldLazy} what="search field" quiet props={{ compact: !viewport.isDesktop || compactSearch }} />{/if}
  <LazyMount lazy={IdeRunToolbarLazy} what="launch controls" quiet props={{ compact: stack }} />
{/if}

<!-- Keep the button after the lazy toolbar to prevent a missed click.
     A restored project can be selected before its target root is ready. -->
{#if !menuOnly && onOpenSecurity}
  <button
    type="button"
    class="icon-btn ide-counted ide-security"
    class:has-count={findings > 0}
    data-icon="shield"
    aria-label="Security"
    title={findings > 0 ? `Security, ${plural(findings, 'finding')}` : 'Security'}
    onclick={onOpenSecurity}
  >
    <Icon name="shield" size={14} />{#if findings > 0}<span class="ide-count" aria-hidden="true">{findings}</span>{/if}
  </button>
{/if}

{#if ide.hasTarget}
  <!-- The Detail pane's toggle: an icon for what it holds (never the panel glyph). -->
  <button
    type="button"
    class="icon-btn ide-counted ide-tool-toggle"
    class:has-count={ideAgent.contexts.length > 0}
    data-keep
    data-icon="assistant"
    aria-pressed={ideAgent.panelOpen}
    aria-label={stack ? 'AI agent' : 'Agent'}
    title={agentKey ? `Toggle AI agent (${agentKey})` : 'Toggle AI agent'}
    onclick={onToggleAgentDock}
    data-testid="ide-toggle-agent"
  >
    <Icon name="assistant" size={stack ? 16 : 14} />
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
  /* An icon with its count grows to fit it. */
  :global(.ph-row) .ide-counted.has-count { inline-size: auto; padding-inline: var(--sp-3); gap: var(--sp-2); }
  .ide-count { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  /* The actions fill the row, so the search field sits in the middle of it (IdePage `ide-head`). */
  :global(.page-header-bar.ide-head .ph-actions) { flex: 1 0 auto; margin-inline-start: 0; }
  /* The page name is there for screen readers only: the project button starts where a title would. */
  :global(.page-header-bar.ide-head .ph-title:has(.ide-page-name)) { margin-inline-end: calc(-1 * var(--sp-4) - 1px); }
  /* A finger-sized ⋯ on touch screens (the desktop icon button is 28 px). */
  @media (pointer: coarse) {
    .ide-more-btn { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
