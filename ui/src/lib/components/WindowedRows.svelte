<script lang="ts" generics="T">
  // Lightweight fixed-row windowing over an outer scroller (same math as
  // SchemaTree/ListWindow, without pulling findProviders into small pages).
  import type { Snippet } from 'svelte';
  import { untrack } from 'svelte';

  interface Props {
    items: readonly T[];
    keyOf: (item: T) => string;
    rowSel: string;
    min?: number;
    rowH?: number;
    overscan?: number;
    class?: string;
    render: Snippet<[T, number]>;
  }

  let { items, keyOf, rowSel, min = 40, rowH: initH = 52, overscan = 8, class: klass = '', render }: Props = $props();
  let rel = $state(0);
  let viewH = $state(800);
  // svelte-ignore state_referenced_locally
  let rowH = $state(initH);

  const win = $derived.by(() => {
    const n = items.length;
    if (n <= min || rowH <= 0) return { start: 0, end: n, top: 0, bottom: 0 };
    const first = Math.floor(Math.max(0, rel) / rowH);
    const last = Math.ceil(Math.max(0, rel + Math.max(viewH, 1)) / rowH);
    const start = Math.max(0, Math.min(n, first - overscan));
    const end = Math.max(start, Math.min(n, last + overscan));
    return { start, end, top: start * rowH, bottom: (n - end) * rowH };
  });
  const slice = $derived(items.slice(win.start, win.end));

  function attach(list: HTMLElement): () => void {
    let sc: HTMLElement | null = list.parentElement;
    while (sc && sc !== document.body && sc !== document.documentElement) {
      const oy = getComputedStyle(sc).overflowY;
      if (oy === 'auto' || oy === 'scroll' || oy === 'overlay') break;
      sc = sc.parentElement;
    }
    if (sc === document.body || sc === document.documentElement) sc = null;
    let raf = 0;
    let needMeasure = true;
    const sync = () => {
      raf = 0;
      if (!list.isConnected) return;
      // Hidden inside a kept-alive slot: keep the current slice intact.
      if (sc ? sc.clientHeight === 0 : list.getClientRects().length === 0) return;
      const top = list.getBoundingClientRect().top;
      rel = sc ? sc.getBoundingClientRect().top - top : -top;
      viewH = sc ? sc.clientHeight : window.innerHeight;
      if (needMeasure) {
        const el = list.querySelector<HTMLElement>(rowSel);
        if (el) {
          const h = el.getBoundingClientRect().height;
          if (h > 4 && Math.abs(h - rowH) > 0.25) rowH = h;
          needMeasure = false;
        }
      }
    };
    const refresh = () => { if (!raf) raf = requestAnimationFrame(sync); };
    const target: HTMLElement | Window = sc ?? window;
    untrack(sync);
    target.addEventListener('scroll', refresh, { passive: true });
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(() => { needMeasure = true; refresh(); }) : null;
    if (ro && sc) ro.observe(sc);
    return () => {
      target.removeEventListener('scroll', refresh);
      ro?.disconnect();
      if (raf) cancelAnimationFrame(raf);
    };
  }
</script>

<div class="win-rows {klass}" {@attach attach}>
  {#if win.top}<div class="win-pad" style:block-size="{win.top}px" aria-hidden="true"></div>{/if}
  {#each slice as item, i (keyOf(item))}{@render render(item, win.start + i)}{/each}
  {#if win.bottom}<div class="win-pad" style:block-size="{win.bottom}px" aria-hidden="true"></div>{/if}
</div>

<style>
  .win-rows { display: flex; flex-direction: column; gap: inherit; min-inline-size: 0; }
  .win-pad { flex: none; pointer-events: none; }
</style>
