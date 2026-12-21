<script lang="ts">
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { lazyComponent, whenIdle } from '../../lib/lazy-component.svelte';
  import HomeToday from './HomeToday.svelte';
  import type PinnedDashboard from './PinnedDashboard.svelte';

  // Today owns the first paint. Give it priority over seeding widgets,
  // restoring saved layouts and registering space commands from below the fold.
  const isPageActive = usePageActive();
  const pinned = lazyComponent(() => import('./PinnedDashboard.svelte'));
  let ready = $state(false);
  $effect(() => {
    if (!ready && isPageActive()) return whenIdle(() => ready = true, 500);
  });
  let dashboard = $state.raw<ReturnType<typeof PinnedDashboard>>();
  const zoomed = $derived(dashboard?.zoomed() ?? false);
  const countdown = $derived(dashboard?.countdown());

  // A completed job can remove a row while someone is using a pinned widget.
  // Hold the space until they leave the widgets. A new approval can still grow Today.
  // Preserve fractional CSS pixels. Rounding offsetHeight up and writing it
  // back as a minimum resizes this same wrapper during observer delivery.
  let todayRect = $state<DOMRectReadOnly>();
</script>

<!-- Swipe is a shortcut for the space tabs and arrow keys. -->
<div class="home" role="region" aria-label="Home dashboard"
  ontouchstart={e => dashboard?.onTouchStart(e)}
  ontouchend={e => dashboard?.onTouchEnd(e)}
  ontouchcancel={() => dashboard?.onTouchCancel()}>
  <PageHeader title="Home" />
  <PageBody padded={false} fill>
    {#if countdown}
      {#key countdown.epoch}
        <div class="progress" aria-hidden="true"><i style:animation-duration="{countdown.duration}ms"></i></div>
      {/key}
    {/if}
    <div class="stage" role="group" aria-label="Home widgets">
      <div class="desk" class:phone={viewport.isPhone} class:zooming={zoomed}>
        <div
          class="today"
          hidden={zoomed}
          inert={zoomed}
          bind:contentRect={todayRect}
          style:min-block-size={todayRect && dashboard?.inspecting() ? todayRect.height + 'px' : null}
        ><HomeToday paused={zoomed || !isPageActive()} /></div>
        {#if ready && pinned.component}
          <pinned.component bind:this={dashboard} />
        {:else if pinned.error}
          <LoadState what="pinned widgets" variant="compact" error={pinned.error} onretry={() => pinned.retry()} />
        {:else}
          <LoadState what="pinned widgets" variant="compact" loading empty />
        {/if}
      </div>
    </div>
  </PageBody>
</div>

<style>
  /* The desktop: the backdrop stays inside Home while its widgets scroll
     (instead of `background-attachment: fixed`, which repaints on every scroll
     frame in WebKit). "None" — or reduced transparency — leaves plain --bg. */
  .home {
    position: relative;
    isolation: isolate;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background-color: var(--bg);
  }
  .home::before {
    content: '';
    position: absolute;
    inset: 0;
    z-index: -1;
    pointer-events: none;
    background-color: var(--bg);
    background-image: var(--ambient-image);
    background-size: cover;
    background-position: center;
    transform: translateZ(0);
  }
  /* Cycling countdown: a hairline under the toolbar, only while cycling. */
  .progress {
    height: 2px;
    flex: none;
    overflow: hidden;
  }
  .progress i {
    display: block;
    height: 100%;
    width: 100%;
    background: var(--accent-line-strong);
    transform-origin: left;
    animation: otto-grow-x linear forwards;
  }
  :global([dir='rtl']) .progress i {
    transform-origin: right;
  }
  @media (prefers-reduced-motion: reduce) {
    .progress i {
      animation: none;
      transform: scaleX(1);
      opacity: 0.4;
    }
  }
  .stage {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  .desk {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    /* Edges line up with the toolbar title (20px inset); the bottom clears
       the floating bar when it overlays the page (--fb-clearance). */
    padding: var(--sp-9) 0 max(28px, var(--fb-clearance, 0px));
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
  }
  .desk.phone {
    padding: var(--sp-6) 0 max(24px, var(--fb-clearance, 0px));
    gap: var(--sp-6);
  }
  /* Zoomed: the desk is the zoomed box's containing block. Everything else in
     it is hidden, so nothing scrolls and the box sits over the whole stage. */
  .desk.zooming {
    overflow: hidden;
    --zoom-inset: 16px;
  }
  .desk.phone.zooming {
    --zoom-inset: 8px;
  }
  /* A held minimum must never let the flex column shrink below new
     inbox content and place Pinned on top of a newly arrived receipt. */
  .today {
    flex: none;
  }
  .today[hidden] {
    display: none;
  }
</style>
