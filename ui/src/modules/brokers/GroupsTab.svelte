<script lang="ts">
  import { announce } from '../../lib/announce.svelte'; import { getNumberFormat } from '../../lib/intlCache';
  import { plural } from '../../lib/plural'; import { keepIfSame } from '../../lib/quietRead';
  import { toastError } from '../../lib/toastError';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { api, ApiError } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { copyWithToast } from '../../lib/clipboard';
  import { followGroups, mergeCatalog } from './groupsLive';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import type { BrokerCluster, GroupDetail, GroupOffset, GroupSummary } from '../../lib/api/types';
  import type { DryRunResp, GroupCatalogResp, GroupLagDeltasResp, TopicJumpTarget } from './types';
  import ResetWarning, { resetWarning } from './ResetWarning.svelte';
  import GroupLagBadge from './GroupLagBadge.svelte'; import { nextLagPoll } from './brokerFigures';
  import {
    applyGroupLagDeltas,
    buildResetBody as makeResetBody,
    computeTopicSubtotals,
    filterGroupList,
    groupStateClass as stateClass,
    resetTargetText as formatResetTarget,
    validateResetInput,
  } from './groupsUtil';

  interface Props {
    cluster: BrokerCluster;
    onjumptopic?: (target: Omit<TopicJumpTarget, 'seq'>) => void;
  }
  let { cluster, onjumptopic }: Props = $props();

  const INT_FMT = getNumberFormat();
  const guarded = $derived(cluster.read_only || cluster.environment === 'prod');
  const lagClass = (lag: number): 'lag-high' | 'lag-warn' | '' => lag >= 1000 ? 'lag-high' : lag > 0 ? 'lag-warn' : '';

  // Raw: thousands of groups; the list is replaced wholesale per load, never mutated in place.
  let groups = $state.raw<GroupSummary[]>([]);
  let groupQuery = $state('');
  let onlyWithLag = $state(false);
  let autoRefresh = $state(false);
  let loading = $state(true);
  /** Failed loads — inline with Retry, never "No consumer groups." / a blank detail. */
  let loadError = $state<string | null>(null);
  let detailError = $state<string | null>(null);
  // Broker ACLs deny group access (probed once, cached server-side): a banner, no re-probes.
  let accessDenied = $state(false);
  let accessMsg = $state('');
  let selected = $state<string | null>(null);
  let detail = $state.raw<GroupDetail | null>(null);
  let detailLoading = $state(false);
  let detailSession = 0;
  let detailFetchSeq = 0;
  let listRequest = 0;
  let catalogGen = 0;
  let lagSeq = 0;
  let lagTimer: ReturnType<typeof setTimeout> | null = null;
  function clearLagTimer(): void {
    if (lagTimer !== null) {
      clearTimeout(lagTimer);
      lagTimer = null;
    }
  }
  // Sort offsets table by lag descending; toggle to sort by topic+partition.
  let sortByLag = $state(true);
  // Offset reset state.
  let resetting = $state(false);
  let resetMode = $state<'earliest' | 'latest' | 'offset' | 'timestamp'>('latest');
  let resetOffset = $state(0);
  let resetTs = $state('');
  let resetTopic = $state('');
  // Dry-run preview state.
  let dryRunLoading = $state(false);
  let dryRunResult = $state.raw<DryRunResp | null>(null);
  const blockedBy = $derived(resetWarning(dryRunResult, selected)); // the preview's refusal warning

  // Phone: the group list is the page until one is tapped (pushed, "‹ Groups").
  let phoneOpen = $state(false);

  $effect(() => {
    void cluster.id;
    clearLagTimer();
    detailSession++;
    detailFetchSeq++;
    selected = null;
    detail = null;
    detailLoading = false;
    dryRunResult = null;
    detailError = null;
    groupQuery = '';
    onlyWithLag = false;
    autoRefresh = false;
    catalogGen = 0;
    lagSeq = 0;
    // Another cluster's groups are not "stale data" for this one.
    groups = [];
    untrack(() => groupsTw.reset(groupsEl));
    loadError = null;
    loadGroups();
    return () => {
      clearLagTimer();
      listRequest++;
      detailSession++;
      detailFetchSeq++;
    };
  });

  // The list and the open group follow the cluster (5 s for the open group when toggled on); never interrupts reset draft/confirm.
  $effect(() => {
    void cluster.id; const gid = selected, fast = autoRefresh;
    return untrack(() => followGroups({ active: isPageActive, fast, list: () => { if (!loading && !accessDenied) return loadGroups(0, true); }, detail: () => { if (gid && detail && !detailLoading && !resetting && selected === gid) return refreshDetail(gid, true); } }));
  });

  function scheduleLagPoll(poll: number, current: () => boolean): void {
    const wait = nextLagPoll(groups, poll);
    if (wait == null) return;
    lagTimer = setTimeout(() => {
      lagTimer = null;
      if (!current()) return;
      if (typeof document !== 'undefined' && document.hidden) return;
      loadGroups(poll + 1);
    }, wait);
  }
  function loadGroups(poll = 0, quiet = false): Promise<void> | void {
    clearLagTimer();
    const request = ++listRequest;
    const clusterId = cluster.id;
    const current = () => request === listRequest && cluster.id === clusterId;
    if (poll === 0 && !quiet) loading = true;
    if (!quiet) accessDenied = false;
    if (poll > 0 && catalogGen > 0) {
      api.bg
        .get<GroupLagDeltasResp>(`/brokers/clusters/${clusterId}/groups?since=${lagSeq}&generation=${catalogGen}`)
        .then((resp) => {
          if (!current()) return;
          if (resp.resync) { loadGroups(0); return; }
          lagSeq = resp.seq;
          const updated = applyGroupLagDeltas(groups, resp);
          if (updated !== groups) groups = updated;
          if (resp.lag_pending) scheduleLagPoll(poll, current);
        })
        .catch(() => {})
        .finally(() => { if (current()) loading = false; });
      return;
    }
    return api
      .get<GroupCatalogResp>(`/brokers/clusters/${clusterId}/groups?view=catalog`)
      .then((resp) => {
        if (!current()) return;
        catalogGen = resp.generation;
        lagSeq = resp.seq;
        groups = quiet ? mergeCatalog(groups, resp.groups) : resp.groups;
        accessDenied = false;
        loadError = null;
        if (!selected && resp.groups.length > 0) open(resp.groups[0].group_id);
        scheduleLagPoll(poll, current);
      })
      .catch((e) => {
        if (!current()) return;
        if (e instanceof ApiError && e.status === 403 && /consumer-group access/i.test(e.message)) {
          accessDenied = true; accessMsg = e.message; groups = [];
        } else if (poll === 0 && !quiet) loadError = loadErrorText(e);
      })
      .finally(() => { if (current()) loading = false; });
  }

  function refreshDetail(id: string, quiet = false): Promise<void> {
    const fetchSeq = ++detailFetchSeq;
    const session = detailSession;
    const clusterId = cluster.id;
    const current = () => fetchSeq === detailFetchSeq && session === detailSession && cluster.id === clusterId && selected === id;
    if (!quiet) { detailError = null; detailLoading = true; }
    return api
      .get<GroupDetail>(`/brokers/clusters/${clusterId}/groups/${encodeURIComponent(id)}`)
      .then((d) => { if (current()) { detail = quiet ? keepIfSame(detail, d) : d; detailError = null; } })
      .catch((e) => { if (current() && !quiet) detailError = loadErrorText(e); })
      .finally(() => { if (fetchSeq === detailFetchSeq && cluster.id === clusterId) detailLoading = false; });
  }

  function open(id: string) {
    if (selected !== id) {
      detailSession++;
      dryRunResult = null;
      dryRunLoading = false;
      detail = null;
      selected = id;
      resetTopic = '';
    }
    refreshDetail(id);
  }

  const filteredGroups = $derived(filterGroupList(groups, groupQuery, onlyWithLag));
  const sortedTopicSubtotals = $derived(computeTopicSubtotals(detail?.offsets));

  const sortedOffsets = $derived.by(() => {
    if (!detail) return [] as GroupOffset[];
    const offsets = [...detail.offsets];
    if (sortByLag) offsets.sort((a, b) => b.lag - a.lag);
    return offsets;
  });

  // Max lag scales the per-row bars (a loop: `Math.max(...)` on 12k partitions blows the arg limit).
  const maxLag = $derived(sortedOffsets.reduce((m, o) => (o.lag > m ? o.lag : m), 1));

  // Window the group list, members, offsets, and dry-run tables (SC-22).
  const groupsTw = new TableWindow();
  const groupsWin = $derived(groupsTw.range(filteredGroups.length));
  let groupsEl = $state<HTMLDivElement>();
  $effect(() => {
    void groupsWin;
    void loading;
    groupsTw.measure(groupsEl, '.grow-row');
  });
  $effect(() => {
    void groupQuery;
    void onlyWithLag;
    groupsTw.reset(groupsEl);
  });
  const membersTw = new TableWindow();
  const membersWin = $derived(membersTw.range(detail?.members.length ?? 0));
  let membersEl = $state<HTMLDivElement>();
  $effect(() => {
    void membersWin;
    membersTw.measure(membersEl);
  });
  const offsetsTw = new TableWindow();
  const offsetsWin = $derived(offsetsTw.range(sortedOffsets.length));
  let offsetsEl = $state<HTMLDivElement>();
  $effect(() => {
    void offsetsWin;
    offsetsTw.measure(offsetsEl);
  });
  const dryRunTw = new TableWindow();
  const dryRunWin = $derived(dryRunTw.range(dryRunResult?.partitions.length ?? 0));
  let dryRunEl = $state<HTMLDivElement>();
  $effect(() => {
    void dryRunWin;
    dryRunTw.measure(dryRunEl);
  });
  // ⌘F over every group / offset row, not just the mounted slice.
  $effect(() =>
    groupsTw.findRows(
      () => groupsEl,
      () => filteredGroups,
      (g) => `${g.group_id}\n${g.state}\n${plural(g.members, 'member')}`,
      '.grow-row',
    ),
  );
  $effect(() =>
    offsetsTw.findRows(
      () => offsetsEl,
      () => sortedOffsets,
      (o) =>
        [o.topic, o.partition, INT_FMT.format(o.current_offset), INT_FMT.format(o.high_watermark), INT_FMT.format(o.lag)].join('\n'),
    ),
  );
  // A new group (or a re-sort) starts the tables at the top.
  $effect(() => {
    void detail?.group_id; // not every background read of the same group
    void sortByLag;
    offsetsTw.reset(offsetsEl);
    membersTw.reset(membersEl);
  });
  $effect(() => {
    void dryRunResult;
    dryRunTw.reset(dryRunEl);
  });

  // Guarded/prod clusters require a dry-run preview before resetting offsets.
  const needsPreview = $derived(
    guarded && !(dryRunResult && dryRunResult.group === selected),
  );

  // Unique topics in the current group (for the topic filter dropdown).
  const groupTopics = $derived(
    [...new Set(detail?.offsets.map((o) => o.topic) ?? [])].sort(),
  );

  const resetError = $derived(validateResetInput(resetMode, resetOffset, resetTs));

  const buildResetBody = (confirm: boolean): Record<string, unknown> =>
    makeResetBody({ mode: resetMode, offset: resetOffset, ts: resetTs, topic: resetTopic, confirm });

  async function previewReset() {
    if (!selected || resetError) return;
    const groupId = selected;
    const clusterId = cluster.id;
    const session = detailSession;
    const body = buildResetBody(false);
    const current = () => session === detailSession && groupId === selected && clusterId === cluster.id && JSON.stringify(body) === JSON.stringify(buildResetBody(false));
    dryRunLoading = true;
    dryRunResult = null;
    try {
      const preview = await api.post<DryRunResp>(
        `/brokers/clusters/${clusterId}/groups/${encodeURIComponent(groupId)}/reset?dry_run=true`,
        body,
      );
      if (current()) dryRunResult = preview;
    } catch (e) {
      if (current()) toastError("Couldn’t preview the reset", e);
    } finally {
      if (session === detailSession) dryRunLoading = false;
    }
  }

  async function applyReset() {
    if (!selected || resetError) return;
    // The preview STAYS visible while the user types the confirm — its
    // partition count and lag delta are what the confirm summarises.
    await resetOffsets();
  }

  const resetTargetText = (): string => formatResetTarget(resetMode, resetOffset, resetTs);

  async function resetOffsets() {
    if (!selected || resetError) return;
    const groupId = selected;
    const clusterId = cluster.id;
    const session = detailSession;
    const body = buildResetBody(guarded);
    const current = () => cluster.id === clusterId && selected === groupId && detailSession === session;
    // Where (cluster · env · group · topic scope) and what (mode/target + the
    // dry-run's partition count and lag change, when previewed), then the
    // typed group name — consumers resume from the new offsets.
    const preview = dryRunResult && dryRunResult.group === groupId ? dryRunResult : null;
    const ok = await confirmProd({
      env: cluster.environment,
      verb: 'Reset offsets',
      title: `Reset offsets for "${groupId}"`,
      where: `Consumer group ${groupId} · ${resetTopic ? `topic ${resetTopic}` : 'all topics'} · cluster ${cluster.name}`,
      what: [
        `Reset ${resetTargetText()}`,
        preview
          ? `${plural(preview.partitions.length, 'partition')} · lag ${INT_FMT.format(preview.total_lag_before)} → ${INT_FMT.format(preview.total_lag_after)}`
          : 'Not previewed — use Preview to see the per-partition change first.',
      ].join(' · '),
      typed: groupId,
      danger: true,
    });
    if (!ok || !current()) return;

    resetting = true;
    detailFetchSeq++;
    try {
      const updated = await api.post<GroupDetail>(
        `/brokers/clusters/${clusterId}/groups/${encodeURIComponent(groupId)}/reset`,
        body,
      );
      if (current()) detail = updated;
      toasts.success(`Offsets reset for "${groupId}"`);
    } catch (e) {
      toastError("Couldn’t reset offsets", e);
    } finally {
      resetting = false;
    }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (resetError) announce(resetError, { assertive: true }); });
