<script lang="ts" generics="T">
  // One searchable list under a button (repository, branch, flow): a search
  // box that keeps the focus, grouped options under it, ↑ ↓ PageUp PageDown
  // Enter Escape, and actions at the foot (Browse…, New flow…). Drawn on
  // <body> so no scrolling or container-query ancestor clips it, clamped into
  // the window, a bottom sheet on a phone. Rows off screen are not laid out
  // (content-visibility), so a few hundred stay quick.
  import { onMount, tick, type Snippet } from 'svelte';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import { effectiveCssZoom, placeAnchored, type AnchorPlacement } from '../../../lib/anchorPlace';
  import { backCloses } from '../../../lib/backCloses';
  import { isImeComposing } from '../../../lib/safeNum';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { grouped, moveIndex, type PickerRow } from './pickerModel';

  interface Props {
    anchor: HTMLElement;
    /** Names the list and its dialog ("Repositories"). */
    label: string;
    rows: readonly PickerRow<T>[];
    query: string;
    placeholder: string;
    selectedId?: string | null;
    loading?: boolean;
    error?: string | null;
    onretry?: () => void;
    /** What to say when nothing matches. */
    emptyText: string;
    /** More to say or do under it. */
    emptyMore?: Snippet;
    /** One dim line above the actions ("Showing the first 200…"). */
    note?: string | null;
    onquery: (q: string) => void;
    onpick: (row: PickerRow<T>) => void;
    onclose: () => void;
    /** Buttons at the foot. */
    footer?: Snippet;
    testid?: string;
  }
  let { anchor, label, rows, query, placeholder, selectedId = null, loading = false, error = null, onretry, emptyText, emptyMore, note = null, onquery, onpick, onclose, footer, testid }: Props = $props();

  const uid = $props.id();
  const groups = $derived(grouped(rows));
  /** The highlighted row, by id so a reload never moves the choice. */
  let activeId = $state<string | null>(null);
  const at = $derived.by(() => {
    const i = rows.findIndex((r) => r.id === (activeId ?? selectedId));
    return i < 0 ? 0 : i;
  });
  let panel = $state<HTMLElement>();
  let box = $state<HTMLInputElement>();
  let pos = $state<AnchorPlacement | null>(null);
  let width = $state(480);
  const sheet = $derived(viewport.isPhone);

  function portal(node: HTMLElement): { destroy: () => void } {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }
  function place(): void {
    if (!panel || sheet) return;
    const z = effectiveCssZoom(panel);
    width = Math.min(Math.max(anchor.getBoundingClientRect().width / z, 420), 640, window.innerWidth / z - 16);
    pos = placeAnchored(anchor, panel, { prefer: 'below', align: 'start' });
  }
  function close(): void {
    onclose();
    anchor.focus({ preventScroll: true });
  }
  function pick(r: PickerRow<T>): void {
    onpick(r);
    anchor.focus({ preventScroll: true });
  }
  function reveal(): void {
    void tick().then(() => panel?.querySelector('[data-active]')?.scrollIntoView({ block: 'nearest' }));
  }
  function onkey(e: KeyboardEvent): void {
    if (isImeComposing(e)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (query) onquery('');
      else close();
      return;
    }
    if (e.key === 'Enter' && e.target === box) {
      e.preventDefault();
      if (rows[at]) pick(rows[at]);
      return;
    }
    const next = e.target === box ? moveIndex(e.key, at, rows.length) : null;
    if (next !== null) {
      e.preventDefault();
      activeId = rows[next].id;
      reveal();
    }
  }
  /** Tab stays between the box and the foot's buttons; leaving closes. */
  function onfocusout(e: FocusEvent): void {
    const to = e.relatedTarget as Node | null;
    if (to && panel && !panel.contains(to)) onclose();
  }

  onMount(() => backCloses(close));
  onMount(() => {
    void tick().then(() => {
      place();
      // It is hidden until it has a place, and a hidden box takes no focus.
      void tick().then(() => {
        box?.focus({ preventScroll: true });
        reveal();
      });
    });
    const grown = typeof ResizeObserver === 'undefined' || !panel ? null : new ResizeObserver(() => place());
    if (panel) grown?.observe(panel);
    window.addEventListener('resize', place);
    return () => {
      grown?.disconnect();
      window.removeEventListener('resize', place);
    };
  });
</script>

