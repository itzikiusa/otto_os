<script lang="ts">
  // The top of Home: the headline answers "what needs me?", then one list seen
  // three ways. Now is what waits (HomeNow); Catch up is what changed since the
  // last visit (MorningBriefing); Timeline is everything in order of time
  // (WorkTimeline). Those two load, and read their sources, only when opened.
  // What works, what comes next and the plan limits sit in a quiet column
  // beside all three (HomeSide). Wording: homeText.ts; data: today.svelte.ts.
  // The composer is the floating bar, docked under this on desktop; a phone or
  // tablet (no in-app bar) gets the same "Ask anything" entry here, opening
  // the command sheet. Rows sit straight on the page: HomePage tints the
  // ambient backdrop so dim text stays AA over it (unit/ambient.test.ts).
  import { untrack } from 'svelte';
  import { formatDate } from '../../lib/intlCache';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { plural } from '../../lib/plural';
  import { barStore } from '../../lib/stores/bar.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { router } from '../../lib/router.svelte';
  import HomeNow from './HomeNow.svelte';
  import { homeTime } from './homeTime.svelte';
  import { needsHeadline, workingSentence } from './homeText';
  import { today, type HomeView } from './today.svelte';

  let { paused = false }: { paused?: boolean } = $props();

  const side = lazyComponent(() => import('./HomeSide.svelte'));
  const briefing = lazyComponent(() => import('./MorningBriefing.svelte'));
  const timeline = lazyComponent(() => import('./WorkTimeline.svelte'));
  const VIEWS: { id: HomeView; label: string; testid: string }[] = [
    { id: 'now', label: 'Now', testid: 'home-now-tab' },
    { id: 'catchup', label: 'Catch up', testid: 'home-briefing-toggle' },
    { id: 'timeline', label: 'Timeline', testid: 'home-timeline-toggle' },
  ];

  $effect(() => {
    if (router.parts[0] !== 'home' || router.parts[1] !== 'needs') return;
    today.workQuery = '';
    today.view = 'now';
    today.expanded.needs = true;
    router.replace('home');
  });

  // untrack: start() runs the first load synchronously, and that load reads
  // ws.currentId / auth.can(). Tracked, every boot change to them (grants
  // arriving, the saved workspace resolving) stopped the poller — aborting
  // its load AFTER the requests went out — and started a new one: three
  // full Today loads before Home's first paint.
  $effect(() => {
    if (paused) return;
    untrack(() => today.start());
    return () => today.stop();
  });
  // A workspace switch changes every fetched list, and on a cold boot the
  // first load waits for the list to settle (today.start). Not on mount:
  // start() already loads once the list is in, and a refresh then queued a
  // second full load (needs-you, tasks, approvals, designs…).
  let seenWs: string | undefined;
  $effect(() => {
    const key = ws.listSettled ? `ws:${ws.currentId}:${auth.me?.id}` : 'pending';
    if (!paused && seenWs !== undefined && key !== seenWs) today.refresh();
    seenWs = key;
  });
  // Before the views render: they format their times with it.
  $effect.pre(() => {
    const scope = { user: auth.me?.id ?? '', workspace: ws.currentId ?? '' };
    untrack(() => homeTime.sync(scope));
  });

  // What a waiting thread asks for and what an agent was handed: read only
  // while such a row is on the page.
  const unsaid = $derived(today.unsaid.asking.length > 0 || today.unsaid.leads.length > 0);
  $effect(() => {
    if (paused || !unsaid) return;
    let stop: (() => void) | undefined;
    let left = false;
    void import('./threadSays.svelte').then(({ watchThreadSays }) => {
      if (!left) stop = watchThreadSays();
    }, () => { /* the rows keep their plain words */ });
    return () => {
      left = true;
      stop?.();
    };
  });

  // Approvals are the only fetched part of "needs you"; the rest is live.
  const checked = $derived(today.approvalsReady ? 'ready' : today.failedSources.includes('approvals') ? 'unchecked' : 'checking');
  const headline = $derived(needsHeadline(today.needsCount, checked));
  const line = $derived([
    `${formatDate(nowMinute(), { weekday: 'long', day: 'numeric', month: 'long' })}.`,
    workingSentence(today.running),
    today.unconfirmed ? `${plural(today.unconfirmed, 'receipt')} to check.` : '',
    today.failed || notifications.error ? 'Some sources unavailable.' : '',
  ].filter(Boolean).join(' '));
  const failedCopy = $derived(
    today.failedSources.length > 0
      ? `Couldn’t load ${today.failedSources.join(', ')}.`
      : 'One or more sources didn’t answer.',
  );