</script>

<div class="groups-container">
<ListDetail
  module="brokers"
  pane="groups"
  name="Groups"
  open={phoneOpen && !!selected}
  onback={() => (phoneOpen = false)}
  empty={!loading && !loadError && groups.length === 0}
  legacy={{ w: 'brokers.groupsListW' }}
>
  {#snippet list()}
    <ListPane
      count={filteredGroups.length}
      menu={() => [{ label: 'Refresh', icon: 'refresh', action: () => loadGroups() }]}
      loading={loading && groups.length === 0}
      error={groups.length === 0 ? loadError : null}
      onretry={() => loadGroups()}
      testid="brokers-groups-list"
    >
      {#if groups.length > 0 && loadError}
        <div class="group-stale-err">
          <LoadState
            variant="compact"
            what="consumer groups"
            error={loadError}
            empty={false}
            onretry={() => loadGroups()}
          />
        </div>
      {/if}
      {#if groups.length > 0}
        <div class="group-filters">
          <input
            dir="ltr"
            type="search"
            class="group-search"
            bind:value={groupQuery}
            placeholder="Filter groups…"
            aria-label="Filter consumer groups"
          />
          <button
            type="button"
            class="lag-pill"
            class:active={onlyWithLag}
            aria-pressed={onlyWithLag}
            onclick={() => (onlyWithLag = !onlyWithLag)}
            title="Show only consumer groups with lag > 0"
          >
            With lag
          </button>
        </div>
      {/if}
      <div
        class="list"
        class:windowed={groupsTw.active(filteredGroups.length)}
        bind:this={groupsEl}
        bind:clientHeight={groupsTw.viewH}
        onscroll={groupsTw.onscroll}
      >
        {#if filteredGroups.length === 0 && (groupQuery.trim() || onlyWithLag)}
          <p class="muted small pad">No matching groups.</p>
        {:else}
          {#if groupsWin.top}<div class="tw-spacer" aria-hidden="true" style="height:{groupsWin.top}px"></div>{/if}
          {#each filteredGroups.slice(groupsWin.start, groupsWin.end) as g (g.group_id)}
            {@const sel = selected === g.group_id}
            <div class="side-row two-line" class:selected={sel}>
              <button
                type="button"
                class="side-row-main grow-row"
                data-side-row
                aria-current={sel ? 'true' : undefined}
                onclick={() => {
                  open(g.group_id);
                  phoneOpen = true;
                }}
              >
                <span class="side-row-text">
                  <span class="side-row-title gid" title={g.group_id}>{g.group_id}</span>
                  <span class="side-row-meta badges">
                    <span class="state {stateClass(g.state)}">{g.state}</span>
                    <span>{plural(g.members, 'member')}</span>
                    <GroupLagBadge group={g} />
                  </span>
                </span>
              </button>
            </div>
          {/each}
          {#if groupsWin.bottom}<div class="tw-spacer" aria-hidden="true" style="height:{groupsWin.bottom}px"></div>{/if}
        {/if}
      </div>
    </ListPane>
  {/snippet}

  <div class="detail">
    {#if (detailLoading || detailError) && !detail && selected}
      {@const gid = selected}
      <LoadState what="this group" loading={detailLoading} error={detailError} empty onretry={() => open(gid)} />
    {:else if detail}
      {#if detailError && selected}
        {@const gid = selected}
        <LoadState what="this group" error={detailError} empty={false} onretry={() => open(gid)} />
      {/if}
      <header>
        <span class="gid big">{detail.group_id}</span>
        <button
          type="button"
          class="icon-btn"
          onclick={() => detail && void copyWithToast(detail.group_id, 'group ID')}
          aria-label="Copy group ID"
          title="Copy group ID"
        >
          <Icon name="copy" size={13} />
        </button>
        <span class="state {stateClass(detail.state)}">{detail.state}</span>
        <span class="lag-total {lagClass(detail.total_lag)}">
          total lag {INT_FMT.format(detail.total_lag)}
        </span>
        <label class="auto-poll" class:on={autoRefresh} title="Auto-refresh group lag every 5 seconds">
          <input type="checkbox" bind:checked={autoRefresh} /> 5s auto
        </label>
        {#if selected}
          {@const gid = selected}
          <button
            type="button"
            class="icon-btn"
            onclick={() => refreshDetail(gid)}
            disabled={detailLoading}
            aria-label="Refresh lag"
            title="Refresh lag"
          >
            <Icon name="refresh" size={13} />
          </button>
        {/if}
      </header>

      {#if detail.members.length > 0}
        <h5>Members ({detail.members.length})</h5>
        <div
          class="sub-wrap"
          class:windowed={membersTw.active(detail.members.length)}
          bind:this={membersEl}
          bind:clientHeight={membersTw.viewH}
          onscroll={membersTw.onscroll}
        >
        <table>
          <thead><tr><th>Member</th><th>Client</th><th>Host</th><th>Assignments</th></tr></thead>
          <tbody>
            {#if membersWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style="height:{membersWin.top}px"></td></tr>{/if}
            {#each detail.members.slice(membersWin.start, membersWin.end) as m (m.member_id)}
              <tr>
                <td class="mono small">{m.member_id}</td>
                <td>{m.client_id}</td>
                <td class="muted">{m.host}</td>
                <td class="muted small">{m.assignments.length} partitions</td>
              </tr>
            {/each}
            {#if membersWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style="height:{membersWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
        </div>
      {/if}

      <div class="offsets-header">
        <h5>Committed offsets &amp; lag</h5>
        <label class="sort-toggle">
          <input type="checkbox" bind:checked={sortByLag} />
          Sort by lag
        </label>
      </div>
      <div
        class="offsets-wrap"
        class:windowed={offsetsTw.active(sortedOffsets.length)}
        bind:this={offsetsEl}
        bind:clientHeight={offsetsTw.viewH}
        onscroll={offsetsTw.onscroll}
      >
      <table>
        <thead>
          <tr>
            <th>Topic</th><th>P</th><th>Current</th><th>End</th>
            <th class="lag-col">Lag</th><th class="bar-col"></th>
          </tr>
        </thead>
        <tbody>
          {#if offsetsWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style="height:{offsetsWin.top}px"></td></tr>{/if}
          {#each sortedOffsets.slice(offsetsWin.start, offsetsWin.end) as o (o.topic + '-' + o.partition)}
            {@const tier = lagClass(o.lag)}
            <tr>
              <td class="mono">
                {#if onjumptopic}
                  <button
                    type="button"
                    class="jump-link mono"
                    onclick={() => onjumptopic({ topic: o.topic, partition: o.partition, offset: Math.max(0, o.current_offset) })}
                    title="Peek {o.topic} P{o.partition} at offset {o.current_offset}"
                  >{o.topic}</button>
                {:else}
                  {o.topic}
                {/if}
              </td>
              <td>{o.partition}</td>
              <td class="muted">
                {#if onjumptopic}
                  <button
                    type="button"
                    class="jump-link muted"
                    onclick={() => onjumptopic({ topic: o.topic, partition: o.partition, offset: Math.max(0, o.current_offset) })}
                    title="Peek {o.topic} P{o.partition} at offset {o.current_offset}"
                  >{INT_FMT.format(o.current_offset)}</button>
                {:else}
                  {INT_FMT.format(o.current_offset)}
                {/if}
              </td>
              <td class="muted">{INT_FMT.format(o.high_watermark)}</td>
              <td class={tier}>{INT_FMT.format(o.lag)}</td>
              <td class="bar-col">
                {#if o.lag > 0}
                  <div class="lag-bar {tier}">
                    <div class="lag-fill {tier}" style="width: {Math.round((o.lag / maxLag) * 100)}%"></div>
                  </div>
                {/if}
              </td>
            </tr>
          {/each}
          {#if offsetsWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style="height:{offsetsWin.bottom}px"></td></tr>{/if}
        </tbody>
      </table>
      </div>
      {#if sortedTopicSubtotals.length > 1}
        <h5>Per-topic totals</h5>
        <table>
          <thead><tr><th>Topic</th><th>Total lag</th></tr></thead>
          <tbody>
            {#each sortedTopicSubtotals as [t, lag] (t)}
              <tr>
                <td class="mono">{t}</td>
                <td class={lagClass(lag)}>{INT_FMT.format(lag)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
      {#if detail.offsets.length === 0}
        <p class="muted pad">No committed offsets.</p>
      {/if}

      <!-- Offset reset panel (Editor only; dry-run preview then typed confirm) -->
      <h5>Reset offsets</h5>
      <div class="reset-bar">
        <select bind:value={resetMode} aria-label="Reset to" title="Reset to" onchange={() => (dryRunResult = null)}>
          <option value="earliest">Earliest</option>
          <option value="latest">Latest</option>
          <option value="offset">Specific offset</option>
          <option value="timestamp">From timestamp</option>
        </select>
        {#if resetMode === 'offset'}
          <input type="number" class="sm-input" bind:value={resetOffset} placeholder="offset"
            aria-label="Target offset" oninput={() => (dryRunResult = null)} />
        {/if}
        {#if resetMode === 'timestamp'}
          <input type="datetime-local" class="sm-input wide" bind:value={resetTs}
            aria-label="Target time" oninput={() => (dryRunResult = null)} />
        {/if}
        {#if groupTopics.length > 1}
          <select bind:value={resetTopic} title="Scope to one topic (blank = all)"
            aria-label="Topic scope" onchange={() => (dryRunResult = null)}>
            <option value="">All topics</option>
            {#each groupTopics as t (t)}<option value={t}>{t}</option>{/each}
          </select>
        {/if}
        <button
          type="button"
          class="btn small"
          onclick={previewReset}
          disabled={dryRunLoading || resetting || !!resetError}
          title="Preview what this reset would do without committing"
        >
          {dryRunLoading ? 'Previewing…' : 'Preview'}
        </button>
        <button
          type="button"
          class="btn small danger"
          onclick={applyReset}
          disabled={resetting || dryRunLoading || !!resetError || !!blockedBy || needsPreview}
          title={blockedBy
            ? `Can’t reset yet: ${blockedBy}`
            : needsPreview
              ? 'Run Preview first before resetting offsets on a production or read-only cluster'
              : guarded
                ? 'Cluster is guarded — requires confirmation'
                : 'Reset committed offsets'}
        >
          {resetting ? 'Resetting…' : 'Reset'}
        </button>
      </div>

      {#if resetError}<p class="muted small">{resetError}</p>{/if}

      {#if dryRunResult}<!-- Dry-run preview table -->
        <ResetWarning preview={dryRunResult} group={selected} />
        <div class="dryrun-preview">
          <div class="dryrun-summary">
            <span>Preview: lag <strong>{INT_FMT.format(dryRunResult.total_lag_before)}</strong>
            → <strong class:ok={dryRunResult.total_lag_after < dryRunResult.total_lag_before}
                       class:warn={dryRunResult.total_lag_after > dryRunResult.total_lag_before}>
              {INT_FMT.format(dryRunResult.total_lag_after)}</strong>
            ({plural(dryRunResult.partitions.length, 'partition')} affected)
            </span>
            <button
              type="button"
              class="icon-btn close-dry"
              onclick={() => (dryRunResult = null)}
              aria-label="Close preview"
              title="Close preview"
            >
              <Icon name="x" size={12} />
            </button>
          </div>
          <div
            class="dryrun-wrap"
            class:windowed={dryRunTw.active(dryRunResult.partitions.length)}
            bind:this={dryRunEl}
            bind:clientHeight={dryRunTw.viewH}
            onscroll={dryRunTw.onscroll}
          >
          <table class="dryrun-table">
            <thead><tr><th>Topic</th><th>P</th><th>Current</th><th>Target</th><th>Lag Δ</th></tr></thead>
            <tbody>
              {#if dryRunWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{dryRunWin.top}px"></td></tr>{/if}
              {#each dryRunResult.partitions.slice(dryRunWin.start, dryRunWin.end) as p (p.topic + '-' + p.partition)}
                <tr>
                  <td class="mono">{p.topic}</td>
                  <td>{p.partition}</td>
                  <td class="muted">{INT_FMT.format(p.current_offset)}</td>
                  <td class="muted">{INT_FMT.format(p.target_offset)}</td>
                  <td class:ok={p.lag_delta > 0} class:warn={p.lag_delta < 0}>
                    {p.lag_delta >= 0 ? '-' : '+'}{INT_FMT.format(Math.abs(p.lag_delta))}
                  </td>
                </tr>
              {/each}
              {#if dryRunWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{dryRunWin.bottom}px"></td></tr>{/if}
            </tbody>
          </table>
          </div>
          {#if !blockedBy}<p class="muted small">Click <strong>Reset</strong> above to apply after reviewing.</p>{/if}
        </div>
      {/if}
    {:else if accessDenied}
      <div class="acl-denied pad">
        <p class="acl-title">Consumer-group access not granted</p>
        <p class="muted">{accessMsg}</p>
        <p class="muted">
          Lag and connected consumers need <code>DescribeGroup</code> permission on the broker.
          Otto probed once and won’t keep retrying (so it stops hitting the broker with denied
          requests); grant the ACL and re-test the cluster, and this tab will populate.
        </p>
      </div>
    {:else if !loading && !loadError && groups.length === 0}
      <EmptyState icon="people" title="No consumer groups" body="No consumer groups on this cluster yet." />
    {:else if !loading && groups.length > 0}
      <EmptyState icon="people" title="Pick a consumer group" body={`${groups.length} ${groups.length === 1 ? 'group' : 'groups'} in this cluster. Select one to see its members and lag.`} />
    {/if}
  </div>
</ListDetail>
</div>

<style>
  .groups-container {
    container-type: inline-size;
    display: flex;
    height: 100%;
    min-width: 0;
  }
  .group-filters {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
  }
  .group-stale-err {
    padding: 6px 8px 0;
  }
  .group-search {
    flex: 1;
    min-width: 0;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .lag-pill {
    flex: none;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .lag-pill:hover {
    background: var(--hover);
    color: var(--text);
  }
  .lag-pill.active {
    background: var(--warning-soft);
    border-color: var(--warning);
    color: var(--warning);
    font-weight: 600;
  }
  /* The windowed scroller fills the list pane's body. */
  .list {
    block-size: 100%;
    overflow-y: auto;
  }
  /* The offsets/members/dry-run tables scroll on their own only while windowed. */
  .offsets-wrap.windowed,
  .sub-wrap.windowed,
  .dryrun-wrap.windowed {
    max-height: 60vh;
    overflow: auto;
  }
  .offsets-wrap.windowed th,
  .sub-wrap.windowed th,
  .dryrun-wrap.windowed th {
    position: sticky;
    top: 0;
    background: var(--surface);
  }
  .tw-spacer td {
    padding: 0;
    border: 0;
  }
  .auto-poll {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
  }
  .auto-poll.on {
    color: var(--accent-text);
  }
  .jump-link {
    border: none;
    background: transparent;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-align: start;
  }
  .jump-link.muted {
    color: var(--text-dim);
  }
  .jump-link:hover {
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .gid {
    font-family: var(--font-mono);
  }
  .gid.big {
    font-size: var(--fs-l);
  }
  .badges {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: var(--fs-xs);
  }
  .state {
    font-size: var(--fs-xs);
    padding: 1px 6px;
    border-radius: var(--radius-s);
  }
  .state.ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .state.warn {
    background: color-mix(in srgb, var(--warning) 22%, transparent);
    color: var(--warning);
  }
  .state.dim {
    background: color-mix(in srgb, var(--text-dim) 18%, transparent);
    color: var(--text-dim);
  }
  .detail {
    flex: 1;
    overflow: auto;
    padding: 14px;
    min-width: 0;
  }
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 10px;
    flex-wrap: wrap;
  }
  .lag-total {
    margin-inline-start: auto;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lag-total.lag-warn,
  td.lag-warn {
    color: var(--warning);
    font-weight: 600;
  }
  .lag-total.lag-high,
  td.lag-high {
    color: var(--danger);
    font-weight: 600;
  }
  .offsets-header {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .sort-toggle {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
    margin-inline-start: auto;
  }
  .lag-col {
    min-width: 70px;
  }
  .bar-col {
    width: 80px;
    padding: 4px 8px;
  }
  .lag-bar {
    height: 6px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--warning) 15%, transparent);
    overflow: hidden;
  }
  .lag-bar.lag-high {
    background: color-mix(in srgb, var(--danger) 15%, transparent);
  }
  .lag-fill {
    height: 100%;
    background: var(--status-warn);
    border-radius: var(--radius-s);
  }
  .lag-fill.lag-high {
    background: var(--danger);
  }
  .reset-bar {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    align-items: center;
    padding: 8px 0 4px;
  }
  .reset-bar select,
  .reset-bar input {
    padding: 4px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .sm-input {
    width: 120px;
  }
  .sm-input.wide {
    width: 190px;
  }
  h5 {
    margin: 16px 0 6px;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
  }
  th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 4px 8px;
  }
  td {
    padding: 4px 8px;
    border-top: 1px solid var(--border);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .small {
    font-size: var(--fs-xs);
  }
  .muted {
    color: var(--text-dim);
  }
  .pad {
    padding: 12px;
  }
  .acl-denied {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 8px;
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    border-inline-start: 3px solid var(--warning);
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--warning) 8%, transparent);
  }
  .acl-title {
    font-weight: 600;
    color: var(--text);
  }
  .acl-denied code {
    font-family: var(--font-mono);
    background: var(--surface-2);
    padding: 0 4px;
    border-radius: var(--radius-s);
  }
  /* Dry-run preview */
  .dryrun-preview {
    margin-top: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .dryrun-summary {
    display: flex;
    align-items: center;
    padding: 6px 10px;
    background: var(--accent-faint);
    font-size: var(--fs-s);
    gap: 8px;
  }
  .dryrun-summary .ok { color: var(--success); }
  .dryrun-summary .warn { color: var(--warning); }
  .close-dry { margin-inline-start: auto; flex: none; }
  .dryrun-table { width: 100%; border-collapse: collapse; font-size: var(--fs-s); }
  .dryrun-table th { text-align: start; padding: 4px 8px; color: var(--text-dim); font-size: var(--fs-xs); font-weight: 500; border-bottom: 1px solid var(--border); }
  .dryrun-table td { padding: 2px 8px; border-top: 1px solid var(--border); }
  .dryrun-table td.ok { color: var(--success); }
  .dryrun-table td.warn { color: var(--warning); }
  .dryrun-preview p { padding: 4px 10px; margin: 0; }

  /* Follow the actual content width, including resizable app/cluster panes. */
  @container (max-width: 760px) {
    .reset-bar select,
    .reset-bar input {
      flex: 1 1 auto;
      min-width: 0;
    }
    .sm-input,
    .sm-input.wide {
      width: auto;
    }
  }
</style>