<div use:portal>
  <button type="button" class="pp-catch" class:sheet tabindex="-1" aria-label="Close the list" title="Close the list" onclick={close}></button>
  <div
    bind:this={panel}
    class="pp"
    class:sheet
    role="dialog"
    aria-label={label}
    tabindex="-1"
    data-testid={testid}
    style:inline-size={sheet ? undefined : `${width}px`}
    style:left={sheet ? undefined : `${pos?.left ?? 0}px`}
    style:top={sheet ? undefined : `${pos?.top ?? 0}px`}
    style:max-block-size={sheet ? undefined : `${Math.min(pos?.maxH ?? 440, 440)}px`}
    style:visibility={sheet || pos ? undefined : 'hidden'}
    onkeydown={onkey}
    onfocusout={onfocusout}
  >
    <div class="pp-search">
      <span class="input-group">
        <Icon name="search" size={14} />
        <input
          bind:this={box}
          type="search"
          role="combobox"
          aria-label={placeholder}
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls="{uid}-list"
          aria-activedescendant={rows[at] ? `${uid}-o-${at}` : undefined}
          dir="auto"
          autocomplete="off"
          spellcheck="false"
          {placeholder}
          value={query}
          oninput={(e) => { activeId = null; onquery(e.currentTarget.value); }}
        />
      </span>
    </div>
    <div class="pp-list" id="{uid}-list" role="listbox" aria-label={label} aria-busy={loading}>
      {#if error}
        <LoadState what="the list" variant="compact" empty {error} {onretry} />
      {:else if !rows.length && loading}
        <div class="pp-state"><Skeleton rows={5} height={36} /></div>
      {:else if !rows.length}
        <p class="pp-state">{emptyText}</p>
        {#if emptyMore}<div class="pp-more">{@render emptyMore()}</div>{/if}
      {:else}
        {#each groups as g (g.start)}
          <div role="group" aria-label={g.label}>
            <div class="pp-group" aria-hidden="true">{g.label}</div>
            {#each g.rows as r, i (r.id)}
              {@const n = g.start + i}
              <button
                type="button"
                id="{uid}-o-{n}"
                class="pp-row"
                role="option"
                tabindex="-1"
                aria-selected={r.id === selectedId}
                data-active={n === at ? '' : undefined}
                data-testid="pick-{r.id}"
                title={r.detail ?? r.title}
                onclick={() => pick(r)}
                onpointermove={() => { if (n !== at) activeId = r.id; }}
              >
                {#if r.icon}<Icon name={r.icon as IconName} size={16} />{/if}
                <span class="pp-text">
                  <span class="pp-title ellipsis" dir="auto">{r.title}</span>
                  {#if r.detail}<span class="pp-detail ellipsis" class:path={r.path} dir={r.path ? 'rtl' : 'auto'}>{#if r.path}<bdi dir="ltr">{r.detail}</bdi>{:else}{r.detail}{/if}</span>{/if}
                </span>
                {#if r.meta}<span class="pp-meta ellipsis" dir="auto">{r.meta}</span>{/if}
                <span class="pp-check">{#if r.id === selectedId}<Icon name="check" size={14} />{/if}</span>
              </button>
            {/each}
          </div>
        {/each}
      {/if}
    </div>
    {#if note || footer}
      <div class="pp-foot">
        <span class="pp-note">{note ?? ''}</span>
        {@render footer?.()}
      </div>
    {/if}
  </div>
</div>

<style>
  .pp-catch {
    position: fixed;
    inset: 0;
    z-index: var(--z-popover-backdrop);
    border: 0;
    padding: 0;
    background: transparent;
    cursor: default;
  }
  .pp-catch.sheet {
    background: var(--scrim);
  }
  .pp {
    position: fixed;
    z-index: var(--z-popover);
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--glass-shadow);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .pp.sheet {
    inset-inline: 0;
    inset-block-end: 0;
    max-block-size: 80dvh;
    border-radius: var(--radius-l) var(--radius-l) 0 0;
    padding-block-end: env(safe-area-inset-bottom);
  }
  .pp-search {
    padding: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .pp-search .input-group {
    block-size: 32px;
  }
  .pp-list {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 0 var(--sp-3) var(--sp-3);
  }
  .pp-more {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-4);
    padding: 0 var(--sp-4) var(--sp-4);
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .pp-group {
    position: sticky;
    inset-block-start: 0;
    z-index: 1;
    padding: var(--sp-4) var(--sp-3) var(--sp-2);
    background: var(--surface);
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .pp-row {
    inline-size: 100%;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-block-size: 44px;
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-m);
    cursor: pointer;
    content-visibility: auto;
    contain-intrinsic-block-size: auto 44px;
  }
  .pp-row[data-active] {
    background: var(--hover);
  }
  .pp-row[aria-selected='true'] {
    background: var(--accent-soft);
  }
  .pp-row :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .pp-text {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
  }
  .pp-detail,
  .pp-meta {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  /* A long path keeps its end (the part that tells folders apart): the line
     runs right to left, so the … falls on its start. */
  .pp-detail.path {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    text-align: end;
  }
  :global([dir='rtl']) .pp-detail.path {
    text-align: start;
  }
  .pp-meta {
    flex: none;
    max-inline-size: 38%;
  }
  .pp-check {
    flex: none;
    inline-size: 14px;
    display: inline-flex;
  }
  .pp-state {
    margin: 0;
    padding: var(--sp-6) var(--sp-4);
    color: var(--text-dim);
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-4);
  }
  .pp-foot {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding: var(--sp-4);
    border-block-start: 1px solid var(--separator);
  }
  .pp-note {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  @media (max-width: 1024px) {
    .pp-search input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
