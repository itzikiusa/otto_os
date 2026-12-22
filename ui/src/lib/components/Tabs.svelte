<script module lang="ts">
  import type { IconName } from './Icon.svelte';

  export interface TabItem<I extends string = string> {
    id: I;
    label: string;
    icon?: IconName;
    /** Shown after the label in --text-dim ("Pending 3"). */
    count?: number | string;
    /** Unsaved-changes dot indicator on the tab. */
    dirty?: boolean;
    /** Live signal on a panel (independent of dirty files). */
    signal?: 'working' | 'error' | 'subtle';
    closeTestid?: string;
    disabled?: boolean;
    /** Tooltip — e.g. why a tab is disabled. */
    title?: string;
    /** data-testid on this tab's button. */
    testid?: string;
  }
</script>

<script lang="ts" generics="T extends string">
  // The one in-pane tab strip (components.md §3): an underline under the
  // selected tab, `role="tablist"` + `role="tab"` / `aria-selected`, roving
  // tabindex with ←/→ (visual direction — RTL flips), Home/End, disabled tabs
  // skipped (lib/tabKeys.ts). Page-level tabs still go in PageHeader's `tabs`
  // snippet; 2–5 options that pick a VALUE stay a `.segmented`.
  //
  //   <Tabs label="Queue details" tabs={[{ id: 'messages', label: 'Messages' }, …]}
  //         value={tab} onchange={(id) => (tab = id)} idBase="sqs" />
  //   <div role="tabpanel" id="sqs-panel-{tab}" aria-labelledby="sqs-tab-{tab}">…</div>
  //
  // `onchange` is the single place that switches the view, for pointer and
  // keyboard alike (arrow keys click the next tab). Pass `activate: 'click'`
  // when the switch is async or can be refused (an unsaved-changes guard), so
  // focus never lands on a tab that didn't take.
  import { tick, type Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import { tabKeys, type TabKeyOptions } from '../tabKeys';
  import { scrollBehavior } from '../motion';

  interface Props {
    tabs: readonly TabItem<T>[];
    value: T;
    onchange: (id: T) => void;
    /** aria-label of the tablist ("Queue details"). */
    label: string;
    /** When set, tab `i` gets id `{idBase}-tab-{i}` and aria-controls
     *  `{idBase}-panel-{i}` — give the panel that id + aria-labelledby. */
    idBase?: string;
    size?: 'm' | 's';
    activate?: TabKeyOptions['activate'];
    /** Closable panels keep their close button outside the tab button. */
    onclose?: (id: T) => void;
    onmenu?: (event: MouseEvent, id: T) => void;
    onwarm?: (id: T) => void;
    /** Extra controls at the end of the strip (outside the tablist). */
    trailing?: Snippet;
    testid?: string;
  }
  let { tabs, value, onchange, label, idBase, size = 'm', activate = 'focus', trailing, testid, onclose, onmenu, onwarm }: Props = $props();
  const onkeydown = $derived(tabKeys({ activate }));

  // ── Overflow affordance (S19-303) ─────────────────────────────────────────
  // The strip scrolls horizontally with its scrollbar hidden, so a hidden tab
  // used to give no hint it existed: fade the edge(s) that hide tabs, map a
  // plain mouse wheel to horizontal scroll, keep the selected tab in view, and
  // move the `trailing` controls to their own row when tabs + trailing don't
  // fit side by side (measured from the tabs' own widths, so it can't flap).
  let rootEl = $state<HTMLDivElement>();
  let listEl = $state<HTMLDivElement>();
  let trailEl = $state<HTMLDivElement>();
  let fadeStart = $state(false);
  let fadeEnd = $state(false);
  let wrapTrailing = $state(false);
  let isRtl = false;
  let scrollRaf = 0;
  let measureRaf = 0;

  /** Lightweight scroll-edge check: reads only scroll geometry (no getComputedStyle / child loop). */
  function updateFadeEdges(): void {
    const list = listEl;
    if (!list) return;
    const max = list.scrollWidth - list.clientWidth;
    const pos = isRtl ? -list.scrollLeft : list.scrollLeft; // 0 = at the start edge
    fadeStart = max > 1 && pos > 1;
    fadeEnd = max > 1 && pos < max - 1;
  }

  function onListScroll(): void {
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      updateFadeEdges();
    });
  }

  function measureWrap(): void {
    const list = listEl;
    if (!list) return;
    isRtl = getComputedStyle(list).direction === 'rtl';
    updateFadeEdges();
    const root = rootEl;
    const trail = trailEl;
    if (root && trail) {
      let tabsW = 0;
      for (const el of Array.from(list.children)) tabsW += (el as HTMLElement).offsetWidth + 2;
      const cs = getComputedStyle(root);
      const inner = root.clientWidth - parseFloat(cs.paddingInlineStart || '0') - parseFloat(cs.paddingInlineEnd || '0');
      wrapTrailing = tabsW + trail.offsetWidth + 8 > inner;
    } else {
      wrapTrailing = false;
    }
  }

  function scheduleMeasureWrap(): void {
    if (measureRaf) return;
    measureRaf = requestAnimationFrame(() => {
      measureRaf = 0;
      measureWrap();
    });
  }

  $effect(() => {
    void tabs; // re-observe when the tab set changes
    const root = rootEl;
    const list = listEl;
    if (!root || !list || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => scheduleMeasureWrap());
    ro.observe(root);
    ro.observe(list);
    for (const el of Array.from(list.children)) ro.observe(el);
    return () => {
      ro.disconnect();
      if (scrollRaf) {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = 0;
      }
      if (measureRaf) {
        cancelAnimationFrame(measureRaf);
        measureRaf = 0;
      }
    };
  });

  // Keep the selected tab visible when `value` changes in code (and after the
  // tab list itself changes); `nearest` never scrolls the page vertically.
  $effect(() => {
    void value;
    void tabs.length;
    const list = listEl;
    if (!list) return;
    const reveal = (): void => {
      const on = list.querySelector<HTMLElement>('[aria-selected="true"]');
      (on?.closest('.otab-pair') ?? on)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    };
    queueMicrotask(() => {
      reveal();
      measureWrap();
      // The "More tabs" chevron may just have taken room from the strip.
      void tick().then(reveal);
    });
  });

  /** A vertical mouse wheel scrolls an overflowing strip sideways (a
   *  non-passive listener: it has to preventDefault the page scroll). */
  $effect(() => {
    const list = listEl;
    if (!list) return;
    list.addEventListener('wheel', onwheel, { passive: false });
    return () => list.removeEventListener('wheel', onwheel);
  });
  /** The "more tabs" chevron: a touch screen has no wheel and no visible scrollbar. */
  function scrollOn(): void {
    const list = listEl;
    if (list) list.scrollBy({ left: (isRtl ? -1 : 1) * list.clientWidth * 0.8, behavior: scrollBehavior() });
  }
  function onwheel(e: WheelEvent): void {
    const list = listEl;
    if (!list || list.scrollWidth <= list.clientWidth) return;
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
    list.scrollLeft += isRtl ? -e.deltaY : e.deltaY;
    e.preventDefault();
  }
