<script lang="ts" module>
  export interface ScrollTarget {
    index: number;
    /** px into that row (an anchor), or centre it. */
    offset?: number;
    center?: boolean;
    /** Bump to scroll again to the same place. */
    v: number;
  }
</script>

<script lang="ts">
  // The log's virtual list (design §11: at most a few hundred rows mounted,
  // 60 fps over a 20,000-line log): rows of different heights (stage and
  // block headers, wrapped lines, 44 px rows on a phone), estimated first and
  // measured once mounted (lib/diff/diff-virtual's offsets). The first visible
  // row is the anchor: content changing above it (a fold, a body arriving, a
  // row measured taller) leaves the view where it was.
  import { untrack, type Snippet } from 'svelte';
  import { resum, rowAt } from '../../../../lib/diff/diff-virtual';

  interface Props {
    count: number;
    /** Changes (any value) when the rows changed, same count or not. */
    version: unknown;
    key: (i: number) => string | number;
    estimate: (i: number) => number;
    row: Snippet<[number]>;
    target?: ScrollTarget | null;
    /** Keep the end in view while rows arrive. */
    follow?: boolean;
    /** The first visible row and px into it; `user` when the person scrolled. */
    onview?: (top: number, offset: number, atBottom: boolean, user: boolean) => void;
    label?: string;
    /** Lines wrap (no sideways scroll). */
    wrap?: boolean;
  }
  let { count, version, key, estimate, row, target = null, follow = false, onview, label = 'Build log', wrap = false }: Props = $props();

  const OVERSCAN = 600;
  const MAX_MEASURED = 50_000;

  let viewport = $state<HTMLDivElement | null>(null);
  let scrollTop = $state(0);
  let viewH = $state(0);
  let layoutTick = $state(0);
  let heights = new Float64Array(0);
  let offsets = new Float64Array(1);
  let n = 0;
  const measured = new Map<string | number, number>();
  // The anchor, kept current on every scroll (by key: indexes shift when rows change).
  let topKey: string | number | null = null;
  let topIndex = 0;
  let topDelta = 0;
  let restore = false;
  let lastTarget: { t: ScrollTarget; at: number } | null = null;
  let intentAt = 0;

  function rebuild(): void {
    n = count;
    heights = new Float64Array(n);
    offsets = new Float64Array(n + 1);
    for (let i = 0; i < n; i++) heights[i] = measured.get(key(i)) ?? estimate(i);
    resum(heights, offsets, 0);
    restore = true;
    layoutTick++;
  }
  $effect.pre(() => {
    void count;
    void version;
    untrack(rebuild);
  });

  /** The anchor's new index: near where it was, else anywhere. */
  function findKey(k: string | number, near: number): number {
    for (let d = 0; d < 400; d++) {
      if (near + d < n && key(near + d) === k) return near + d;
      if (d && near - d >= 0 && near - d < n && key(near - d) === k) return near - d;
    }
    for (let i = 0; i < n; i++) if (key(i) === k) return i;
    return -1;
  }

  function apply(): void {
    const el = viewport;
    if (!el) return;
    if (lastTarget && Date.now() - lastTarget.at < 600) {
      const t = lastTarget.t;
      if (t.index >= 0 && t.index < n) {
        const top = offsets[t.index] + (t.center ? heights[t.index] / 2 - el.clientHeight / 2 : (t.offset ?? 0));
        el.scrollTop = Math.max(0, top);
      }
    } else if (follow) {
      el.scrollTop = el.scrollHeight;
    } else if (restore && topKey !== null) {
      const i = findKey(topKey, topIndex);
      if (i >= 0) el.scrollTop = offsets[i] + topDelta;
    }
    restore = false;
    scrollTop = el.scrollTop;
    note(false);
  }
  // After the DOM took the new sizes.
  $effect(() => {
    void layoutTick;
    untrack(apply);
  });
  $effect(() => {
    const t = target;
    if (!t) return;
    untrack(() => {
      lastTarget = { t, at: Date.now() };
      apply();
    });
  });

  function note(user: boolean): void {
    const el = viewport;
    if (!el || n === 0) return;
    topIndex = rowAt(offsets, n, el.scrollTop);
    topKey = key(topIndex);
    topDelta = el.scrollTop - offsets[topIndex];
    const atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 24;
    onview?.(topIndex, topDelta, atBottom, user);
  }

  let raf = 0;
  function onscroll(): void {
    if (raf) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      if (!viewport) return;
      scrollTop = viewport.scrollTop;
      const user = Date.now() - intentAt < 1200;
      if (user) lastTarget = null;
      note(user);
    });
  }
  /** The person's own scrolling (wheel, touch, pointer, keys) — not ours. */
  function intents(el: HTMLElement) {
    const on = () => (intentAt = Date.now());
    const evs = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;
    for (const ev of evs) el.addEventListener(ev, on, { passive: true });
    return () => {
      for (const ev of evs) el.removeEventListener(ev, on);
    };
  }
  $effect(() => () => cancelAnimationFrame(raf));

  const ro =
    typeof ResizeObserver === 'undefined'
      ? null
      : new ResizeObserver((entries) => {
          let min = n;
          let above = 0;
          for (const e of entries) {
            const el = e.target as HTMLElement;
            const i = Number(el.dataset.i);
            if (!(i < n)) continue;
            const h = e.borderBoxSize?.[0]?.blockSize ?? el.offsetHeight;
            if (!h || Math.abs(h - heights[i]) < 0.5) continue;
            if (measured.size >= MAX_MEASURED) measured.delete(measured.keys().next().value!);
            measured.set(key(i), h);
            if (i < topIndex) above += h - heights[i];
            heights[i] = h;
            min = Math.min(min, i);
          }
          if (min === n) return;
          resum(heights, offsets, min);
          if (above && viewport && !follow) viewport.scrollTop += above;
          layoutTick++;
        });
  $effect(() => () => ro?.disconnect());
  function observe(el: HTMLElement) {
    ro?.observe(el);
    return () => ro?.unobserve(el);
  }

  const win = $derived.by(() => {
    void layoutTick;
    void version;
    if (n === 0) return { s: 0, e: 0, y: 0, total: 0 };
    const s = rowAt(offsets, n, scrollTop - OVERSCAN);
    const e = Math.min(n, rowAt(offsets, n, scrollTop + (viewH || 800) + OVERSCAN) + 1);
    return { s, e, y: offsets[s], total: offsets[n] };
  });
  const indexes = $derived(Array.from({ length: win.e - win.s }, (_, k) => win.s + k));
</script>

<div class="loglist" role="log" aria-label={label} bind:this={viewport} bind:clientHeight={viewH} {onscroll} {@attach intents} data-testid="jk-loglist">
  <div class="sizer" class:wrap style:height="{win.total}px">
    <div class="win" style:transform="translateY({win.y}px)">
      {#each indexes as i (key(i))}
        <div class="slot" data-i={i} {@attach observe}>{@render row(i)}</div>
      {/each}
    </div>
  </div>
</div>

<style>
  .loglist {
    flex: 1;
    min-height: 0;
    overflow: auto;
    position: relative;
    contain: strict;
    overscroll-behavior: contain;
  }
  .sizer {
    position: relative;
    min-width: 100%;
    width: max-content;
  }
  .sizer.wrap {
    width: 100%;
    --log-ws: pre-wrap;
  }
  .win {
    position: absolute;
    inset-inline: 0;
    top: 0;
  }
</style>
