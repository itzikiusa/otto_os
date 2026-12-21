<script lang="ts">
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  // CloudWatch Logs: log groups (server-side prefix search, paged) on the left;
  // on the right either the Events view — stream picker, time-range presets,
  // filter pattern, a windowed event table with a JSON-aware detail pane and a
  // live tail (poll every 2 s while events keep arriving, backing off to 10 s
  // when idle, only while visible; forward from the newest timestamp seen,
  // deduped by event id, ring buffer of 5 000) — or Logs Insights: a query over
  // one or more groups, polled on a 1,1,2,2,3,5 s backoff until done, rendered with
  // the DB Explorer ResultsGrid; saved queries live in localStorage per account.
  // Deep link: `#/aws/<id>/logs/<group>/<region>` (a trailing `/` on the group
  // means "prefix": the list is filtered and the first match selected).
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import { router } from '../../lib/router.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import { pollWhileVisible, type Poller } from '../../lib/poll';
  import { adaptiveCadence, statusPollMs } from '../../lib/pollBackoff';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { exportCsv } from '../../lib/components/exporters';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ContextPacketDialog from '../../lib/components/ContextPacketDialog.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import { ws } from '../../lib/stores/workspace.svelte'; import LazyMount from '../../lib/components/LazyMount.svelte'; import { lazyComponent } from '../../lib/lazy-component.svelte';
  const ResultsGridLazy = lazyComponent(() => import('../database/ResultsGrid.svelte'));
  import ViewToolbar from './ViewToolbar.svelte';
  import LogStreamPicker from './LogStreamPicker.svelte';
  import { AWS_INT_FMT, awsErrorText, fmtBytes, fmtLogTimestamp, formatLogMessage, logsRoute } from './util';
  import { awsLoadText } from './loadText';
  import { buildAwsInsightsPacket, buildAwsLogEventPacket } from './agentContext';
  import { readSavedQueries, writeSavedQueries, type SavedInsightsQuery as SavedQuery } from './logsSaved';
  import { LogsTailCursor } from './logsTail';
  import type { AwsAccount, AwsLogEvent, AwsLogGroup, AwsLogsInsightsResults } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  const RING = 5000;
  const TAIL_MIN_MS = 2000;
  const TAIL_MAX_MS = 10_000;
  const RANGES: { id: string; label: string; ms: number }[] = [
    { id: '5m', label: '5m', ms: 5 * 60_000 }, { id: '15m', label: '15m', ms: 15 * 60_000 }, { id: '1h', label: '1h', ms: 3600_000 },
    { id: '3h', label: '3h', ms: 3 * 3600_000 }, { id: '24h', label: '24h', ms: 24 * 3600_000 }, { id: '7d', label: '7d', ms: 7 * 24 * 3600_000 },
  ];
  let agentPacket = $state<unknown>(null);

  // Deep link (read once — the view is remounted per account+service).
  // svelte-ignore state_referenced_locally
  const linkGroup = router.parts[3] ?? '';
  // svelte-ignore state_referenced_locally
  const linkRegion = router.parts[4] ?? '';
  const linkIsPrefix = linkGroup.endsWith('/');

  // svelte-ignore state_referenced_locally
  let region = $state(linkRegion || account.region);
  let tab = $state<'events' | 'insights'>('events');
  const VIEW_TABS: TabItem<'events' | 'insights'>[] = [
    { id: 'events', label: 'Events' },
    { id: 'insights', label: 'Insights' },
  ];

  // ── groups ──
  let groupPrefix = $state(linkIsPrefix ? linkGroup : '');
  let groups = $state.raw<AwsLogGroup[] | null>(null);
  let groupsToken = $state<string | null>(null);
  let groupsLoading = $state(false);
  let groupsError = $state('');
  let selected = $state<string>(linkIsPrefix ? '' : linkGroup);
  let phoneOpen = $state(!!linkGroup && !linkIsPrefix);
  let groupSeq = 0;

  async function loadGroups(more = false): Promise<void> {
    const seq = ++groupSeq;
    if (!more) { groups = null; groupsToken = null; groupsError = ''; }
    groupsLoading = true;
    try {
      const r = await awsApi.logGroups(account.id, groupPrefix.trim(), more ? groupsToken : null, region);
      if (seq !== groupSeq) return;
      groups = more ? [...(groups ?? []), ...r.groups] : r.groups;
      groupsToken = r.next_token ?? null;
      groupsError = '';
      // Open on a group, never an empty "pick one" pane: the deep-linked prefix's
      // first match, else the last one viewed, else the first.
      if (!selected && groups.length) {
        selected = linkIsPrefix ? groups[0].name : (initialSelection('aws.logs', groups, (g) => g.name) ?? groups[0].name);
      }
    } catch (e) {
      if (seq !== groupSeq) return;
      groupsError = awsLoadText(e);
    } finally {
      if (seq === groupSeq) groupsLoading = false;
    }
  }

  // A page token belongs to one prefix and region. Retire the old list
  // immediately, even while debouncing the next search.
  let lastRegion: string | null = null;
  $effect(() => {
    const r = region;
    void groupPrefix;
    const typing = lastRegion === r;
    if (!typing) {
      if (lastRegion !== null) {
        selected = stream = '';
        insightGroups = [];
        eventsAbort?.abort();
        resetEvents();
        eventsError = '';
      }
      lastRegion = r;
      untrack(() => { void aws.loadRegions(); void loadGroups(); });
      return;
    }
    groupSeq++;
    groups = groupsToken = null;
    groupsError = '';
    groupsLoading = true;
    const timer = setTimeout(() => void loadGroups(), 400);
    return () => clearTimeout(timer);
  });

  function pickGroup(name: string): void {
    phoneOpen = true;
    if (selected === name) return;
    selected = name;
    rememberSelection('aws.logs', name);
    router.replace(logsRoute(account.id, name, region));
  }

  let stream = $state(''); // '' = all streams

  // ── events ──
  let rangeId = $state('15m');
  let pattern = $state('');
  let appliedPattern = $state('');
  // Raw: replaced wholesale (pushEvents), never mutated — a deep proxy over a
  // 5000-row ring re-wrapped every row on each 2 s tail append.
  let events = $state.raw<AwsLogEvent[]>([]);
  let eventsToken = $state<string | null>(null);
  // Keep the original range for continuations and retries as the preset window moves.
  let eventsStart = 0;
  let eventsLoading = $state(false);
  let eventsError = $state('');
  let tail = $state(false);
  let tailError = $state('');
  let tailFails = 0;
  let pinnedToBottom = $state(true);
  let detail = $state.raw<AwsLogEvent | null>(null);
  let eventsAbort: AbortController | null = null;
  const seen = new Set<string>();

  function rangeMs(): number {
    return RANGES.find((r) => r.id === rangeId)?.ms ?? 15 * 60_000;
  }

  function resetEvents(): void {
    events = [];
    seen.clear();
    eventsToken = null;
    detail = null;
  }

  /** Append unseen events; returns how many were new. */
  function pushEvents(list: AwsLogEvent[]): number {
    const fresh: AwsLogEvent[] = [];
    for (const e of list) if (!seen.has(e.id)) { seen.add(e.id); fresh.push(e); }
    if (!fresh.length) return 0;
    // History can arrive after a live tick. Evict by timestamp, not arrival.
    let next = [...events, ...fresh];
    if (events.length && fresh[0].timestamp < events[events.length - 1].timestamp) next.sort((a, b) => a.timestamp - b.timestamp);
    if (next.length > RING) {
      for (const e of next.slice(0, next.length - RING)) seen.delete(e.id);
      next = next.slice(next.length - RING);
    }
    events = next;
    return fresh.length;
  }

  async function loadEvents(more = false): Promise<void> {
    const g = selected;
    if (!g) return;
    eventsAbort?.abort();
    const ctl = new AbortController();
    eventsAbort = ctl;
    if (!more) {
      resetEvents();
      eventsStart = Date.now() - rangeMs();
    }
    eventsLoading = true;
    try {
      const r = await awsApi.logEvents(
        account.id,
        {
          group: g,
          streams: stream ? [stream] : undefined,
          pattern: appliedPattern,
          start: eventsStart,
          token: more ? eventsToken : null,
          max: 500,
          region,
        },
        ctl.signal,
      );
      if (ctl.signal.aborted || selected !== g) return;
      pushEvents(r.events);
      eventsToken = r.next_token ?? null;
      eventsError = '';
    } catch (e) {
      if (ctl.signal.aborted) return;
      eventsError = awsLoadText(e);
    } finally {
      if (eventsAbort === ctl) eventsLoading = false;
    }
  }

  function retryEvents(): Promise<void> { return loadEvents(!!eventsToken); }

  // Reload whenever the group / stream / range / applied pattern changes.
  $effect(() => {
    void selected;
    void stream;
    void rangeId;
    void appliedPattern;
    void region;
    if (tab !== 'events') return;
    untrack(() => void loadEvents());
  });

  function applyPattern(): void {
    appliedPattern = pattern.trim();
  }

  // Live tail: forward from the newest timestamp seen; ids dedupe the overlap.
  // Adaptive cadence: the overlap event comes back on every tick, so "got
  // data" means FRESH events after dedupe, not a non-empty response.
  // The filter (stream / pattern / region) is captured — and tracked — here, so
  // changing any of them restarts the tail (aborting the in-flight tick)
  // instead of letting an old-filter tick append after `loadEvents` reset.
  let tailPoller: Poller | null = null;
  $effect(() => {
    if (!tail || !selected || tab !== 'events') {
      untrack(() => {
        tailError = '';
        tailFails = 0;
      });
      return;
    }
    const g = selected;
    const st = stream;
    const pat = appliedPattern;
    const rg = region;
    const cadence = adaptiveCadence({ min: TAIL_MIN_MS, max: TAIL_MAX_MS });
    const initialWatermark = untrack(() => events.at(-1)?.timestamp ?? Date.now() - 60_000);
    const cursor = new LogsTailCursor(initialWatermark);
    untrack(() => {
      tailError = '';
      tailFails = 0;
    });
    tailPoller = pollWhileVisible(
      async (signal) => {
        const req = cursor.nextRequest(Date.now());
        if (!req) return;
        try {
          const r = await awsApi.logEvents(
            account.id,
            {
              group: g,
              streams: st ? [st] : undefined,
              pattern: pat,
              start: req.start,
              end: req.end,
              token: req.token,
              max: 500,
              region: rg,
            },
            signal,
          );
          if (signal.aborted) return;
          if (selected === g && stream === st && appliedPattern === pat && region === rg) {
            tailFails = 0;
            tailError = '';
            const step = cursor.recordPage(req, r.events, r.next_token);
            const fresh = pushEvents(step.fresh);
            cadence.record(fresh > 0 || step.draining);
          }
        } catch (e) {
          if (signal.aborted) return;
          if (selected === g && stream === st && appliedPattern === pat && region === rg) {
            if (cursor.isDraining && e instanceof Error && /token|expired/i.test(e.message)) {
              cursor.resetActiveWindow();
            }
            tailFails++;
            cadence.record(false);
            // Codex UX #106: surface persistent live-tail failures inline over retained events.
            if (tailFails >= 2 || isLoginRequired(e)) tailError = awsLoadText(e);
          }
        }
      },
      {
        get ms() {
          return cadence.ms;
        },
        immediate: false,
      },
    );
    return () => {
      tailPoller?.stop();
      tailPoller = null;
    };
  });

  // Windowed table + stick-to-bottom while tailing (paused when the user scrolls up).
  const tw = new TableWindow();
  const win = $derived(tw.range(events.length));
  let listEl = $state<HTMLDivElement | null>(null);
  function onEventsScroll(e: Event): void {
    tw.onscroll(e);
    const el = e.currentTarget as HTMLElement;
    pinnedToBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  }
  function jumpToBottom(): void {
    pinnedToBottom = true;
    if (listEl) listEl.scrollTop = listEl.scrollHeight;
  }
  $effect(() => {
    void win;
    tw.measure(listEl);
  });
  $effect(() => {
    void events.length;
    if (tail && pinnedToBottom && listEl) {
      const el = listEl;
      queueMicrotask(() => (el.scrollTop = el.scrollHeight));
    }
  });

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  function exportEvents(): void {
    const name = (selected || 'logs').replace(/[^A-Za-z0-9._-]+/g, '_').replace(/^_+/, '');
    exportCsv(
      events.map((e) => { const dt = new Date(e.timestamp); return { timestamp: Number.isNaN(dt.getTime()) ? String(e.timestamp ?? '') : dt.toISOString(), stream: e.stream, message: e.message }; }),
      `${name}.csv`,
    );
  }

  // ── Insights ──
  // svelte-ignore state_referenced_locally
  const SAVED_KEY = `otto.aws.logs.saved.${account.id}`;
  const DEFAULT_QUERY = 'fields @timestamp, @message, @logStream\n| sort @timestamp desc\n| limit 200';
  let saved = $state<SavedQuery[]>(readSavedQueries(SAVED_KEY));
  function writeSaved(list: SavedQuery[]): void {
    saved = list;
    writeSavedQueries(SAVED_KEY, list);
  }
  let query = $state(DEFAULT_QUERY);
  let insightGroups = $state.raw<string[]>([]); const insightGroupSet = $derived(new Set(insightGroups));
  $effect(() => {
    const g = selected;
    if (g && !untrack(() => insightGroups).includes(g)) insightGroups = [...untrack(() => insightGroups), g];
  });
  let qid = $state<string | null>(null);
  let iRunning = $state(false);
  let iStopping = $state(false);
  let iResult = $state.raw<AwsLogsInsightsResults | null>(null);
  let iError = $state('');
  let iPollFails = $state(0);
  const MAX_INSIGHTS_POLL_FAILS = 5;
  let ranQuery = $state('');
  let ranGroups: string[] = [];
  let iPoll: ReturnType<typeof setTimeout> | null = null;
  /** Region the running Insights query was started in — polls and Stop must
   *  follow it, not the picker (a switch would lose a still-billing query). */
  let iRegion = '';
  /** Status polls issued for the current query (indexes the backoff). */
  let iPollN = 0;

  function stopPolling(): void {
    if (iPoll) clearTimeout(iPoll);
    iPoll = null;
  }

  // Set on unmount: a poll already awaiting its result must not re-arm
  // (`stopPolling` only clears a timer that is pending, not one in flight).
  let disposed = false;
  let insightsSeq = 0;

  /** Close the event detail from its ✕ and return focus to the selected
   *  row: the ✕ unmounts with the pane, which otherwise dropped keyboard
   *  focus to <body> and lost the user's place in the table (WCAG 2.4.3). */
  function closeDetail(from: HTMLElement): void {
    const row = from.closest('.detail')?.parentElement?.querySelector<HTMLElement>('tr.trow.sel');
    detail = null;
    if (row?.isConnected) row.focus();
  }

  async function pollResults(id: string): Promise<void> {
    const seq = insightsSeq;
    try {
      const r = await awsApi.logsInsightsResults(account.id, id, iRegion);
      if (disposed || qid !== id || seq !== insightsSeq) return;
      iPollFails = 0;
      iError = '';
      iResult = r;
      if (r.done) {
        iRunning = false;
        if (r.status !== 'Complete') iError = `The query ended with status ${r.status}.`;
        return;
      }
    } catch (e) {
      if (disposed || qid !== id || seq !== insightsSeq) return;
      // Codex UX #105: keep qid + iRunning + Stop active on poll failures so
      // the user can still cancel or re-check a still-billing Insights query.
      const fails = ++iPollFails;
      iError = awsLoadText(e);
      if (fails < MAX_INSIGHTS_POLL_FAILS) {
        iPoll = setTimeout(
          () => void pollResults(id),
          Math.min(30_000, 2_000 * 2 ** (fails - 1)),
        );
      }
      return;
    }
    iPoll = setTimeout(() => void pollResults(id), statusPollMs(iPollN++, document.visibilityState === 'hidden'));
  }

  function resumeInsightsPoll(): void {
    if (!qid || iStopping) return;
    stopPolling();
    iPollFails = 0;
    iError = '';
    iRunning = true;
    void pollResults(qid);
  }

  async function runInsights(): Promise<void> {
    if (!insightGroups.length || !query.trim()) return;
    const seq = ++insightsSeq;
    const acctId = account.id;
    stopPolling();
    qid = null;
    iStopping = false;
    iError = '';
    iPollFails = 0;
    iResult = null;
    iRunning = true;
    ranQuery = query;
    ranGroups = [...insightGroups];
    const end = Date.now();
    const started = region;
    try {
      const r = await awsApi.logsInsightsStart(
        acctId,
        { groups: ranGroups, query, start: end - rangeMs(), end },
        started, account.target_revision,
      );
      if (disposed || seq !== insightsSeq) {
        // Left the view or superseded while starting: cancel the billing query.
        void awsApi.logsInsightsStop(acctId, r.query_id, started, account.target_revision).catch(() => {});
        return;
      }
      iRegion = started;
      qid = r.query_id;
      iPollN = 0;
      void pollResults(r.query_id);
    } catch (e) {
      if (disposed || seq !== insightsSeq) return;
      iRunning = false;
      iError = awsLoadText(e);
    }
  }

  async function stopInsights(): Promise<void> {
    const id = qid;
    if (!id) {
      // Still awaiting `logsInsightsStart`: bumping `insightsSeq` causes the
      // resolved start handler to stop the query immediately.
      insightsSeq++;
      stopPolling();
      iRunning = false;
      iStopping = false;
      return;
    }
    if (iStopping) return;
    iStopping = true;
    insightsSeq++; // A failed stop resumes with a fresh poll for the same ID.
    stopPolling();
    try {
      await awsApi.logsInsightsStop(account.id, id, iRegion, account.target_revision);
      if (disposed || qid !== id) return;
      qid = null;
      iRunning = false;
      iStopping = false;
      iError = '';
      toasts.info('Query stopped');
    } catch (e) {
      if (disposed || qid !== id) return;
      // Keep the query handle active so Stop remains available, teardown still
      // attempts cancellation, and polling can observe a terminal status.
      iStopping = false;
      iRunning = true;
      iError = awsLoadText(e);
      stopPolling();
      toastError('Couldn’t stop', e);
      void pollResults(id);
    }
  }

  async function saveQuery(): Promise<void> {
    const name = await confirmer.promptText('Name this Insights query', {
      title: 'Save query',
      confirmLabel: 'Save',
      placeholder: 'Errors by stream',
    });
    if (!name?.trim()) return;
    writeSaved([...saved.filter((s) => s.name !== name.trim()), { name: name.trim(), query }]);
    toasts.success('Query saved', name.trim());
  }
  async function deleteSaved(s: SavedQuery): Promise<void> {
    const ok = await confirmer.ask(`Delete the saved query “${s.name}”?`, { title: 'Delete saved query', confirmLabel: 'Delete', danger: true });
    if (ok) writeSaved(saved.filter((x) => x.name !== s.name));
  }

  function prepareInsightsPacket(): void {
    if (iResult?.result.rows.length) agentPacket = buildAwsInsightsPacket({ account: account.name, environment: account.environment, region: iRegion || region, groups: ranGroups, query: ranQuery || query, columns: iResult.result.columns, rows: iResult.result.rows });
  }
  function exportInsights(): void {
    const r = iResult?.result;
    if (!r) return;
    exportCsv(
      r.rows.map((row) => Object.fromEntries(r.columns.map((c, i) => [c.name, row[i]]))),
      'insights.csv',
    );
  }

  onDestroy(() => {
    disposed = true;
    insightsSeq++;
    // Leaving the view stops a still-running Insights query (it would keep
    // scanning — and billing — with nobody polling it).
    if (iRunning && qid) void awsApi.logsInsightsStop(account.id, qid, iRegion, account.target_revision).catch(() => {});
    stopPolling();
    eventsAbort?.abort();
    groupSeq++;
  });

  const groupsLogin = $derived(isLoginRequired(new Error(groupsError)));
  const eventsLogin = $derived(isLoginRequired(new Error(eventsError)));
  const iLogin = $derived(isLoginRequired(new Error(iError)));
