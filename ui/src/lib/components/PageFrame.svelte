<script lang="ts">
  // A page inside Otto that is kept apart from it: a sandboxed frame whose
  // script cannot reach Otto's document, storage or API. When `version`
  // changes the new page loads behind the old one and takes its place once it
  // is there, so a file that is written often does not flicker.
  //
  // `origin`: the page keeps its own web origin (its sign-in, its storage). Never
  // for a page served by Otto itself — the caller checks; this checks again.
  import { baseUrl } from '../api/client';

  interface Props {
    src: string;
    version?: string | null;
    title: string;
    origin?: boolean;
    testid?: string;
  }
  let { src, version = null, title, origin = false, testid }: Props = $props();

  type Shown = { key: string; src: string };
  type ScrollSnap = { x: number; y: number; h: string; b: [number, number, number][] };
  let front = $state.raw<Shown | null>(null);
  let back = $state.raw<Shown | null>(null);
  const frameEls = new Map<string, HTMLIFrameElement>();
  let lastScroll: ScrollSnap | null = null;
  let swapTimer: ReturnType<typeof setTimeout> | null = null;

  function clearSwapTimer(): void {
    if (swapTimer !== null) { clearTimeout(swapTimer); swapTimer = null; }
  }
  function bindFrame(el: HTMLIFrameElement, key: string) {
    frameEls.set(key, el);
    return { destroy() { if (frameEls.get(key) === el) frameEls.delete(key); } };
  }
  function commitBack(key: string): void {
    if (back?.key !== key) return;
    clearSwapTimer();
    front = back;
    back = null;
  }

  function foreign(url: string): boolean {
    try {
      const to = new URL(url, location.href);
      // This Mac by any name on Otto's own port is Otto.
      const here = /^(localhost|127(\.\d+){3}|\[::1\])$/;
      return [new URL(location.href), new URL(baseUrl(), location.href)].every((own) =>
        to.origin !== own.origin && !(to.port === own.port && here.test(to.hostname) && here.test(own.hostname)));
    } catch {
      return false;
    }
  }
  const sandbox = $derived(origin && foreign(src) ? 'allow-scripts allow-forms allow-same-origin' : 'allow-scripts');

  $effect(() => {
    const onMessage = (ev: MessageEvent): void => {
      const d = ev.data;
      if (!d || typeof d !== 'object') return;
      if (d.__ottoPageScroll === 1 && front && ev.source === frameEls.get(front.key)?.contentWindow) {
        const x = typeof d.x === 'number' && Number.isFinite(d.x) && d.x >= 0 ? d.x : 0;
        const y = typeof d.y === 'number' && Number.isFinite(d.y) && d.y >= 0 ? d.y : 0;
        const h = typeof d.h === 'string' && d.h.startsWith('#') && d.h.length <= 256 ? d.h : '';
        const b: [number, number, number][] = Array.isArray(d.b)
          ? d.b.slice(0, 32).filter((t: unknown): t is [number, number, number] =>
            Array.isArray(t) && t.length === 3 && t.every((v) => typeof v === 'number' && Number.isFinite(v) && v >= 0))
          : [];
        lastScroll = { x, y, h, b };
      } else if (d.__ottoPageReady === 1 && back && ev.source === frameEls.get(back.key)?.contentWindow) {
        commitBack(back.key);
      }
    };
    window.addEventListener('message', onMessage);
    return () => { window.removeEventListener('message', onMessage); clearSwapTimer(); };
  });

  $effect(() => {
    const next = { key: `${src} ${version ?? ''}`, src };
    if (next.key === front?.key) { clearSwapTimer(); back = null; return; }
    if (next.key === back?.key) return;
    clearSwapTimer();
    // Another page replaces the frame at once; a new version waits its turn
    // and restores the current scroll position before swapping in.
    if (!front || front.src !== src) { lastScroll = null; front = next; back = null; } else back = next;
  });
  function ready(key: string): void {
    if (back?.key !== key) return;
    const snap = lastScroll;
    const hasScroll = !!snap && (snap.x > 0 || snap.y > 0 || !!snap.h || snap.b.length > 0);
    const targetWin = frameEls.get(key)?.contentWindow;
    if (hasScroll && targetWin) {
      clearSwapTimer();
      // Target is a sandboxed opaque-origin iframe (`null` origin); only scroll
      // coordinates are sent, never private or user data.
      targetWin.postMessage({ __ottoPageRestore: 1, x: snap.x, y: snap.y, h: snap.h, b: snap.b }, '*');
      swapTimer = setTimeout(() => commitBack(key), 180);
      return;
    }
    commitBack(key);
  }
  const frames = $derived([front, back].filter((f): f is Shown => !!f));
</script>

<div class="page-frame">
  {#each frames as f (f.key)}
    <iframe use:bindFrame={f.key} {sandbox} src={f.src} {title} referrerpolicy="no-referrer" class:waiting={f === back} inert={f === back} aria-hidden={f === back}
      data-testid={f === back ? undefined : testid} onload={() => ready(f.key)}></iframe>
  {/each}
</div>

<style>
  .page-frame { position: relative; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  /* A page without its own colours expects white, as in any browser. */
  iframe { position: absolute; inset: 0; inline-size: 100%; block-size: 100%; border: 0; background: Canvas; color-scheme: light; }
  .waiting { visibility: hidden; }
</style>