</script>

<div class="otabs" class:small={size === 's'} class:wrap-trailing={wrapTrailing} bind:this={rootEl}>
  <!-- The strip and its "More tabs" chevron share one row, which a wrap keeps whole. -->
  <div class="otabs-row">
  <div
    class="otabs-list"
    class:fade-start={fadeStart}
    class:fade-end={fadeEnd}
    role="tablist"
    aria-label={label}
    data-testid={testid}
    bind:this={listEl}
    onscroll={onListScroll}
  >
    {#snippet tabButton(t: TabItem<T>)}
      <button
        type="button"
        role="tab"
        class="otab"
        class:on={t.id === value}
        id={idBase ? `${idBase}-tab-${t.id}` : undefined}
        aria-controls={idBase ? `${idBase}-panel-${t.id}` : undefined}
        aria-selected={t.id === value}
        aria-label={onclose && !t.dirty ? t.label : undefined}
        aria-describedby={onclose && idBase && t.count != null && t.count !== '' ? `${idBase}-count-${t.id}` : undefined}
        tabindex={t.id === value ? 0 : -1}
        disabled={t.disabled}
        title={t.title || undefined}
        data-testid={t.testid}
        onclick={() => {
          if (t.id !== value) onchange(t.id);
        }}
        onpointerenter={onwarm && (() => onwarm?.(t.id))}
        oncontextmenu={onmenu && ((e) => onmenu?.(e, t.id))}
        onauxclick={onclose && ((e) => { if (e.button === 1) { e.preventDefault(); onclose?.(t.id); } })}
        onkeydown={(e) => {
          if (e.isComposing) return;
          if (onclose && e.key === 'Delete' && !e.defaultPrevented) {
            e.preventDefault();
            onclose(t.id);
          } else onkeydown(e);
        }}
      >
        {#if t.icon}<Icon name={t.icon} size={size === 's' ? 12 : 13} />{/if}
        <span class="otab-label">{t.label}</span>
        {#if t.signal}<span class="otab-signal {t.signal}" aria-hidden="true"></span>{/if}
        {#if t.dirty}
          <span class="otab-dirty" aria-hidden="true"></span>
          <span class="sr-only"> (unsaved changes)</span>
        {/if}
        {#if t.count !== undefined && t.count !== ''}<span class="otab-count" id={idBase ? `${idBase}-count-${t.id}` : undefined}>{t.count}</span>{/if}
      </button>
    {/snippet}
    {#each tabs as t (t.id)}
      {#if onclose}
        <div class="otab-pair" class:current={t.id === value} role="presentation">
          {@render tabButton(t)}
          <button type="button" class="icon-btn otab-close" aria-label="Close {t.label}" title="Close {t.label}"
            data-testid={t.closeTestid} tabindex={t.id === value ? 0 : -1} onclick={() => onclose?.(t.id)}>
            <Icon name="x" size={12} />
          </button>
        </div>
      {:else}
        {@render tabButton(t)}
      {/if}
    {/each}
  </div>
  {#if fadeEnd}
    <button type="button" class="icon-btn otabs-next" onclick={scrollOn} aria-label="More tabs" title="More tabs" data-testid="tabs-more"><Icon name="chevronRight" size={14} /></button>
  {/if}
  </div>
  {#if trailing}<div class="otabs-trailing" bind:this={trailEl}>{@render trailing()}</div>{/if}
</div>

<style>
  .otabs {
    display: flex;
    align-items: stretch;
    gap: 8px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--border);
    min-width: 0;
    flex-shrink: 0;
  }
  .otabs-row {
    display: flex;
    align-items: stretch;
    gap: 8px;
    flex: 1;
    min-width: 0;
  }
  .otabs-list {
    display: flex;
    gap: 2px;
    flex: 1;
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .otabs-list::-webkit-scrollbar {
    display: none;
  }
  /* Edge fades: a tab hides past this edge. Masks read alpha only, so the
     opaque stop just needs an opaque colour token. Physical directions are
     resolved per writing direction below (RTL's start edge is the right). */
  .otabs-list.fade-end {
    -webkit-mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
  }
  .otabs-list.fade-start {
    -webkit-mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
  }
  .otabs-list:dir(rtl).fade-end {
    -webkit-mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
  }
  .otabs-list:dir(rtl).fade-start {
    -webkit-mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
  }
  .otabs-list.fade-start.fade-end {
    -webkit-mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
  }
  /* Tabs + trailing controls don't fit side by side: the controls take their
     own row under the strip instead of covering tabs. */
  .otabs.wrap-trailing {
    flex-wrap: wrap;
  }
  .otabs.wrap-trailing .otabs-row {
    flex-basis: 100%;
  }
  .otabs.wrap-trailing .otabs-trailing {
    padding-block: 4px;
  }
  .otabs-next {
    align-self: center;
    flex-shrink: 0;
  }
  .otabs-next:dir(rtl) :global(svg) {
    transform: scaleX(-1);
  }
  .otabs-trailing {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  /* A revealed tab clears the edge fade. */
  .otab,
  .otab-pair {
    scroll-margin-inline: 28px;
  }
  .otab {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    /* The underline sits on the strip's border (−1 px) so it reads as one line. */
    margin-block-end: -1px;
    border: 0;
    border-block-end: 2px solid transparent;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--dur-fast) ease-out, border-color var(--dur-fast) ease-out;
  }
  .small .otab {
    padding: 4px 8px;
    font-size: var(--fs-xs);
  }
  /* Touch: a page's (default-size) tabs are finger-sized. */
  @media (pointer: coarse) {
    .otabs:not(.small) .otab {
      min-block-size: 44px;
    }
  }
  .otab:hover:not(:disabled) {
    color: var(--text);
  }
  .otab.on {
    color: var(--text);
    font-weight: 500;
    border-block-end-color: var(--accent);
  }
  .otab:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
    border-radius: var(--radius-s);
  }
  .otab:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .otab-count {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  /* The hit area never grows or shrinks on selection. Long titles only
     affect their own item, never the inspector toolbar or reading column. */
  .otab-pair {
    flex: none;
    display: flex;
    align-items: center;
    max-inline-size: min(200px, 100%);
    border-block-end: 2px solid transparent;
  }
  .otab-pair.current { border-color: var(--accent-solid); }
  .otab-pair .otab {
    align-self: stretch;
    min-inline-size: 0;
    padding-inline: 6px 2px;
    margin: 0;
    border: 0;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .otab-pair .otab-label { text-overflow: ellipsis; overflow: hidden; }
  .otab-pair .otab-count { font-size: var(--fs-xs); }
  .otab-pair .otab-close { flex: none; inline-size: 24px; block-size: 24px; }
  .otab-signal { flex: none; inline-size: 6px; block-size: 6px; border-radius: 50%; background: var(--accent-solid); }
  .otab-signal.error { background: var(--danger); }
  .otab-signal.working { background: var(--status-working); }
  @media (hover: hover) {
    .otab-pair:not(.current, :hover, :focus-within) .otab-close { visibility: hidden; }
  }
  @media (pointer: coarse) {
    .otab-pair .otab-close { inline-size: var(--hit-min); block-size: var(--hit-min); }
  }
  .otab-dirty {
    inline-size: 6px;
    block-size: 6px;
    border-radius: 50%;
    background: var(--warning);
    flex-shrink: 0;
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }
</style>