</script>

<section class="today" aria-label="Today">
  <div class="cols">
    <div class="main">
      <h2 class="hello">{headline}</h2>
      <p class="line" dir="auto">{line}</p>
      {#if today.failed}
        <!-- A source failed: say so via LoadState instead of letting a short
             list read as "nothing here". Retry re-polls every source. -->
        <div class="today-err">
          <LoadState what="some Today items" variant="compact" error={failedCopy} empty={false} onretry={() => today.refresh()} />
        </div>
      {/if}
      {#if !barStore.mounted}
        <button type="button" class="ask" data-testid="home-ask" onclick={() => ui.openPalette('english')}>
          <Icon name="sparkle" size={16} />
          <span>Ask anything, or run a command</span>
        </button>
      {/if}
      <div class="home-tabs segmented" role="tablist" aria-label="Home view">
        {#each VIEWS as v (v.id)}
          <button
            type="button"
            role="tab"
            id="home-tab-{v.id}"
            data-testid={v.testid}
            aria-selected={today.view === v.id}
            aria-controls="home-panel-{v.id}"
            tabindex={today.view === v.id ? 0 : -1}
            onkeydown={onTabKey}
            onclick={() => (today.view = v.id)}
          >{v.label}</button>
        {/each}
      </div>

      <!-- Now stays mounted behind the other two: its receipts and folds keep
           their state, and the line above counts them. -->
      <div role="tabpanel" id="home-panel-now" aria-labelledby="home-tab-now" hidden={today.view !== 'now'}>
        <HomeNow checking={checked === 'checking'} />
      </div>
      <div role="tabpanel" id="home-panel-catchup" aria-labelledby="home-tab-catchup" hidden={today.view !== 'catchup'}>
        {#if today.view === 'catchup'}
          {#if briefing.component}
            <briefing.component />
          {:else}
            <LoadState what="Catch up" variant="compact" loading={!briefing.error} error={briefing.error} empty onretry={() => briefing.retry()} />
          {/if}
        {/if}
      </div>
      <div role="tabpanel" id="home-panel-timeline" aria-labelledby="home-tab-timeline" hidden={today.view !== 'timeline'}>
        {#if today.view === 'timeline'}
          {#if timeline.component}
            <timeline.component />
          {:else}
            <LoadState what="Timeline" variant="compact" loading={!timeline.error} error={timeline.error} empty onretry={() => timeline.retry()} />
          {/if}
        {/if}
      </div>
    </div>
    <div class="beside">
      {#if side.component}
        <side.component />
      {:else if side.error}
        <LoadState what="working and next" variant="compact" error={side.error} onretry={() => side.retry()} />
      {/if}
    </div>
  </div>
</section>

<style>
  .today { container: home-today / inline-size; }
  .cols {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 264px;
    align-items: start;
    gap: 40px;
    max-inline-size: 1280px;
  }
  .main, .beside { min-inline-size: 0; }
  .hello {
    margin: 0;
    font-size: var(--fs-2xl);
    font-weight: 600;
    letter-spacing: -0.01em;
    color: var(--text);
  }
  .line {
    margin: var(--sp-2) 0 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .today-err { margin-block-start: var(--sp-4); }
  .home-tabs { margin-block: var(--sp-7) var(--sp-4); }
  /* The phone / tablet composer: the same "Ask" entry the desktop bar is. */
  .ask {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    inline-size: 100%;
    min-block-size: 52px;
    margin-block-start: var(--sp-6);
    padding-inline: var(--sp-6);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--shadow-card);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-l);
    text-align: start;
    cursor: text;
  }
  .ask :global(svg) { color: var(--accent-text); }
  @container home-today (max-width: 820px) {
    .cols { grid-template-columns: minmax(0, 1fr); gap: var(--sp-8); }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .home-tabs { display: flex; }
    .home-tabs button { flex: 1; min-block-size: 44px; }
  }
</style>
