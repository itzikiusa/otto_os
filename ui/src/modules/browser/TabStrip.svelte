<script lang="ts">
  // Tab strip for the Browser module: one row per open BrowserTab. The store
  // (`browser.svelte.ts`) owns the list — this is a thin, stateless renderer.
  // Live updates (a tab created/navigated from another device) arrive via the
  // `browser_tab_updated` WS event, which the store applies in place (see
  // `browser.applyEvent` wired from `lib/events.svelte.ts`); no polling here.

  import type { fileTabs } from './fileTabs.svelte';
  import { tick } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { toastError } from '../../lib/toastError';
  import type { DuplicateTabsReport } from './tabResearch';

  // inbar: rendered inside the PageHeader bar (no own border row / padding).
  let {
    files,
    onnew,
    inbar = false,
    canonicalByUrl = {},
    researchOpen = false,
    ontoggleresearch,
  }: {
    files: ReturnType<typeof fileTabs>;
    onnew: () => void;
    inbar?: boolean;
    canonicalByUrl?: Record<string, string>;
    researchOpen?: boolean;
    ontoggleresearch?: () => void;
  } = $props();
  let stripEl = $state<HTMLDivElement | null>(null);
  let newBtnEl = $state<HTMLButtonElement | null>(null);

  const tabs = $derived([...browser.tabs, ...files.files]);
  const EMPTY_DUPLICATES: DuplicateTabsReport = {
    groups: [],
    duplicateCountByTabId: {},
    canonicalByTabId: {},
    duplicateTabCount: 0,
  };
  let duplicates = $state.raw<DuplicateTabsReport>(EMPTY_DUPLICATES);
  $effect(() => {
    const openTabs = browser.tabs;
    const canon = canonicalByUrl;
    if (openTabs.length < 2) {
      duplicates = EMPTY_DUPLICATES;
      return;
    }
    let canceled = false;
    void import('./tabResearch').then((mod) => {
      if (!canceled) duplicates = mod.detectDuplicateCanonicalTabs(openTabs, canon);
    });
    return () => {
      canceled = true;
    };
  });
  const activeId = $derived(files.active?.id ?? browser.activeId);
  $effect(() => {
    void activeId;
    stripEl?.querySelector('.tab.active')?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
  });
  function select(id: string) {
    if (files.files.some(f => f.id === id)) files.select(id);
    else browser.select(id);
  }

  async function close(e: MouseEvent, id: string): Promise<void> {
    e.stopPropagation();
    const idx = tabs.findIndex((t) => t.id === id);
    const hadFocus = stripEl?.contains(document.activeElement) ?? false;
    try {
      if (files.files.some(f => f.id === id)) files.close(id);
      else await browser.closeTab(id);
    } catch (err: unknown) {
      toastError('Couldn’t close the tab', err);
      return;
    }
    if (!hadFocus) return;
    await tick();
    const mains = stripEl?.querySelectorAll<HTMLButtonElement>('.tab-main');
    if (mains && mains.length > 0) {
      mains[Math.min(Math.max(idx, 0), mains.length - 1)]?.focus();
    } else {
      newBtnEl?.focus();
    }
  }
  function onTabKeydown(e: KeyboardEvent, idx: number): void {
    const len = tabs.length;
    if (len === 0) return;
    const rtl = typeof document !== 'undefined' && document.documentElement.dir === 'rtl';
    let nextIdx: number | null = null;
    if (e.key === 'ArrowRight') nextIdx = (idx + (rtl ? -1 : 1) + len) % len;
    else if (e.key === 'ArrowLeft') nextIdx = (idx + (rtl ? 1 : -1) + len) % len;
    else if (e.key === 'Home') nextIdx = 0;
    else if (e.key === 'End') nextIdx = len - 1;
    if (nextIdx === null) return;
    e.preventDefault();
    const target = tabs[nextIdx];
    if (target) select(target.id);
    const mains = stripEl?.querySelectorAll<HTMLButtonElement>('.tab-main');
    mains?.[nextIdx]?.focus();
  }
</script>

