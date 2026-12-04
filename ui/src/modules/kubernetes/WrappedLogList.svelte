<script lang="ts" generics="T">
  // Measured-height virtualized list for wrapped Kubernetes log lines.
  // Unlike fixed-height `VirtualList`, wrapped rows vary wildly in height;
  // this tracks measured heights per row (with width-aware line-count
  // estimates for unmeasured rows) so scrolling, follow-bottom, and ⌘F
  // `reveal(i)` stay accurately positioned without overlapping rows.
  import { tick, type Snippet } from 'svelte';
  import { registerFindProvider } from '../../lib/findProviders';

  interface Props {
    items: T[];
    lineHeight: number;
    overscan?: number;
    version?: number;
    class?: string;
    row: Snippet<[T, number]>;
    /** Searchable text of row `i` (used for ⌘F AND unmeasured height estimates). */
    findText: (item: T, index: number) => string;
    /** Extra character allowance per row for tags (e.g., pod/container badge). */
    extraChars?: (item: T, index: number) => number;
  }
  let {
    items,
    lineHeight,
    overscan = 6,
    version = 0,
    class: cls = '',
    row,
    findText,
    extraChars,
  }: Props = $props();

  let viewport = $state<HTMLDivElement | undefined>(undefined);
  let winEl = $state<HTMLDivElement | undefined>(undefined);
  let scrollTop = $state(0);
  let clientH = $state(0);
  let clientW = $state(0);
  let measureVer = $state(0);

  /** Measured heights keyed by item object identity (so trims at head don't
   *  shift measurements onto the wrong row!). */
  let measured = new WeakMap<object, number>();
  let lastWidth = 0;

  // Approximate monospace character width (~7.2 px at 12 px mono font).
  const CHAR_W = 7.2;
  const colsPerLine = $derived(Math.max(20, Math.floor(Math.max(160, clientW - 24) / CHAR_W)));

  function estHeight(item: T, i: number, cols: number): number {
    if (item && typeof item === 'object') {
      const m = measured.get(item as object);
      if (m !== undefined && m > 0) return m;
    }
    const len = findText(item, i).length + (extraChars ? extraChars(item, i) : 0);
    const wrapped = Math.max(1, Math.ceil(len / cols));
    return wrapped * lineHeight;
  }

  // Prefix sums: `offsets[i]` is the top Y of row `i`; `offsets[n]` is total height.
  const offsets = $derived.by(() => {
    void version;
    void measureVer;
    const cols = colsPerLine;
    const n = items.length;
    const arr = new Float64Array(n + 1);
    let y = 0;
    for (let i = 0; i < n; i++) {
      arr[i] = y;
      y += estHeight(items[i], i, cols);
    }
    arr[n] = y;
    return arr;
  });

  const total = $derived(offsets[items.length] ?? 0);

  function findRowAtY(offs: Float64Array, n: number, y: number): number {
    if (n <= 0) return 0;
    let lo = 0;
    let hi = n - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (offs[mid] <= y) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  const range = $derived.by(() => {
    // Count from the (version-tracked) offsets, not `items.length`: callers
    // grow `items` in place, so an early return on an empty list must still
    // subscribe to `version` or the first matching line never renders.
    const offs = offsets;
    const n = offs.length - 1;
    if (n === 0) return { start: 0, end: 0 };
    const first = findRowAtY(offs, n, Math.max(0, scrollTop));
    const last = findRowAtY(offs, n, Math.max(0, scrollTop + (clientH || 600)));
    return {
      start: Math.max(0, first - overscan),
      end: Math.min(n, last + overscan + 1),
    };
  });

  const slice = $derived((void version, items.slice(range.start, range.end)));
  const startTop = $derived(offsets[range.start] ?? 0);

  // Clear cached measurements when the viewport width changes (wrapping changes).
  $effect(() => {
    const w = clientW;
    if (w > 0 && Math.abs(w - lastWidth) > 2) {
      lastWidth = w;
      measured = new WeakMap<object, number>();
      measureVer++;
    }
  });

  // Measure rendered rows after each render/resize and reconcile heights.
  function measureRendered(): void {
    const el = winEl;
    if (!el) return;
    let changed = false;
    const start = range.start;
    const kids = el.children;
    for (let k = 0; k < kids.length; k++) {
      const item = items[start + k];
      if (!item || typeof item !== 'object') continue;
      const h = (kids[k] as HTMLElement).getBoundingClientRect().height;
      if (h > 0) {
        const rounded = Math.ceil(h);
        const prev = measured.get(item as object);
        if (prev === undefined || Math.abs(prev - rounded) > 1) {
          measured.set(item as object, rounded);
          changed = true;
        }
      }
    }
    if (changed) measureVer++;
  }

  $effect(() => {
    void range.start;
    void range.end;
    void version;
    void clientW;
    const raf = requestAnimationFrame(measureRendered);
    return () => cancelAnimationFrame(raf);
  });

  $effect(() => {
    const text = findText;
    return registerFindProvider({
      root: () => viewport ?? null,
      count: () => items.length,
      text: (i) => text(items[i], i),
      reveal: async (i) => {
        if (!viewport || i < 0 || i >= items.length) return;
        const targetY = offsets[i] ?? 0;
        viewport.scrollTop = Math.max(0, targetY - (clientH || 600) / 2);
        scrollTop = viewport.scrollTop;
        await tick();
        measureRendered();
        await tick();
        // Re-center after measuring newly mounted rows around the match.
        const exactY = offsets[i] ?? targetY;
        const rowH = (offsets[i + 1] ?? exactY + lineHeight) - exactY;
        if (exactY < viewport.scrollTop || exactY + rowH > viewport.scrollTop + (clientH || 600)) {
          viewport.scrollTop = Math.max(0, exactY - (clientH || 600) / 2);
          scrollTop = viewport.scrollTop;
          await tick();
        }
      },
      rowElement: (i) => (i >= range.start && i < range.end ? (winEl?.children[i - range.start] ?? null) : null),
    });
  });

  let scrollRaf = 0;
  function onScroll(e: Event): void {
    const el = e.currentTarget as HTMLElement;
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      scrollTop = el.scrollTop;
    });
  }
  $effect(() => () => {
    if (scrollRaf) {
      cancelAnimationFrame(scrollRaf);
      scrollRaf = 0;
    }
  });
</script>

<div
  class="vlist {cls}"
  bind:this={viewport}
  bind:clientHeight={clientH}
  bind:clientWidth={clientW}
  onscroll={onScroll}
>
  <div class="vlist-sizer" style="height:{total}px">
    <div class="vlist-win" bind:this={winEl} style="transform:translateY({startTop}px)">
      {#each slice as item, i (range.start + i)}
        {@render row(item, range.start + i)}
      {/each}
    </div>
  </div>
</div>

<style>
  .vlist {
    overflow: auto;
    position: relative;
    contain: layout style;
  }
  .vlist-sizer {
    position: relative;
    width: 100%;
  }
  .vlist-win {
    position: absolute;
    top: 0;
    inset-inline-start: 0;
    inset-inline-end: 0;
  }
</style>
