<script lang="ts">
  import { formatDate } from '../../lib/intlCache';
  // The top of Home: one centred reading column (app.css .read-col) — the
  // greeting and today's line, then "Needs you" and "Working" as inbox rows
  // (lib/components/InboxRow, status words from lib/statusWords.ts), then
  // "Up next" and "Recent" only when they hold something (data:
  // today.svelte.ts). Approvals stay answerable in their row. The composer is
  // the floating bar, docked under this column on desktop; a phone or tablet
  // (no in-app bar) gets the same "Ask anything" entry here, opening the
  // command sheet. Text that sits straight on the ambient backdrop is --text
  // only (AA over any backdrop pixel — unit/ambient.test.ts); dim text lives on
  // the cards.
  import { tick, untrack } from 'svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { wordTone } from '../../lib/statusWords';
  import { auth } from '../../lib/stores/auth.svelte';
  import { notifications } from '../../lib/stores/notifications.svelte';
  import { plural } from '../../lib/plural';
  import { barStore } from '../../lib/stores/bar.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { now, rel } from '../../lib/stores/now.svelte';
  import { filterWork, today, type TodayRow } from './today.svelte';
  import { useInbox, deadlineText } from './inbox.svelte';
  import { isSlackPost } from '../../lib/slackMessage';
  import { router } from '../../lib/router.svelte';

  let { paused = false }: { paused?: boolean } = $props();

  // Most visits have no pending decisions. Load the decision sheet only
  // when an actionable approval is present. The row itself always opens.
  const actions = lazyComponent(() => import('./HomeDecision.svelte'));
  const recent = lazyComponent(() => import('./HomeRecent.svelte'));
  const briefing = lazyComponent(() => import('./MorningBriefing.svelte'));
  const timeline = lazyComponent(() => import('./WorkTimeline.svelte'));
  const activity = lazyComponent(() => import('./ActivityReview.svelte'));
  const proposed = lazyComponent(() => import('./ProposedEdit.svelte'));
  const inbox = useInbox(() => paused);
  const ROWS = 5;
  let filterInput = $state<HTMLInputElement>();
  let briefingBtn = $state<HTMLButtonElement>();
  let timelineBtn = $state<HTMLButtonElement>();
  const briefingOpen = $derived(!!today.expanded.briefing);
  const timelineOpen = $derived(!!today.expanded.timeline);
  let filtering = $state(false);
  function toggleBriefing() {
    today.expanded.briefing = !today.expanded.briefing;
  }
  function closeBriefing() {
    today.expanded.briefing = false;
    void tick().then(() => briefingBtn?.focus({ preventScroll: true }));
  }
  function toggleTimeline() {
    today.expanded.timeline = !today.expanded.timeline;
  }
  function closeTimeline() {
    today.expanded.timeline = false;
    void tick().then(() => timelineBtn?.focus({ preventScroll: true }));
  }
  const total = $derived(inbox.personal.length + inbox.others.length + today.running.length);
  const showActivity = $derived(auth.can('agents', 'view') && (!!ws.activeSessions.length || !!ws.activeWorkflowRuns.length));
  const showTickets = $derived(!!inbox.tickets.groups.size || inbox.grouped);
  const showFilter = $derived(total > ROWS || today.workQuery.length > 0 || filtering);
  const hasQuery = $derived(today.workQuery.trim().length > 0);
  const needs = $derived(filterWork(inbox.personal, today.workQuery));
  const others = $derived(filterWork(inbox.others, today.workQuery));
  const working = $derived(filterWork(today.running, today.workQuery));
  const matching = $derived(needs.length + others.length + working.length);

  $effect(() => {
    if (router.parts[0] !== 'home' || router.parts[1] !== 'needs') return;
    today.workQuery = '';
    today.expanded.needs = true;
    router.replace('home');
  });
  function clearFilter() {
    filterInput?.focus();
    today.workQuery = '';
  }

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
  // Phone Home has no mounted notification bell to prime the inbox.
  $effect(() => {
    if (!paused && auth.me?.id && ws.listSettled) untrack(() => void notifications.ensureLoaded());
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

  const name = $derived(auth.me ? auth.me.display_name || auth.me.username : '');
  const greeting = $derived.by(() => {
    void now();
    const h = new Date().getHours();
    return h < 5 ? 'Good evening' : h < 12 ? 'Good morning' : h < 18 ? 'Good afternoon' : 'Good evening';
  });
  const dateLine = $derived.by(() => {
    void now();
    return formatDate(Date.now(), { weekday: 'long', day: 'numeric', month: 'long' });
  });
  const incomplete = $derived(today.failed || notifications.error || ws.sessionsError || inbox.error || today.historyFailed);
  const ready = $derived(today.loaded && today.approvalsReady && today.designsReady && today.scheduledReady &&
    notifications.loaded && !ws.sessionsLoading && ws.listSettled && !inbox.pending && !today.verifying);
  const summary = $derived.by(() => {
    const parts: string[] = [];
    if (inbox.personal.length) parts.push(`${inbox.personal.length} ${inbox.personal.length === 1 ? 'needs' : 'need'} you`);
    if (inbox.others.length) parts.push(`${inbox.others.length} waiting on others`);
    if (today.running.length) parts.push(`${today.running.length} working`);
    const updates = notifications.workCount?.();
    if (updates) parts.push(plural(updates, 'work update'));
    if (today.unconfirmed) parts.push(plural(today.unconfirmed, 'receipt') + ' to check');
    // Never claim "All quiet" before every source answered cleanly.
    if (incomplete) {
      return parts.length ? `${parts.join(' · ')} · some sources unavailable` : 'Some sources unavailable';
    }
    if (parts.length) return parts.join(' · ');
    return ready ? 'All quiet' : 'Checking sources…';
  });

  interface Section {
    id: string;
    title: string;
    rows: TodayRow[];
    /** Shown even when empty (with this line); else only with rows. */
    empty?: string;
    /** Whether the data backing this section has answered cleanly. */
    ready: boolean;
  }
  const sections: Section[] = $derived(
    [
      {
        id: 'needs',
        title: 'Needs you',
        rows: needs,
        empty: incomplete ? 'Some sources are unavailable. The inbox may be incomplete.' : hasQuery ? 'No matching requests.' : 'Nothing needs you right now.',
        ready: !!incomplete || ready,
      },
      { id: 'others', title: 'Waiting on others', rows: others, ready: true },
      { id: 'resolved', title: 'Recently decided', rows: inbox.resolved, ready: true },
      ...(inbox.grouped && inbox.tickets.groups.size ? [
        ...Array.from(inbox.tickets.groups, ([key, rows], i) => ({ id: 'ticket-' + i, title: key, rows, ready: true })),
        { id: 'running', title: 'Other work', rows: inbox.tickets.other, ready: true },
      ] : [{ id: 'running', title: 'Working', rows: working, empty: ws.sessionsError ? 'Couldn’t check running sessions.' : hasQuery ? 'No matching work.' : 'Nothing is working right now.', ready: !ws.sessionsLoading }]),
      { id: 'next', title: 'Up next', rows: today.upNext, ready: today.scheduledReady },
    ].filter((s) => s.empty || s.rows.length > 0),
  );
  // Anchor by entity, never by index. Restore the element's screen position
  // after keyed updates above it, without shifting focus or reviving stale data.
  let area = $state<HTMLElement>();
  let heldSpace = $state(0);
  $effect(() => {
    void inbox.selected;
    heldSpace = 0;
  });
  $effect.pre(() => {
    void sections;
    const row = area?.querySelector<HTMLElement>('[data-picked="true"]');
    if (!row || !inbox.selected || paused) return;
    const top = row.getBoundingClientRect().top;
    if (top < 0 || top >= window.innerHeight) return;
    void tick().then(() => {
      if (!row.isConnected || row.dataset.picked !== 'true') return;
      let parent = row.parentElement;
      while (parent && !/auto|scroll/.test(getComputedStyle(parent).overflowY)) parent = parent.parentElement;
      if (!parent) return;
      const shift = row.getBoundingClientRect().top - top;
      // At the start of the list, scrollTop clamps to zero. Preserve just
      // the remaining space above the selection until it moves or clears.
      const release = Math.min(heldSpace, Math.max(0, shift));
      const target = parent.scrollTop + shift - release;
      parent.scrollTop = Math.max(0, target);
      heldSpace = heldSpace - release + Math.max(0, -target);
    });
  });
  const failedCopy = $derived(
    today.failedSources.length > 0
      ? `Couldn’t load ${today.failedSources.join(', ')}.`
      : 'One or more sources didn’t answer.',
  );
</script>

<section bind:this={area} class="today read-col" aria-label="Today">
  <div class="greet">
    <div class="greet-row">
      <h2 class="hello">{greeting}{name ? `, ${name}` : ''}</h2>
      <div class="greet-tools">
        <button
          bind:this={briefingBtn}
          type="button"
          class="btn small ghost"
          data-testid="home-briefing-toggle"
          aria-expanded={briefingOpen}
          onclick={toggleBriefing}
        >
          <Icon name="calendar" size={12} />
          Morning briefing
        </button>
        <button
          bind:this={timelineBtn}
          type="button"
          class="btn small ghost"
          data-testid="home-timeline-toggle"
          aria-expanded={timelineOpen}
          onclick={toggleTimeline}
        >
          <Icon name="clock" size={12} />
          Work timeline
        </button>
      </div>
    </div>
    <p class="line">{dateLine}{summary ? ` · ${summary}` : ''}</p>
    {#if inbox.error}
      <LoadState what="proposed edits" variant="compact" error="Couldn’t load proposed edits." empty onretry={() => inbox.retry()} />
    {/if}
    {#if ws.sessionsError}
      <LoadState what="sessions" variant="compact" error={ws.sessionsError} empty onretry={() => void ws.refreshSessions()} />
    {/if}
    {#if today.historyFailed}
      <LoadState what="recent decisions" variant="compact" error="Couldn’t check the latest decisions." empty onretry={() => void today.resume()} />
    {/if}
    {#if today.failed}
      <!-- A source failed: say so via LoadState instead of letting an empty
           section read as "nothing here". Retry re-polls every source. -->
      <div class="today-err">
        <LoadState what="some Today items" variant="compact" error={failedCopy} empty={false} onretry={() => today.refresh()} />
      </div>
    {/if}
  </div>

  {#if briefingOpen}
    {#if briefing.component}
      <briefing.component onclose={closeBriefing} />
    {:else if briefing.error}
      <LoadState what="morning briefing" variant="compact" error={briefing.error} empty={false} onretry={() => briefing.retry()} />
    {:else}
      <LoadState what="morning briefing" variant="compact" loading empty />
    {/if}
  {/if}

  {#if timelineOpen}
    {#if timeline.component}
      <timeline.component onclose={closeTimeline} />
    {:else if timeline.error}
      <LoadState what="work timeline" variant="compact" error={timeline.error} empty={false} onretry={() => timeline.retry()} />
    {:else}
      <LoadState what="work timeline" variant="compact" loading empty />
    {/if}
  {/if}

  {#if !barStore.mounted}
    <button type="button" class="ask" data-testid="home-ask" onclick={() => ui.openPalette('english')}>
      <Icon name="sparkle" size={16} />
      <span>Ask anything, or run a command</span>
    </button>
  {/if}

  <span class="sr-only" role="status">{hasQuery ? `${matching} of ${total} matching requests and work items` : ''}</span>
  {#if showFilter || showActivity || showTickets}
    <div class="work-filter">
      {#if showFilter}
        <input type="search" class="input" dir="auto" aria-label="Filter Needs you and Working"
          placeholder="Filter by project, agent or task" bind:this={filterInput} bind:value={today.workQuery}
          onfocus={() => filtering = true} onblur={() => filtering = false} />
        {#if today.workQuery}
          <span dir="auto">{matching} of {total}</span>
          <button type="button" class="btn small" onclick={clearFilter}>Clear</button>
        {/if}
      {/if}
      {#if showActivity}
        <button class="btn small" aria-expanded={!!today.expanded.activity}
          onclick={() => today.expanded.activity = !today.expanded.activity}>Check session activity</button>
      {/if}
      {#if showTickets}
        <button class="btn small" aria-pressed={inbox.grouped} onclick={() => inbox.toggle()}>Group by ticket</button>
      {/if}
    </div>
  {/if}
  {#if showActivity && today.expanded.activity}
    {#if activity.component}<activity.component {paused} />
    {:else}<LoadState what="session activity" variant="compact" loading={!activity.error} error={activity.error} empty onretry={() => activity.retry()} />{/if}
  {/if}
  {#if inbox.edit}
    {#if proposed.component}
      <proposed.component edit={inbox.edit} onclose={() => inbox.close()} />
    {:else}
      <LoadState what="proposed edit" variant="compact" error={proposed.error} loading={!proposed.error} empty onretry={() => proposed.retry()} />
    {/if}
  {/if}
  {#each sections as sec (sec.id)}
    <section class="sec" data-card={sec.id} aria-labelledby="today-{sec.id}">
      <h3 class="sec-title" id="today-{sec.id}">
        {sec.title}
        {#if sec.rows.length}<span class="sec-count">{sec.rows.length}</span>{/if}
      </h3>
      {#if sec.rows.length === 0}
        {#if sec.ready}<p class="sec-empty">{sec.empty}</p>{:else}<LoadState what={sec.title.toLowerCase()} variant="compact" loading empty />{/if}
      {:else}
        <div class="sec-card">
          {#each sec.rows.slice(0, today.expanded[sec.id] ? undefined : ROWS) as r (r.id)}
            {@const post = r.approval && isSlackPost(r.approval) ? r.approval : null}
            {@const review = post ? () => router.go(`mcp/home/${encodeURIComponent(post.id)}`) : null}
            {@const expiry = deadlineText(r)}
            <div class="sec-row" class:has-actions={!!r.approval} data-picked={inbox.selected === r.id}
              style:margin-block-start={heldSpace && inbox.selected === r.id ? heldSpace + 'px' : null}
              onfocusin={() => inbox.select(r.id)}>
              {#if expiry || r.workers}
                <div class="priority" class:urgent={!!r.workers || expiry?.urgent}>
                  {#if r.workers}<strong>{plural(r.workers, 'worker')} waiting</strong>{/if}
                  {#if expiry}<span>{expiry.text}</span>{/if}
                </div>
              {/if}
              <InboxRow
                selected={inbox.selected === r.id}
                title={r.title}
                project={r.project ?? null}
                word={r.word ?? null}
                tone={wordTone(r.word)}
                time={r.at ? rel(r.at) : ''}
                tip={r.title}
                strong={sec.id === 'needs'}
                onPage
                testid="home-row-{r.id}"
                state={sec.id}
                onclick={(event) => {
                  inbox.select(r.id);
                  if (!event.shiftKey && !(today.verifying && r.approval)) (review ?? r.open)();
                }}
              >
                {#snippet context()}
                  {#if !r.project && r.kind}<span class="sec-kind ellipsis">{r.kind}</span>{/if}
                {/snippet}
                {#snippet line3()}
                  <span class="sec-detail ellipsis" title={r.detail}>{r.detail}</span>
                {/snippet}
              </InboxRow>
              {#if r.approval}
                {#if actions.component}
                  <actions.component approval={r.approval} {review} />
                {:else if actions.error}
                  <LoadState variant="compact" what="approval actions" error={actions.error} onretry={() => actions.retry()} />
                {:else}
                  <button class="btn small" disabled>Loading actions…</button>
                {/if}
              {/if}
            </div>
          {/each}
          {#if sec.rows.length > ROWS}
            <button type="button" class="sec-more" aria-expanded={!!today.expanded[sec.id]} onclick={() => (today.expanded[sec.id] = !today.expanded[sec.id])}>
              {today.expanded[sec.id] ? 'Show less' : `${sec.rows.length - ROWS} more`}
            </button>
          {/if}
        </div>
      {/if}
    </section>
  {/each}
  {#if recent.component}
    <recent.component />
  {:else if recent.error}
    <LoadState what="recent work" variant="compact" error={recent.error} onretry={() => recent.retry()} />
  {/if}
</section>

<style>
  .priority { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); padding: var(--sp-3) var(--sp-5) 0; color: var(--text-dim); font-size: var(--fs-s); }
  .priority.urgent { color: var(--warning); }
  .work-filter {
    display: flex;
    gap: var(--sp-3);
    align-items: center;
    flex-wrap: wrap;
    color: var(--text);
    font-size: var(--fs-s);
  }
  .work-filter input { flex: 1 1 180px; min-inline-size: 0; }
  @media (max-width: 640px) {
    .work-filter input { flex-basis: 100%; }
    .work-filter input, .work-filter button { min-block-size: var(--hit-min); }
  }
  .today {
    display: flex;
    flex-direction: column;
    gap: var(--sp-8);
  }
  .greet-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .greet-tools {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .hello {
    margin: 0;
    font-size: var(--fs-2xl);
    font-weight: 600;
    letter-spacing: -0.01em;
    color: var(--text);
  }
  .line {
    margin: var(--sp-2) 0 0;
    font-size: var(--fs-l);
    color: var(--text);
  }
  .today-err {
    margin-block-start: var(--sp-4);
  }
  /* The phone / tablet composer: the same "Ask" entry the desktop bar is. */
  .ask {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    inline-size: 100%;
    min-block-size: 52px;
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
  .ask :global(svg) {
    color: var(--accent-text);
  }
  .sec {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .sec-title {
    overflow-wrap: anywhere;
    display: flex;
    align-items: baseline;
    gap: var(--sp-4);
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .sec-count {
    font-weight: 500;
    font-variant-numeric: tabular-nums;
  }
  .sec-empty {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .sec-card {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--shadow-card);
  }
  .sec-row {
    display: flex;
    flex-direction: column;
  }
  .sec-row + .sec-row.has-actions { border-block-start: 1px solid var(--border); }
  .sec-row.has-actions {
    padding-block-end: var(--sp-3);
  }
  .sec-kind,
  .sec-detail {
    min-width: 0;
  }
  .sec-more {
    align-self: flex-start;
    margin: var(--sp-2) var(--sp-5) var(--sp-3);
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  @media (pointer: coarse) {
    .sec-more {
      min-block-size: var(--hit-min);
    }
  }
</style>
