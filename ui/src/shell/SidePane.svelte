<script lang="ts">
  // The side pane: a movable local native webview on desktop, or an iframe
  // at `?embed=1#/<route>` — its own router and stores (lib/sidePane.ts). It
  // has no bar of its own: its Swap / Open in main pane / Close controls sit
  // at the end of the page's own top row, inside the frame (PaneControls).
  // The frame is built once per pane and navigated in place afterwards, so
  // changing the pane's module never reloads it. Until it reports ready, a
  // cover shaped like the page (a header row + skeleton) stands in, with a
  // Close button; a pane that never boots says so, with Retry.
  import { untrack } from 'svelte';
  import { nativePane, nativePaneAvailable } from '../lib/nativePane';
  import { paneBounds, LatestPaneLayout, type PaneBounds } from '../lib/nativePanePolicy';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import { sidePane } from '../lib/stores/sidePane.svelte';
  import { ui, isDesktopApp } from '../lib/stores/ui.svelte';

  interface Props {
    label: string;
  }
  let { label }: Props = $props();

  let surface: HTMLElement | undefined = $state();
  let scheduleLayout: (() => void) | undefined;
  $effect(() => {
    const el = surface;
    void sidePane.generation;
    if (!el || !nativePaneAvailable) return;
    return untrack(() => {
      let bounds: PaneBounds = paneBounds(el.getBoundingClientRect(), window.innerWidth, window.innerHeight, ui.zoom) ?? { x: 0, y: 0, width: 1, height: 1 };
      const stop = sidePane.attachNative(bounds);
      let raf = 0;
      let restoreFocus = false;
      let occluded = false;
      const layouts = new LatestPaneLayout<{ bounds: PaneBounds; visible: boolean; restore: boolean }>(async (next) => {
        await nativePane.layout(next.bounds, next.visible);
        if (next.visible && next.restore) {
          await nativePane.restoreAttachedFocus(() => sidePane.showing && !ui.overlayOpen && !ctxMenu.open && !sidePane.dragging);
          restoreFocus = false;
        }
      });
      const schedule = (): void => {
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          bounds = paneBounds(el.getBoundingClientRect(), window.innerWidth, window.innerHeight, ui.zoom) ?? bounds;
          const blocked = ui.overlayOpen || ctxMenu.open || sidePane.dragging;
          if (blocked && !occluded) restoreFocus = sidePane.focused;
          const visible = sidePane.showing && sidePane.status === 'ready' && !blocked;
          const restore = visible && restoreFocus;
          occluded = blocked;
          layouts.push({ bounds, visible, restore });
        });
      };
      scheduleLayout = schedule;
      const observer = new ResizeObserver(schedule);
      observer.observe(el);
      window.addEventListener('resize', schedule);
      schedule();
      return () => {
        scheduleLayout = undefined;
        cancelAnimationFrame(raf);
        observer.disconnect();
        window.removeEventListener('resize', schedule);
        layouts.stop();
        stop();
      };
    });
  });
  $effect(() => {
    void sidePane.showing; void sidePane.status; void sidePane.nativeState;
    void sidePane.placement; void sidePane.dragging; void ui.zoom; void ui.overlayOpen; void ctxMenu.open;
    scheduleLayout?.();
  });

  let frame: HTMLIFrameElement | undefined = $state();
  $effect(() => {
    const f = frame;
    if (!f) return;
    sidePane.attach(f);
    return () => sidePane.detach(f);
  });

  // The cover's header row sits where the page's will: under the traffic
  // lights when this pane leads and the sidebar is the narrow Rail.
  const padTraffic = $derived(isDesktopApp && sidePane.placement === 'leading' && !ui.railExpanded);
</script>

<section bind:this={surface} class="side-pane" class:parked={nativePaneAvailable && !sidePane.showing} aria-label={`${label} (side pane)`} data-testid="side-pane" data-module={sidePane.key}>
  {#if !nativePaneAvailable}
  {#key sidePane.generation}
    <iframe
      bind:this={frame}
      src={sidePane.frameSrc()}
      title={`${label} (side pane)`}
      class:ready={sidePane.status === 'ready'}
      class:dragging={sidePane.dragging}
      data-testid="side-pane-frame"
    ></iframe>
  {/key}
  {/if}
  {#if sidePane.status !== 'ready'}
    <div class="sp-cover" data-testid="side-pane-cover">
      <div class="sp-head chrome-material" class:desktop-pad={padTraffic}>
        <span class="sp-title ellipsis">{label}</span>
        <span class="sp-grow"></span>
        <button
          class="icon-btn"
          onclick={() => sidePane.close()}
          aria-label="Close side pane"
          title="Close side pane" aria-keyshortcuts="Meta+\"
        >
          <Icon name="x" size={14} />
        </button>
      </div>
      <div class="sp-status" class:failed={sidePane.status === 'error'}>
        <LoadState what={label} loading={sidePane.status === 'loading'} empty rows={6}
          error={sidePane.status === 'error' ? 'The side pane didn’t start.' : null}
          onretry={() => sidePane.retry()}
        >
          {#snippet errorActions()}
            <button class="btn" onclick={() => sidePane.close()}>Close pane</button>
          {/snippet}
        </LoadState>
      </div>
    </div>
  {/if}
</section>

<style>
  .side-pane {
    position: relative;
    display: flex;
    min-width: 0;
    min-height: 0;
    background: var(--bg);
    /* The split container (App) sets --side-share, already clamped so
       neither pane drops under PANE_MIN_PX; the divider is the 1px between. */
    flex: 0 0 auto;
    width: calc(var(--side-share, 0.5) * 100%);
  }
  .side-pane.parked { display: none; }
  iframe {
    flex: 1;
    width: 100%;
    height: 100%;
    border: 0;
    display: block;
    background: var(--bg);
    opacity: 0;
    transition: opacity var(--dur-fast) var(--ease-out);
  }
  iframe.ready {
    opacity: 1;
  }
  /* A divider drag must not lose its pointer to the other document. */
  iframe.dragging {
    pointer-events: none;
  }
  .sp-cover {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  /* Shaped like the PageHeader row the page will draw (46px, chrome glass,
     hairline), so the pane doesn't jump when it's ready. */
  .sp-head {
    flex-shrink: 0;
    block-size: var(--chrome-row-h);
    display: flex;
    align-items: center;
    gap: 8px;
    padding-inline: 20px 16px;
    border-block-end: 1px solid var(--separator);
  }
  .sp-head.desktop-pad {
    padding-inline-start: 84px;
  }
  .sp-head :global(.icon-btn) {
    inline-size: var(--chrome-control-h);
    block-size: var(--chrome-control-h);
  }
  .sp-title {
    font-size: var(--fs-l);
    font-weight: 600;
    color: var(--text);
  }
  .sp-grow {
    flex: 1;
  }
  .sp-status {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
  }
  .sp-status.failed {
    display: grid;
    align-content: safe center;
  }
  @media (prefers-reduced-motion: reduce) {
    iframe {
      transition: none;
    }
  }
</style>
