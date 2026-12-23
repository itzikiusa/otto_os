<script lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  import { untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { pollWhileVisible } from '../../lib/poll';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { keepRows } from '../../lib/quietRead';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { buildKcatSnippet } from './cliSnippet';
  import { collectCleanupOptions, filterAndSortTopics, topicPolicyOf, type TopicSortCol as SortCol } from './topicsUtil';
  import TopicDetail from './TopicDetail.svelte';
  import type { ReplayPrefill, TopicJumpTarget } from './types';
  import { brokersTopicsPort } from '../../lib/uiCommands/brokers';
  import type {
    BrokerCluster,
    CreateTopicReq,
    TopicStats,
    TopicSummary,
  } from '../../lib/api/types';

  interface Props {
    cluster: BrokerCluster;
    onreplayfrom?: (prefill: ReplayPrefill) => void;
    /** A topic opened / closed (the page moves its cluster actions to ⋯). */
    ontopic?: (open: boolean) => void;
    /** Cross-tab jump from Consumer Groups to a specific topic/partition/offset. */
    jumpTarget?: TopicJumpTarget | null;
  }
  let { cluster, onreplayfrom, ontopic, jumpTarget = null }: Props = $props();

  const PAGE_SIZE = 50;
  const STATS_CONCURRENCY = 4;
  const POLICY_BATCH_SIZE = 200;

  let topics = $state.raw<TopicSummary[]>([]);
  // Lazily-filled per-topic stats (count + cleanup policy), keyed by name.
  // null = in-flight, 'err' = failed (retry available), TopicStats = loaded.
  let stats = $state.raw<Record<string, TopicStats | null | 'err'>>({});
  // Cleanup-policy metadata fetched across the candidate set independently of the
  // visible page so policy filtering never misses unvisited pages.
  let policies = $state.raw<Record<string, string | null>>({});
  let loading = $state(true);
  /** Failed topic-list load — inline with Retry, never "No topics.". */
  let loadError = $state<string | null>(null);
  let query = $state('');
  let activeQuery = $state('');
  $effect(() => {
    const q = query;
    if (!q || untrack(() => topics.length) <= 200) {
      activeQuery = q;
      return;
    }
    const t = setTimeout(() => { activeQuery = q; }, 120);
    return () => clearTimeout(t);
  });
  let showInternal = $state(false);
  let cleanupFilter = $state('');
  let page = $state(1);
  let selected = $state<string | null>(null);
  let activeJump = $state.raw<TopicJumpTarget | null>(null);
  let lastJumpSeq = 0;

  let sortCol = $state<SortCol>('name');
  let sortDir = $state<'asc' | 'desc'>('asc');

  function toggleSort(col: SortCol) {
    if (sortCol === col) sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    else {
      sortCol = col;
      sortDir = col === 'name' ? 'asc' : 'desc';
    }
    page = 1;
  }

  function ariaSort(col: SortCol): 'ascending' | 'descending' | 'none' {
    if (sortCol !== col) return 'none';
    return sortDir === 'asc' ? 'ascending' : 'descending';
  }

  $effect(() => {
    ontopic?.(!!selected);
    return () => ontopic?.(false);
  });
  // Agent UI control (lib/uiCommands/brokers.ts) opens a topic here.
  $effect(() => brokersTopicsPort.bind({ clusterId: cluster.id, open: (name) => (selected = name) }));

  // Handle cross-tab jump from Consumer Groups -> specific topic/partition/offset.
  $effect(() => {
    if (jumpTarget && jumpTarget.seq !== lastJumpSeq) {
      lastJumpSeq = jumpTarget.seq;
      selected = jumpTarget.topic;
      activeJump = jumpTarget;
    }
  });

  let creating = $state(false);
  let newName = $state('');
  let newParts = $state(1);
  let newRf = $state(1);
  let createBusy = $state(false);

  const guarded = $derived(cluster.read_only || cluster.environment === 'prod');

  const topicNameLower = new WeakMap<TopicSummary, string>();
  function lowerTopicName(t: TopicSummary): string {
    let l = topicNameLower.get(t);
    if (l === undefined) {
      l = t.name.toLowerCase();
      topicNameLower.set(t, l);
    }
    return l;
  }

  // Topics matching the text/internal filters before applying cleanupFilter.
  const baseTopics = $derived.by(() => {
    const q = activeQuery.toLowerCase();
    if (!q) return showInternal ? topics : topics.filter((t) => !t.internal);
    return topics.filter((t) => (showInternal || !t.internal) && lowerTopicName(t).includes(q));
  });
  const loadedPolicyCount = $derived(
    baseTopics.reduce((acc, t) => (topicPolicyOf(t.name, policies, stats) !== undefined ? acc + 1 : acc), 0),
  );
  const partialPolicyCoverage = $derived(
    baseTopics.length > 0 && loadedPolicyCount < baseTopics.length,
  );
  const filtered = $derived(
    filterAndSortTopics({ baseTopics, cleanupFilter, policies, stats, sortCol, sortDir }),
  );
  const pageCount = $derived(Math.max(1, Math.ceil(filtered.length / PAGE_SIZE)));
  const pageStart = $derived((Math.min(page, pageCount) - 1) * PAGE_SIZE);
  const visible = $derived(filtered.slice(pageStart, pageStart + PAGE_SIZE));
  const cleanupOptions = $derived(collectCleanupOptions(policies, stats));

  function openTopicMenu(e: MouseEvent, t: TopicSummary) {
    ctxMenu.show(e, [
      { label: 'Open topic', icon: 'layers', action: () => { activeJump = null; selected = t.name; } },
      { label: 'Copy topic name', icon: 'copy', action: () => void copyWithToast(t.name, 'topic name') },
      { label: 'Copy as kcat', icon: 'terminal', action: () => void copyWithToast(buildKcatSnippet(cluster, { topic: t.name, mode: 'consume' }), 'kcat command') },
      ...(onreplayfrom && !cluster.read_only ? [
        { separator: true as const },
        {
          label: 'Replay from topic…',
          icon: 'send' as const,
          action: () => onreplayfrom({ sourceTopic: t.name, partition: 0, offset: 0 }),
        },
      ] : []),
    ]);
  }

  let loadSeq = 0;
  /** Topics created or deleted elsewhere: the list alone, nothing cleared. */
  async function refreshList(): Promise<boolean> {
    if (loading) return true;
    const seq = loadSeq;
    const clusterId = cluster.id;
    try {
      const t = await api.get<TopicSummary[]>(`/brokers/clusters/${encodeURIComponent(clusterId)}/topics`);
      if (seq !== loadSeq || cluster.id !== clusterId || loading) return true;
      topics = keepRows(topics, t, (x) => x.name);
      loadError = null;
      return true;
    } catch {
      return false;
    }
  }
  $effect(() => {
    void cluster.id;
    // A topic opened over the list: read again on the way back, if due.
    const p = untrack(() => pagePollWhileVisible(refreshList, { ms: 30_000, immediate: false }, () => isPageActive() && !selected));
    return () => p.stop();
  });
  function load() {
    const seq = ++loadSeq;
    const clusterId = cluster.id;
    const current = () => seq === loadSeq && cluster.id === clusterId;
    loading = true;
    stats = {};
    policies = {};
    statsEpoch++;
    policiesInFlight.clear();
    api
      .get<TopicSummary[]>(`/brokers/clusters/${encodeURIComponent(clusterId)}/topics`)
      .then((t) => {
        if (!current()) return;
        topics = t;
        loadError = null;
        if (selected && !t.some((x) => x.name === selected)) selected = null;
      })
      .catch((e) => {
        if (current()) loadError = loadErrorText(e);
      })
      .finally(() => {
        if (current()) loading = false;
      });
  }

  const policiesInFlight = new Set<string>();
  async function fillPolicies(names: string[]) {
    const missing = names.filter(
      (n) => !Object.prototype.hasOwnProperty.call(policies, n) && !policiesInFlight.has(n),
    );
    if (missing.length === 0) return;
    const epoch = statsEpoch;
    const clusterId = cluster.id;
    const current = () => epoch === statsEpoch && cluster.id === clusterId;
    for (const n of missing) policiesInFlight.add(n);
    try {
      for (let i = 0; i < missing.length && current(); i += POLICY_BATCH_SIZE) {
        const chunk = missing.slice(i, i + POLICY_BATCH_SIZE);
        const result = await api.post<Record<string, TopicStats>>(
          `/brokers/clusters/${encodeURIComponent(clusterId)}/topics/stats?policies_only=true`,
          { names: chunk },
        );
        if (!current()) return;
        const update: Record<string, string | null> = {};
        for (const name of chunk) {
          update[name] = result[name]?.cleanup_policy ?? null;
        }
        policies = { ...policies, ...update };
      }
    } catch {
      // Best-effort: fallback stats for visible page will still populate policies.
    } finally {
      for (const n of missing) policiesInFlight.delete(n);
    }
  }

  // Background-fill stats for the topics currently on screen via the batch
  // endpoint (one HTTP call vs N×1). Keyed to `statsEpoch` (bumped ONLY on full
  // topic reload or cluster switch — never per batch) so parallel page fetches
  // never cancel each other or strand topics at `null` ("…").
  let statsEpoch = 0;
  async function fillStats(names: string[], retry = false) {
    // Skip already-loaded (TopicStats) and in-flight (null) entries unless retrying errors.
    const pending = names.filter((n) => {
      const v = stats[n];
      if (v === undefined) return true;
      if (retry && v === 'err') return true;
      return false;
    });
    if (pending.length === 0) return;
    const epoch = statsEpoch;
    const clusterId = cluster.id;
    const current = () => epoch === statsEpoch && cluster.id === clusterId;
    // Mark as in-flight (null) so parallel calls don't duplicate fetches.
    stats = { ...stats, ...Object.fromEntries(pending.map((n) => [n, null as null])) };
    try {
      // Single batch call to replace per-topic N×1 round-trips.
      const result = await api.post<Record<string, TopicStats>>(
        `/brokers/clusters/${encodeURIComponent(clusterId)}/topics/stats`,
        { names: pending },
      );
      if (!current()) return;
      const update: Record<string, TopicStats | 'err'> = {};
      for (const name of pending) {
        update[name] = result[name] ?? ('err' as const);
      }
      stats = { ...stats, ...update };
    } catch {
      if (!current()) return;
      // Batch endpoint unavailable (older server); fall back to per-topic calls.
      const queue = [...pending];
      const worker = async () => {
        while (queue.length && current()) {
          const name = queue.shift()!;
          try {
            const s = await api.get<TopicStats>(
              `/brokers/clusters/${encodeURIComponent(clusterId)}/topics/${encodeURIComponent(name)}/stats`,
            );
            if (current()) stats = { ...stats, [name]: s };
          } catch {
            if (current()) stats = { ...stats, [name]: 'err' as const };
          }
        }
      };
      await Promise.all(Array.from({ length: STATS_CONCURRENCY }, worker));
    }
  }

  function retryStats() {
    void fillStats(visible.map((t) => t.name), true);
  }

  $effect(() => {
    void cluster.id;
    selected = null;
    page = 1;
    // Another cluster's topics are not "stale data" for this one.
    topics = [];
    stats = {};
    policies = {};
    policiesInFlight.clear();
    loadError = null;
    load();
    return () => {
      loadSeq++;
      statsEpoch++;
      policiesInFlight.clear();
    };
  });

  // Lazily load stats for the visible page (and refetch as you paginate/filter).
  // Untrack `fillStats` so its synchronous `stats` mutation doesn't re-trigger
  // this effect and cause a cancellation livelock.
  $effect(() => {
    if (loading || selected) return;
    const names = visible.map((t) => t.name);
    untrack(() => void fillStats(names));
  });

  // Load cleanup.policy across the candidate set independently of the visible page
  // so cleanup-policy filters discover and match topics on unvisited pages.
  $effect(() => {
    if (loading || selected || baseTopics.length === 0) return;
    const candidates = baseTopics.map((t) => t.name);
    untrack(() => void fillPolicies(candidates));
  });

  // Reset to page 1 when the filters change.
  $effect(() => {
    void activeQuery;
    void showInternal;
    void cleanupFilter;
    page = 1;
  });

  const TOPIC_INT_FMT = getNumberFormat();

  function countText(name: string): string {
    const s = stats[name];
    if (s === undefined) return '';
    if (s === null) return '…';
    if (s === 'err') return '—';
    return TOPIC_INT_FMT.format(s.message_count);
  }

  // Per-topic production rate (msg/s), derived server-side from the high-watermark
  // delta between consecutive `topics/stats` polls. `—` until a second sample
  // lands (or when the count is unavailable).
  function rateText(name: string): string {
    const s = stats[name];
    if (s == null || s === 'err' || s.msg_per_sec == null) return '—';
    const r = s.msg_per_sec;
    if (r < 0.05) return '0';
    if (r < 10) return `${r.toFixed(1)}/s`;
    return `${TOPIC_INT_FMT.format(Math.round(r))}/s`;
  }

  // Periodically re-fetch the visible topics' stats so the msg/s rate refreshes
  // (the backend needs two samples to compute it). One batch call per tick.
  async function refreshRates(signal?: AbortSignal) {
    if (loading || selected) return;
    const names = visible.map((t) => t.name).filter((n) => {
      const v = stats[n];
      return v != null && v !== 'err';
    });
    if (names.length === 0) return;
    try {
      const result = await api.post<Record<string, TopicStats>>(
        `/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/stats`,
        { names },
        signal,
      );
      if (!signal?.aborted) stats = { ...stats, ...result };
    } catch {
      // Transient — keep the last values; the next tick retries.
    }
  }

  // Chained (a slow tunnel never stacks ticks), paused while hidden, aborted
  // on leave. 10 s: each tick is a stats fan-out over every visible topic, and
  // a rate column doesn't need sub-10 s freshness.
  $effect(() => {
    if (!isPageActive()) return;
    void cluster.id;
    const poller = pollWhileVisible((signal) => refreshRates(signal), {
      ms: 10_000,
      immediate: false,
    });
    return () => poller.stop();
  });

  // True when any visible topic's stats failed — show the retry button.
  const hasStatErrors = $derived(visible.some((t) => stats[t.name] === 'err'));

  async function createTopic() {
    if (cluster.read_only || !newName.trim()) return;
    if (guarded) {
      const ok = await confirmProd({
        env: cluster.environment,
        verb: 'Create topic',
        title: cluster.environment === 'prod' ? 'Create topic on production?' : 'Create topic on guarded cluster?',
        where: `Cluster ${cluster.name}`,
        what: `Topic “${newName.trim()}” (${Number(newParts)} partitions, RF ${Number(newRf)})`,
        danger: true,
      });
      if (!ok) return;
    }
    const req: CreateTopicReq = {
      name: newName.trim(),
      partitions: Number(newParts),
      replication_factor: Number(newRf),
      confirm: guarded,
    };
    createBusy = true;
    try {
      await api.post(`/brokers/clusters/${encodeURIComponent(cluster.id)}/topics`, req);
      toasts.success(`Created ${req.name}`);
      creating = false;
      newName = '';
      load();
      selected = req.name;
    } catch (e) {
      toastError('Couldn’t create the topic', e);
    } finally {
      createBusy = false;
    }
  }
</script>

{#if selected}
  <div class="detail-wrap">
    {#key selected}
      <TopicDetail
        {cluster}
        topic={selected}
        onback={() => { selected = null; activeJump = null; }}
        {onreplayfrom}
        jumpTarget={activeJump && activeJump.topic === selected ? activeJump : null}
        ondeleted={() => {
          selected = null;
          activeJump = null;
          load();
        }}
      />
    {/key}
  </div>
{:else}
  <div class="topics">
    <div class="toolbar">
      <input dir="ltr" class="search" bind:value={query} placeholder="Filter topics…" aria-label="Filter topics" />
      <label class="chk"><input type="checkbox" bind:checked={showInternal} /> Show internal</label>
      {#if cleanupOptions.length}
        <select bind:value={cleanupFilter} title={partialPolicyCoverage ? `Cleanup policy (${loadedPolicyCount} of ${baseTopics.length} topics loaded so far)` : 'Cleanup policy'}>
          <option value="">Any cleanup policy</option>
          {#each cleanupOptions as p (p)}<option value={p}>{p}</option>{/each}
        </select>
        {#if partialPolicyCoverage}
          <span
            class="policy-cov"
            title="Cleanup policy is fetched lazily as pages load — filtering only covers topics whose stats have loaded so far"
          >
            Policy stats: {loadedPolicyCount}/{baseTopics.length} loaded
          </span>
        {/if}
      {/if}
      <span class="spacer"></span>
      <span class="count">{plural(filtered.length, 'topic')}</span>
      <button
        class="icon-btn"
        onclick={load}
        disabled={loading}
        aria-label="Refresh topics"
        title="Refresh topics"
      >
        <Icon name="refresh" size={13} />
      </button>
      {#if !cluster.read_only && topics.length}
        <button class="btn small" onclick={() => (creating = !creating)} title="New topic">
          <Icon name="plus" size={13} /> New topic
        </button>
      {/if}
    </div>

    {#if creating && !cluster.read_only}
      <div class="create">
        <input class="new-name" dir="ltr" bind:value={newName} placeholder="orders.events" aria-label="Topic name" />
        <label>Partitions <input type="number" min="1" bind:value={newParts} /></label>
        <label title="How many brokers keep a copy; at most the number of brokers">Replication factor <input type="number" min="1" bind:value={newRf} /></label>
        <button
          class="btn primary small"
          onclick={createTopic}
          disabled={!newName.trim() || createBusy}
          title={newName.trim() ? 'Create topic' : 'Enter a topic name first'}
        >{createBusy ? 'Creating…' : 'Create'}</button>
        <button class="btn small" onclick={() => (creating = false)} disabled={createBusy}>Cancel</button>
      </div>
    {/if}

    <div class="grid-wrap">
      {#if hasStatErrors}
        <LoadState
          variant="compact"
          what="message counts"
          errorTitle="Couldn’t load some message counts"
          error="One or more topics didn’t return stats."
          empty
          onretry={retryStats}
        />
      {/if}
      <!-- First load: skeleton; failed load: inline error (or a stale bar over
           the last good list); a refresh keeps the rows on screen. -->
      <LoadState what="topics" {loading} error={loadError} empty={topics.length === 0} onretry={load} rows={6}>
        {#snippet emptyView()}
          {#if cluster.read_only}
            <EmptyState icon="layers" title="No topics on this cluster yet" body="This cluster is read-only. Refresh after a topic is added." />
          {:else if !creating}
            <EmptyState icon="layers" title="No topics on this cluster yet" actionLabel="New topic…" actionIcon="plus" actionKind="secondary" onaction={() => (creating = true)} />
          {/if}
        {/snippet}
      {#if filtered.length === 0}
        <!-- Filtered empty ≠ empty: say why and offer the way back. -->
        <p class="muted pad">
          {#if cleanupFilter && partialPolicyCoverage}
            Loading cleanup policies ({loadedPolicyCount}/{baseTopics.length})…
          {:else}
            No topics match the current filters.
          {/if}
          <button
            class="btn small ghost"
            onclick={() => {
              query = '';
              cleanupFilter = '';
              showInternal = true;
            }}>Clear filters</button
          >
        </p>
      {:else}
        <table class="grid">
          <thead>
            <tr>
              <th class="tname" aria-sort={ariaSort('name')}>
                <button type="button" class="th-sort" onclick={() => toggleSort('name')}>
                  Topic {#if sortCol === 'name'}<span class="sort-ind" aria-hidden="true">{sortDir === 'asc' ? '▲' : '▼'}</span>{/if}
                </button>
              </th>
              <th class="num" aria-sort={ariaSort('partitions')}>
                <button type="button" class="th-sort num" onclick={() => toggleSort('partitions')}>
                  Partitions {#if sortCol === 'partitions'}<span class="sort-ind" aria-hidden="true">{sortDir === 'asc' ? '▲' : '▼'}</span>{/if}
                </button>
              </th>
              <th class="num" aria-sort={ariaSort('rf')}>
                <button type="button" class="th-sort num" onclick={() => toggleSort('rf')}>
                  RF {#if sortCol === 'rf'}<span class="sort-ind" aria-hidden="true">{sortDir === 'asc' ? '▲' : '▼'}</span>{/if}
                </button>
              </th>
              <th class="num" aria-sort={ariaSort('count')}>
                <button type="button" class="th-sort num" onclick={() => toggleSort('count')}>
                  Count {#if sortCol === 'count'}<span class="sort-ind" aria-hidden="true">{sortDir === 'asc' ? '▲' : '▼'}</span>{/if}
                </button>
              </th>
              <th class="num" aria-sort={ariaSort('rate')} title="Production rate (messages/second), from the high-watermark delta between polls">
                <button type="button" class="th-sort num" onclick={() => toggleSort('rate')}>
                  Msg/s {#if sortCol === 'rate'}<span class="sort-ind" aria-hidden="true">{sortDir === 'asc' ? '▲' : '▼'}</span>{/if}
                </button>
              </th>
            </tr>
          </thead>
          <tbody>
            {#each visible as t (t.name)}
              <tr
                tabindex="0"
                aria-label={`Open topic ${t.name}`}
                onclick={() => { activeJump = null; selected = t.name; }}
                oncontextmenu={(e) => openTopicMenu(e, t)}
                onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); activeJump = null; selected = t.name; } }}
              >
                <td class="tname" class:internal={t.internal} title={t.internal ? `${t.name} (internal)` : undefined}>{t.name}</td>
                <td class="num">{t.partitions}</td>
                <td class="num">{t.replication_factor}</td>
                <td
                  class="num"
                  class:err-cell={stats[t.name] === 'err'}
                  title={stats[t.name] === 'err' ? 'Count unavailable — use Retry to try again' : undefined}
                >{countText(t.name)}</td>
                <td class="num" title="Production rate (msg/s) — high-watermark delta between polls">{rateText(t.name)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
      </LoadState>
    </div>

    {#if topics.length > 0 && pageCount > 1}
      <div class="pager">
        <span class="muted"
          >{pageStart + 1}–{Math.min(pageStart + PAGE_SIZE, filtered.length)} of {filtered.length}</span
        >
        <button
          class="btn small"
          disabled={page <= 1}
          onclick={() => (page = Math.max(1, page - 1))}
          aria-label="Previous page"
          title="Previous page"
        >
          <Icon name="chevronLeft" size={12} />
        </button>
        <span class="muted">{Math.min(page, pageCount)} / {pageCount}</span>
        <button
          class="btn small"
          disabled={page >= pageCount}
          onclick={() => (page = Math.min(pageCount, page + 1))}
          aria-label="Next page"
          title="Next page"
        >
          <Icon name="chevronRight" size={12} />
        </button>
      </div>
    {/if}
  </div>
{/if}

<style>
  .topics {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .detail-wrap {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
    /* Wrap at every width: with many topics the count + cleanup-policy select +
       New button can exceed even a tablet-portrait content pane (834px), pushing
       the last controls off the right edge where they're unreachable. */
    flex-wrap: wrap;
  }
  .search {
    width: 240px;
    padding: 6px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .chk {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .toolbar select {
    height: 28px;
    padding: 4px 6px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .spacer {
    flex: 1;
  }
  .count {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .policy-cov {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .create {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--accent-faint);
  }
  .create input {
    padding: 6px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .create .new-name {
    flex: 0 1 320px;
    min-width: 160px;
  }
  .create label {
    white-space: nowrap;
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: flex;
    gap: 4px;
    align-items: center;
  }
  .create label input {
    width: 64px;
  }
  /* A guaranteed height: on a short viewport (a phone in landscape) the grid
     never collapses to a sliver — the topics column overflows into the brokers
     tab body, which scrolls, so every row stays reachable. */
  .grid-wrap {
    flex: 1;
    overflow: auto;
    min-height: 200px;
  }
  table.grid {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
  }
  table.grid th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 8px 14px;
    position: sticky;
    top: 0;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  table.grid th.num {
    text-align: end;
    width: 110px;
  }
  .th-sort {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    text-transform: inherit;
    letter-spacing: inherit;
    padding: 0;
    cursor: pointer;
  }
  .th-sort.num {
    justify-content: flex-end;
    width: 100%;
  }
  .th-sort:hover { color: var(--text); }
  .sort-ind { color: var(--accent-text); }
  table.grid td { padding: 6px 14px; border-bottom: 1px solid var(--border); }
  table.grid td.num { text-align: end; font-variant-numeric: tabular-nums; }
  table.grid td.err-cell { color: var(--text-dim); cursor: help; }
  table.grid td.tname { font-family: var(--font-mono); color: var(--text); word-break: break-all; }
  table.grid td.tname.internal { color: var(--text-dim); }
  table.grid tbody tr { cursor: pointer; }
  table.grid tbody tr:focus-visible { outline: none; box-shadow: inset 0 0 0 2px var(--accent-text); }
  table.grid tbody tr:hover { background: var(--hover); }
  .pager { display: flex; align-items: center; gap: 10px; justify-content: flex-end; padding: 8px 14px; border-top: 1px solid var(--border); font-size: var(--fs-s); }
  .muted { color: var(--text-dim); }
  .pad { padding: 14px; }

  @media (max-width: 640px) {
    .toolbar, .create { flex-wrap: wrap; gap: 8px; }
    .search { width: 100%; flex: 1 1 100%; min-width: 0; }
    .spacer { display: none; }
    .toolbar select, .create input, .create label { flex: 1 1 auto; min-width: 0; }
    .topics, .detail-wrap { height: auto; min-height: 100%; }
    .grid-wrap { min-height: 220px; }
  }
</style>