</script>

<ViewToolbar
  title="CloudWatch Logs"
  subtitle={groups ? `${groups.length}${groupsToken ? '+' : ''} log groups` : ''}
  bind:filter={groupPrefix}
  filterPlaceholder="Log group prefix, e.g. /aws/lambda/"
  loading={groupsLoading || eventsLoading}
  onrefresh={() => (tab === 'events' && selected ? loadEvents() : loadGroups())}
>
  <label class="sel">
    <span class="lbl">Region</span>
    {#if aws.regions.length}
      <select bind:value={region} aria-label="Region">
        {#each aws.regions as r (r.code)}<option value={r.code}>{r.code}</option>{/each}
      </select>
    {:else}
      <!-- Commit on change (blur / Enter), not per keystroke: every region
           value reloads the groups. -->
      <input dir="ltr" class="mono" value={region} aria-label="Region" size={12} onchange={(e) => { const v = e.currentTarget.value.trim(); if (v) region = v; }} />
    {/if}
  </label>
  <Tabs label="Logs view" size="s" tabs={VIEW_TABS} value={tab} onchange={(id) => (tab = id)} />
</ViewToolbar>

{#snippet insightsSelection()}
  <span class="sel-count">{plural(insightGroups.length, 'group')}</span>
  <span class="sel-grow"></span>
  {#if insightGroups.length}<button class="btn small ghost" onclick={() => (insightGroups = [])}>Clear</button>{/if}
  <button class="btn small" onclick={() => (phoneOpen = true)} disabled={!insightGroups.length}>Query</button>
{/snippet}

<ListDetail
  module="aws"
  pane="logs"
  name="Log groups"
  open={phoneOpen}
  onback={() => (phoneOpen = false)}
  empty={!!groups && groups.length === 0 && !groupsToken && !groupPrefix.trim()}
  legacy={{ w: 'aws.logs.groupsW' }}
>
  {#snippet list()}
    <ListPane
      count={groups ? groups.length : null}
      selection={tab === 'insights' ? insightsSelection : undefined}
      loading={groupsLoading && !groups}
      testid="aws-log-groups"
    >
      {#if groupsError}
        <LoadState what="log groups" error={awsErrorText(groupsError)} empty={!groups?.length} variant="compact" onretry={() => void loadGroups(!!groupsToken)}>{#snippet errorActions()}{#if groupsLogin && onsignin}<button class="btn primary small" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
      {/if}
      {#if groups && groups.length === 0 && !groupsToken}
        <div class="no-match">
          No log groups start with “{groupPrefix.trim()}”. Group names are case-sensitive prefixes.
          <button class="btn ghost small" onclick={() => (groupPrefix = '')}>Clear filter</button>
        </div>
      {:else if groups}
        {#each groups as g (g.name)}
          {#if tab === 'insights'}
            <SideRow
              title={g.name}
              checked={insightGroupSet.has(g.name)}
              tip={g.name}
              onclick={() => (insightGroups = insightGroupSet.has(g.name) ? insightGroups.filter((x) => x !== g.name) : [...insightGroups, g.name])}
            />
          {:else}
            <SideRow
              title={g.name}
              meta="{g.stored_bytes != null ? fmtBytes(g.stored_bytes) : ''}{g.retention_days ? ` · ${g.retention_days}d retention` : ''}"
              selected={selected === g.name}
              tip={g.name}
              onclick={() => pickGroup(g.name)}
            />
          {/if}
        {/each}
        {#if groupsToken && !groupsError}
          <button class="btn small more" onclick={() => void loadGroups(true)} disabled={groupsLoading}>Load more</button>
        {/if}
      {/if}
    </ListPane>
  {/snippet}

  <section class="main">
    {#if tab === 'events'}
      {#if !selected}
        <!-- A group opens automatically when the list has one; this is only
             the nothing-to-read case. -->
        {#if groups && groups.length === 0 && !groupsToken}
          <EmptyState icon="file" title={`No log groups in ${region}`} body="Group names are case-sensitive prefixes. Try another region." />
        {:else}
          <EmptyState icon="file" title="No log group open" body="Log groups in this region list on the left; their events show here." />
        {/if}
      {:else}
        <div class="bar">
          <span class="gtitle mono" title={selected}>{selected}</span>
          <LogStreamPicker accountId={account.id} group={selected} {region} bind:value={stream} />
          <div class="seg" role="group" aria-label="Time range">
            {#each RANGES as r (r.id)}
              <button class:on={rangeId === r.id} aria-pressed={rangeId === r.id} onclick={() => (rangeId = r.id)}>{r.label}</button>
            {/each}
          </div>
          <form class="pat" onsubmit={(e) => { e.preventDefault(); applyPattern(); }}>
            <input dir="ltr"
              class="mono"
              bind:value={pattern}
              placeholder={'Filter pattern: ERROR, { $.level = "error" }'}
              aria-label="Filter pattern"
            />
            <button class="btn small" type="submit">Apply</button>
          </form>
          <button class="btn small" class:primary={tail} aria-pressed={tail} onclick={() => (tail = !tail)} title="Poll for new events every 2 s (backing off to 10 s while nothing arrives) while this window is visible">
            <Icon name={tail ? 'pause' : 'play'} size={12} /> {tail ? 'Tailing' : 'Live tail'}
          </button>
          {#if !pinnedToBottom && events.length > 0}
            <button type="button" class="btn small" onclick={jumpToBottom} title="Scroll to the newest events">Jump to bottom</button>
          {/if}
          <button class="icon-btn" onclick={exportEvents} disabled={!events.length} aria-label="Export events as CSV" title="Export events as CSV"><Icon name="download" size={13} /></button>
        </div>
        {#if tailError}
          <div class="tail-stale">
            <LoadState variant="compact" what="live tail" error={awsErrorText(tailError)} empty={false} onretry={() => { tailError = ''; tailFails = 0; tailPoller?.now(); }}>
              {#snippet errorActions()}{#if isLoginRequired(new Error(tailError)) && onsignin}<button class="btn primary small" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}
            </LoadState>
          </div>
        {/if}
        <div class="ev-body">
          <div class="tbl-wrap" class:windowed={tw.active(events.length)} bind:this={listEl} bind:clientHeight={tw.viewH} onscroll={onEventsScroll}>
            {#if eventsLoading && !events.length}
              <div class="pad"><Skeleton rows={8} label="events" /></div>
            {:else if eventsError && !events.length}
              <LoadState what="log events" error={awsErrorText(eventsError)} empty onretry={retryEvents}>{#snippet errorActions()}{#if eventsLogin && onsignin}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
            {:else if !events.length && eventsToken}
              <EmptyState
                icon="file"
                title="No events on this page"
                body={tail ? 'Pause live tail to search the remaining pages.' : 'More pages are available in this range.'}
                actionLabel={tail ? undefined : 'Load more'}
                onaction={() => void loadEvents(true)}
                actionKind="secondary"
              />
            {:else if !events.length}
              <EmptyState
                icon="file"
                title="No events in this range"
                body={appliedPattern ? `Nothing matched “${appliedPattern}” in the last ${rangeId}. Widen the range or change the pattern.` : `Nothing was logged in the last ${rangeId}. Widen the range or turn on Live tail.`}
              />
            {:else}
              <table class="tbl">
                <thead><tr><th class="ts">Time (UTC)</th><th class="hide-sm">Stream</th><th>Message</th></tr></thead>
                <tbody>
                  {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{win.top}px"></td></tr>{/if}
                  {#each events.slice(win.start, win.end) as e (e.id)}
                    <tr class="trow" class:sel={detail?.id === e.id} tabindex="0" onclick={() => (detail = e)} onkeydown={(k) => { if (k.target === k.currentTarget && (k.key === 'Enter' || k.key === ' ')) { k.preventDefault(); detail = e; } }}>
                      <td class="mono dim ts">{fmtLogTimestamp(e.timestamp)}</td>
                      <td class="mono dim hide-sm" title={e.stream}>{e.stream}</td>
                      <td class="mono msg" title={e.message}>{e.message}</td>
                    </tr>
                  {/each}
                  {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{win.bottom}px"></td></tr>{/if}
                </tbody>
              </table>
              {#if eventsError && !eventsLoading && !tail}
                <LoadState variant="compact" what="more log events" error={awsErrorText(eventsError)} empty={false} onretry={retryEvents} />
              {:else if eventsToken && !tail}
                <div class="more-row"><button class="btn small" onclick={() => void loadEvents(true)} disabled={eventsLoading}>Load more</button></div>
              {/if}
              {#if events.length >= RING}<p class="note">Showing the newest {AWS_INT_FMT.format(RING)} events.</p>{/if}
            {/if}
          </div>
          {#if detail}
            {@const p = formatLogMessage(detail.message)}
            <div class="detail" aria-label="Event detail">
              <div class="d-head">
                <span class="mono dim">{fmtLogTimestamp(detail.timestamp)} UTC · {region}</span>
                <span class="mono dim d-stream" title={detail.stream}>{detail.stream}</span>
                <span class="spacer"></span>
                {#if ws.current}
                  <button class="icon-btn" onclick={() => detail && (agentPacket = buildAwsLogEventPacket({ account: account.name, environment: account.environment, region, group: selected, event: detail }))} aria-label="Send event to agent" title="Send event to a running agent (scrubbed preview)"><Icon name="send" size={13} /></button>
                {/if}
                <button class="icon-btn" onclick={() => void copy(detail?.message ?? '', 'message')} aria-label="Copy message" title="Copy message"><Icon name="copy" size={13} /></button>
                <button class="icon-btn" onclick={(ev) => closeDetail(ev.currentTarget)} aria-label="Close event detail" title="Close"><Icon name="x" size={13} /></button>
              </div>
              <pre class="mono d-body" class:json={p.json}>{p.text}</pre>
            </div>
          {/if}
        </div>
      {/if}
    {:else}
      <div class="ins">
        <div class="bar">
          <span class="lbl">{insightGroups.length ? `${plural(insightGroups.length, 'group')}` : 'Tick log groups on the left'}</span>
          <div class="seg" role="group" aria-label="Time range">
            {#each RANGES as r (r.id)}
              <button class:on={rangeId === r.id} aria-pressed={rangeId === r.id} onclick={() => (rangeId = r.id)}>{r.label}</button>
            {/each}
          </div>
          <span class="spacer"></span>
          {#if saved.length}
            <select
              aria-label="Saved queries"
              value=""
              onchange={(e) => {
                const s = saved.find((x) => x.name === (e.currentTarget as HTMLSelectElement).value);
                if (s) query = s.query;
                (e.currentTarget as HTMLSelectElement).value = '';
              }}
            >
              <option value="">Saved queries…</option>
              {#each saved as s (s.name)}<option value={s.name}>{s.name}</option>{/each}
            </select>
          {/if}
          <button class="btn small" onclick={() => void saveQuery()} disabled={!query.trim()}>Save</button>
          {#if iRunning}
            {#if iPollFails >= MAX_INSIGHTS_POLL_FAILS && qid}
              <button type="button" class="btn small" onclick={resumeInsightsPoll}>Check again</button>
            {/if}
            <button class="btn small" onclick={() => void stopInsights()} disabled={iStopping} title="Stop the Insights query"><Icon name="stop" size={12} /> {iStopping ? 'Stopping…' : 'Stop'}</button>
          {:else}
            <button class="btn small primary" onclick={() => void runInsights()} disabled={!insightGroups.length || !query.trim()} title={!insightGroups.length ? 'Tick at least one log group' : 'Run the query (billed per GB scanned)'}><Icon name="play" size={12} /> Run</button>
          {/if}
          {#if ws.current}
            <button class="icon-btn" onclick={prepareInsightsPacket} disabled={!iResult?.result.rows.length} aria-label="Send Insights results to agent" title="Send Insights results to a running agent (scrubbed & capped preview)"><Icon name="send" size={13} /></button>
          {/if}
          <button class="icon-btn" onclick={exportInsights} disabled={!iResult?.result.rows.length} aria-label="Export results as CSV" title="Export results as CSV"><Icon name="download" size={13} /></button>
        </div>
        <textarea dir="ltr" class="mono q" bind:value={query} rows="4" spellcheck="false" aria-label="Logs Insights query"></textarea>
        {#if saved.length}
          <div class="saved">
            {#each saved as s (s.name)}
              <span class="sq-chip">
                <button class="chip-l" onclick={() => (query = s.query)} title={s.query}>{s.name}</button>
                <button class="chip-x" onclick={() => void deleteSaved(s)} aria-label={`Delete saved query ${s.name}`} title="Delete"><Icon name="x" size={12} /></button>
              </span>
            {/each}
          </div>
        {/if}
        <div class="ins-res">
          {#if iError && !iResult && !iRunning}
            <LoadState what="the Insights results" error={awsErrorText(iError)} empty onretry={() => (qid ? resumeInsightsPoll() : void runInsights())}>{#snippet errorActions()}{#if iLogin && onsignin}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
          {:else if iError && !iResult && iRunning}
            <LoadState variant="compact" what="Insights status" error={awsErrorText(iError)} empty={false} onretry={resumeInsightsPoll}>{#snippet errorActions()}<button class="btn small" onclick={() => void stopInsights()}><Icon name="stop" size={12} /> Stop</button>{#if iLogin && onsignin}<button class="btn primary small" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
          {:else if !iResult && !iRunning}
            <EmptyState icon="search" title="Run a Logs Insights query" body="Results over the selected groups and time range appear here. Insights bills per GB scanned." />
          {:else}
            {#if iResult}
              <p class="stats dim">
                {iResult.status}{iResult.records_matched != null ? ` · ${AWS_INT_FMT.format(Math.round(iResult.records_matched))} matched` : ''}{iResult.records_scanned != null ? ` · ${AWS_INT_FMT.format(Math.round(iResult.records_scanned))} scanned` : ''}{iResult.bytes_scanned != null ? ` · ${fmtBytes(iResult.bytes_scanned)}` : ''}{iResult.truncation_reason ? ` · ${iResult.truncation_reason}` : ''}
              </p>
            {/if}
            <LazyMount lazy={ResultsGridLazy} what="results grid" props={{ result: iResult?.result ?? null, error: iError || null, statement: ranQuery, connectionId: null, running: iRunning, oncancel: () => void stopInsights() }} />
          {/if}
        </div>
      </div>
    {/if}
  </section>
</ListDetail>
{#if agentPacket !== null && ws.current}
  <ContextPacketDialog workspaceId={ws.current.id} sessionId={ws.targetAgentId} kind="broker" payload={agentPacket} onclose={() => (agentPacket = null)} />
{/if}

<style>
  .pad {
    padding: 12px;
  }
  .tail-stale {
    padding: 4px 10px;
    border-bottom: 1px solid var(--border);
  }
  .sel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .lbl {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .sel select,
  .sel input,
  .bar select,
  .pat input {
    height: 26px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    padding: 0 4px;
    max-inline-size: 220px;
  }
  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .seg button { border: 0; background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-s); padding: 2px 8px; cursor: pointer; }
  .seg button + button { border-inline-start: 1px solid var(--border); }
  .seg button.on { background: var(--accent-soft); color: var(--accent-text); }
  .more { margin: 6px 8px 10px; }
  .no-match { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; padding: 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .sel-count { font-size: var(--fs-s); font-weight: 600; }
  .sel-grow { flex: 1; }
  .main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
  .bar { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; padding: 8px 12px; border-bottom: 1px solid var(--border); }
  .gtitle { font-size: var(--fs-s); font-weight: 600; max-inline-size: 280px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pat { display: inline-flex; gap: 4px; flex: 1; min-inline-size: 180px; }
  .pat input { flex: 1; max-inline-size: none; }
  .ev-body { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
  .tbl-wrap { flex: 1; min-height: 0; overflow: auto; }
  .tbl { width: 100%; border-collapse: collapse; font-size: var(--fs-s); table-layout: fixed; }
  .tbl th { position: sticky; top: 0; z-index: 1; background: var(--surface); text-align: start; font-weight: 600; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); padding: 4px 10px; border-bottom: 1px solid var(--border); }
  .tbl th.ts { inline-size: 190px; }
  .tbl th.hide-sm { inline-size: 200px; }
  .tbl td { padding: 4px 10px; border-bottom: 1px solid var(--border); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tw-spacer td { padding: 0; border: 0; }
  .trow { cursor: pointer; }
  .trow:hover { background: var(--hover); }
  .trow:focus-visible { background: var(--hover); outline: none; box-shadow: inset 0 0 0 2px var(--accent-text); }
  .trow.sel { background: var(--accent-soft); }
  .dim { color: var(--text-dim); }
  .more-row { display: flex; justify-content: center; padding: 8px; }
  .note { margin: 6px 12px; font-size: var(--fs-xs); color: var(--text-dim); }
  .detail { border-top: 1px solid var(--border); max-block-size: 40%; display: flex; flex-direction: column; min-height: 0; background: var(--surface); }
  .d-head { display: flex; align-items: center; gap: 8px; padding: 6px 12px; font-size: var(--fs-s); }
  .d-stream { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .d-body { margin: 0; padding: 8px 12px 12px; overflow: auto; font-size: var(--fs-s); white-space: pre-wrap; word-break: break-word; }
  .spacer { flex: 1; }
  .ins { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
  .q { margin: 8px 12px 0; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--bg); color: var(--text); font-size: var(--fs-s); padding: 6px 8px; resize: vertical; min-block-size: 70px; }
  .saved { display: flex; flex-wrap: wrap; gap: 6px; padding: 6px 12px 0; }
  .sq-chip { display: inline-flex; align-items: center; border: 1px solid var(--border); border-radius: 999px; background: var(--surface-2); overflow: hidden; }
  .sq-chip button { border: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .chip-l { padding-block: 2px; padding-inline: 8px 4px; }
  .chip-x { padding-block: 2px; padding-inline: 2px 6px; color: var(--text-dim); }
  .ins-res { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; padding-block-start: 8px; }
  .stats { margin: 0 12px 6px; font-size: var(--fs-s); }
  @media (max-width: 640px) { .hide-sm { display: none; } }
</style>
