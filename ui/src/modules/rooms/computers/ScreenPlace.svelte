<script module lang="ts">
  import type { Rect } from '../../../lib/nativeBrowser';
</script>

<script lang="ts">
  // The place of the other Mac's picture: keeps the native view at this element,
  // and swaps it for a picture of itself while a menu or dialog is open, because
  // a native view paints above all of Otto.
  import { untrack } from 'svelte';
  import { nativeScreen } from '../../../lib/nativeScreen';
  import { ui } from '../../../lib/stores/ui.svelte';
  import type { OpenComputer } from './computers.svelte';

  interface Props {
    room: OpenComputer;
    /** Something of Otto's lies over the picture. */
    covered: boolean;
    label: string;
  }
  let { room, covered, label }: Props = $props();

  let hostEl = $state<HTMLDivElement | null>(null);

  export function rect(): Rect | null {
    if (!hostEl) return null;
    const r = hostEl.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return null;
    // Otto's own zoom magnifies the window without a reflow, so CSS pixels are
    // scaled to the points the view is placed in.
    const z = ui.zoom || 1;
    return { x: r.left * z, y: r.top * z, width: r.width * z, height: r.height * z };
  }

  let turn = 0;

  async function cover(session: string): Promise<void> {
    const mine = ++turn;
    // A few ms. A view too busy to answer is not waited for. One that shows
    // nothing yet must not replace the last picture of the connection before.
    const shot = room.phase !== 'live' ? undefined : await Promise.race([
      nativeScreen.snapshot(session),
      new Promise<undefined>((give) => setTimeout(() => give(undefined), 150)),
    ]);
    if (mine !== turn) return;
    if (shot) room.picture = shot;
    await nativeScreen.visible(session, false);
  }
  async function uncover(session: string): Promise<void> {
    const mine = ++turn;
    const at = rect();
    if (at) await nativeScreen.bounds(session, at);
    if (mine !== turn) return;
    await nativeScreen.visible(session, true);
    if (mine !== turn) return;
    room.picture = '';
    giveKeyboard();
  }

  /** The keyboard goes to the other Mac when a person just acted for it. */
  export function giveKeyboard(): void {
    if (!room.wantsKeyboard || !room.view || covered) return;
    room.wantsKeyboard = false;
    void nativeScreen.focus(room.view);
  }

  $effect(() => {
    const session = room.view, over = covered;
    if (!session || !hostEl) return;
    untrack(() => void (over ? cover(session) : uncover(session)));
    return () => { turn++; };
  });

  // At most one move per frame.
  $effect(() => {
    const el = hostEl, session = room.view;
    if (!el || !session) return;
    void ui.zoom;
    let frame = 0, last = '';
    const move = (): void => {
      frame = 0;
      const at = rect();
      if (!at) return;
      const key = [at.x, at.y, at.width, at.height].map(Math.round).join();
      if (key === last) return;
      last = key;
      void nativeScreen.bounds(session, at);
    };
    const sync = (): void => { frame ||= requestAnimationFrame(move); };
    const sizes = new ResizeObserver(sync);
    sizes.observe(el);
    window.addEventListener('resize', sync);
    window.addEventListener('transitionend', sync, true); // a side pane slid
    sync();
    return () => {
      if (frame) cancelAnimationFrame(frame);
      sizes.disconnect();
      window.removeEventListener('resize', sync);
      window.removeEventListener('transitionend', sync, true);
    };
  });
</script>

<div class="place" bind:this={hostEl} role="group" aria-label={label} data-testid="computer-screen">
  {#if room.picture}<img class="picture" class:dimmed={!room.view} src={room.picture} alt="" />{/if}
</div>

<style>
  .place { position: absolute; inset: 0; overflow: hidden; background: var(--surface-3); }
  .picture { display: block; inline-size: 100%; block-size: 100%; object-fit: contain; }
  .dimmed { opacity: 0.4; }
</style>