<!-- The tabs scroll in their own box and "+" sits OUTSIDE it: as the last
     child of the scroller (inside PageHeader's width-capped tab slot) it was
     scrolled/clipped off the edge once a few tabs were open. -->
<div class="strip" class:inbar bind:this={stripEl}>
  <div class="tabs-scroll scroll-thin" role="tablist" aria-label="Browser tabs"><!-- ui-guards: allow — closeable browser tab strip with roving focus and arrow keys -->
  {#each tabs as tab, idx (tab.id)}
    {@const selected = tab.id === activeId}
    {@const dupCount = duplicates.duplicateCountByTabId[tab.id] ?? 0}
    {@const dupCanon = duplicates.canonicalByTabId[tab.id] ?? ''}
    <!-- The tab is a wrapper holding TWO real buttons (select + close): a
         close control nested inside the select button was a clickable span
         no keyboard or screen reader could reach. Middle-click closes too. -->
    <div class="tab" class:active={selected}>
      <button
        class="tab-main"
        role="tab"
        aria-selected={selected}
        aria-controls={selected ? 'browser-tabpanel' : undefined}
        tabindex={selected || (!activeId && idx === 0) ? 0 : -1}
        onclick={() => select(tab.id)}
        onkeydown={(e) => onTabKeydown(e, idx)}
        onauxclick={(e) => { if (e.button === 1) void close(e, tab.id); }}
        title={dupCount > 1 ? `${tab.title || tab.url}\nDuplicate canonical document (${dupCount} tabs): ${dupCanon}` : tab.title ? `${tab.title}\n${tab.url}` : tab.url}
      >
        <Icon name={tab.mode === 'live' ? 'globe' : 'file'} size={12} />
        <span class="title">{tab.title || tab.url}</span>
        {#if dupCount > 1}
          <span class="dup-count" data-testid="tab-duplicate-indicator">{dupCount}×</span>
        {/if}
      </button>
      <button
        class="close"
        onclick={(e) => void close(e, tab.id)}
        aria-label="Close tab {tab.title || tab.url}"
        title="Close tab {tab.title || tab.url}"
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  {/each}
  </div>
  <button class="new" bind:this={newBtnEl} onclick={onnew} title="New tab" aria-label="New tab">
    <Icon name="plus" size={13} />
  </button>
  {#if ontoggleresearch && browser.tabs.length > 0}
    <button
      type="button"
      class="new"
      class:on={researchOpen || duplicates.duplicateTabCount > 0}
      aria-pressed={researchOpen}
      onclick={ontoggleresearch}
      title={duplicates.duplicateTabCount > 0 ? `Search tabs or review ${duplicates.duplicateTabCount} duplicate canonical tab` : 'Search visible text across selected research tabs'}
      aria-label="Search research tabs"
      data-testid="tab-research-toggle"
    >
      <Icon name="search" size={12} />
    </button>
  {/if}
</div>

<style>
  .strip {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 6px 8px;
    border-block-end: 1px solid var(--separator);
    min-width: 0;
  }
  .strip.inbar {
    padding: 0;
    border-block-end: none;
    max-width: 100%;
  }
  .tabs-scroll {
    display: flex;
    align-items: center;
    gap: 4px;
    flex: 0 1 auto;
    min-width: 0;
    overflow-x: auto;
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 2px;
    max-width: 200px;
    padding-inline-end: 4px;
    border-radius: var(--radius-s);
    border: 1px solid transparent;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    flex-shrink: 0;
  }
  .tab:hover {
    background: var(--surface);
  }
  .tab.active {
    background: var(--accent-soft);
    border-color: var(--separator);
    color: var(--accent-text);
    font-weight: 600;
  }
  .tab-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding-block: 4px; padding-inline: 8px 4px;
    border: none;
    background: none;
    color: inherit;
    font: inherit;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .close {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    padding: 0;
    border: none;
    background: none;
    color: inherit;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .close:hover,
  .close:focus-visible {
    background: color-mix(in srgb, var(--text) 12%, transparent);
  }
  .new {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 24px;
    border-radius: var(--radius-s);
    border: 1px solid transparent;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
  }
  .new:hover {
    background: var(--surface);
    color: var(--text);
  }
  .new.on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .dup-count {
    font-size: var(--fs-xs);
    color: var(--warning);
    background: var(--warning-soft);
    padding-block: 0;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    flex-shrink: 0;
  }
  /* Touch: the glyphs stay small, the hit areas grow to 36 px. */
  @media (pointer: coarse) {
    .tab-main {
      min-block-size: 36px;
    }
    .close,
    .new {
      inline-size: 36px;
      block-size: 36px;
    }
    .close {
      opacity: 1;
    }
  }
</style>
