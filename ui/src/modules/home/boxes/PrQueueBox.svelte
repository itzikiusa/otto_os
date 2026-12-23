<script module lang="ts">
  import { getCollator, getDateTimeFormat } from '../../../lib/intlCache';
  const PRQ_COLLATOR = getCollator();
  const PRQ_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  const fmtPrqTime = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : PRQ_FULL_FMT.format(d); };
</script>

<script lang="ts">
  // PR review queue box: open pull requests and active/recent AI reviews across
  // workspace repos. Uses existing `/workspaces/{id}/repos` (or `/git/repos`),
  // `/git/accounts`, `/repos/{id}/prs?state=open`, `/repos/{id}/prs/{n}/review`,
  // and `/repos/{id}/local-reviews` endpoints on the background lane via
  // `livePoll`, respecting `active` and header `tick` refresh.
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import { mapLimit } from '../../../lib/poll';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { router } from '../../../lib/router.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import type { GitAccount, PrListResp, Repo, Review } from '../../../lib/api/types';
  import type { HomeBox } from '../home.svelte';
  import { freshness, livePoll, type Poller } from './poll';
  import {
    DEFAULT_BOX_ROW_LIMIT,
    prCandidateRepos,
    prQueuePage,
    queueCount,
    summarizePrQueue,
    type LocalReviewRawItem,
    type PrQueueRawItem,
  } from './homeBoxesData';

  interface Props {
    box: HomeBox;
    zoomed: boolean;
    tick: number;
    active?: boolean;
    /** Says after the widget's title how many are open. */
    onnote?: (text: string) => void;
  }
  let { box: _box, zoomed, tick, active = true, onnote }: Props = $props();

  const POLL_MS = 60_000;
  const MAX_REVIEW_PROBES = 6;
  const PR_PAGE_SIZE = 10;

  let repos = $state.raw<Repo[]>([]);
  let prs = $state.raw<PrQueueRawItem[]>([]);
  let localReviews = $state.raw<LocalReviewRawItem[]>([]);
  let cappedRepos = $state(0);
  let missingRepos = $state(true);
  let missingReviews = $state(true);
  let loading = $state(true);
  let loaded = $state(false);
  let error = $state('');

  let seq = 0;

  async function load(signal?: AbortSignal): Promise<boolean> {
    const mine = ++seq;
    const wsId = ws.currentId;
    try {
      const repoUrl = wsId ? `/workspaces/${encodeURIComponent(wsId)}/repos` : '/git/repos';
      const [fetchedRepos, accounts] = await Promise.all([
        api.bg.get<Repo[]>(repoUrl, signal),
        api.bg.get<GitAccount[]>('/git/accounts', signal).catch(() => null),
      ]);
      if (mine !== seq || signal?.aborted) return false;

      const candidates = prCandidateRepos(fetchedRepos, accounts);
      repos = fetchedRepos;
      // Local reviews and individual forge pages can render before the rest.
      // Keep partial counts distinct from a settled zero.
      missingRepos = true;
      missingReviews = true;
      let failedReviewProbes = 0;
      let firstReviewErr: unknown = null;

      // Start independent local-review reads immediately in parallel with forge PR pages.
      const localTask = mapLimit(
        fetchedRepos.slice(0, MAX_REVIEW_PROBES),
        2,
        async (repo): Promise<LocalReviewRawItem | null> => {
          if (mine !== seq || signal?.aborted) return null;
          try {
            const list = await api.bg.get<Review[]>(
              `/repos/${encodeURIComponent(repo.id)}/local-reviews`,
              signal,
            );
            const latest = list.find((r) => r.status !== 'cancelled');
            return latest ? { repo, review: latest } : null;
          } catch (e) {
            if (e instanceof ApiError && e.status === 404) return null;
            if (!signal?.aborted) {
              failedReviewProbes += 1;
              if (!firstReviewErr) firstReviewErr = e;
            }
            return null;
          }
        },
      ).then((localSettled) => {
        if (mine !== seq || signal?.aborted) return [];
        const nextLocal = localSettled.filter((x): x is LocalReviewRawItem => x !== null);
        localReviews = nextLocal;
        if (nextLocal.length > 0) {
          loaded = true;
          loading = false;
        }
        return nextLocal;
      });

      const partialPrs: PrQueueRawItem[] = [];
      let failedRepos = 0;
      let nextCapped = 0;
      let firstErr: unknown = null;

      const prSettled = await mapLimit(
        candidates,
        2,
        async (repo): Promise<PromiseSettledResult<{ items: PrQueueRawItem[]; capped: boolean }>> => {
          if (mine !== seq || signal?.aborted) return { status: 'fulfilled', value: { items: [], capped: false } };
          try {
            const page = await api.bg.get<PrListResp>(
              `/repos/${encodeURIComponent(repo.id)}/prs?state=open&page=1&per_page=${PR_PAGE_SIZE}`,
              signal,
            );
            const { items, capped } = prQueuePage(repo, page);
            if (mine === seq && !signal?.aborted && items.length > 0) {
              partialPrs.push(...items);
              partialPrs.sort((a, b) => PRQ_COLLATOR.compare(b.pr.updated_at ?? '', a.pr.updated_at ?? ''));
              prs = partialPrs.slice();
              loaded = true;
              loading = false;
            }
            return { status: 'fulfilled', value: { items, capped } };
          } catch (reason) {
            return { status: 'rejected', reason };
          }
        },
      );
      if (mine !== seq || signal?.aborted) return false;

      const nextPrs: PrQueueRawItem[] = [];
      for (const s of prSettled) {
        if (s.status === 'fulfilled') {
          nextPrs.push(...s.value.items);
          if (s.value.capped) nextCapped += 1;
        } else {
          failedRepos += 1;
          if (!firstErr) firstErr = s.reason;
        }
      }

      // Publish settled PR rows, then hydrate remote PR reviews.
      nextPrs.sort((a, b) => PRQ_COLLATOR.compare(b.pr.updated_at ?? '', a.pr.updated_at ?? ''));
      prs = nextPrs;
      cappedRepos = nextCapped;
      missingRepos = failedRepos > 0;
      loaded = true;
      loading = false;

      const toProbe = nextPrs.slice(0, MAX_REVIEW_PROBES);
      const remoteTask = mapLimit(toProbe, 2, async (item): Promise<Review | null> => {
        if (mine !== seq || signal?.aborted) return null;
        try {
          return await api.bg.get<Review>(
            `/repos/${encodeURIComponent(item.repo.id)}/prs/${item.pr.number}/review`,
            signal,
          );
        } catch (e) {
          if (e instanceof ApiError && e.status === 404) return null;
          if (!signal?.aborted) {
            failedReviewProbes += 1;
            if (!firstReviewErr) firstReviewErr = e;
          }
          return null;
        }
      }).then((reviewResults) => {
        if (mine !== seq || signal?.aborted) return;
        const hydrated = nextPrs.slice();
        for (let i = 0; i < toProbe.length; i++) {
          hydrated[i] = { ...hydrated[i], review: reviewResults[i] ?? null };
        }
        prs = hydrated;
      });

      const [, nextLocal] = await Promise.all([remoteTask, localTask]);
      if (mine !== seq || signal?.aborted) return false;
      missingReviews = failedReviewProbes > 0;

      if (candidates.length > 0 && failedRepos === candidates.length && nextLocal.length === 0) {
        error = loadErrorText(firstErr);
        return false;
      }
      const errParts: string[] = [];
      if (failedRepos > 0) errParts.push(`${plural(failedRepos, 'repository')} couldn’t be reached.`);
      if (failedReviewProbes > 0) {
        errParts.push(
          `Couldn’t check AI review status for ${plural(failedReviewProbes, 'item')}${firstReviewErr ? ` (${loadErrorText(firstReviewErr)})` : ''}.`,
        );
      }
      error = errParts.join(' ');
      return failedRepos === 0 && failedReviewProbes === 0;
    } catch (e) {
      if (mine !== seq || signal?.aborted) return false;
      error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }

  let poller: Poller | null = null;
  const fresh = freshness(load);
  let lastWs: string | null | undefined;
  $effect(() => {
    const wsKey = ws.currentId ?? '';
    if (lastWs !== undefined && lastWs !== wsKey) {
      untrack(() => {
        seq += 1;
        repos = [];
        prs = [];
        localReviews = [];
        cappedRepos = 0;
        missingRepos = true;
        missingReviews = true;
        loaded = false;
        loading = true;
        error = '';
      });
    }
    lastWs = wsKey;
    if (!active) return;
    poller?.stop();
    poller = livePoll(fresh.run, POLL_MS, ['review_changed'], {
      immediate: fresh.start(wsKey, POLL_MS),
    });
    return () => poller?.stop();
  });

  // Header refresh button only — avoid queuing a duplicate load on mount.
  let seenTick = untrack(() => tick);
  $effect(() => {
    const t = tick;
    if (t === seenTick) return;
    seenTick = t;
    untrack(() => poller?.now());
  });

  const summary = $derived(
    summarizePrQueue({
      repos,
      prs,
      localReviews,
      limit: zoomed ? 30 : DEFAULT_BOX_ROW_LIMIT,
    }),
  );

  const hasData = $derived(loaded || summary.rows.length > 0);
  const unknown = $derived(!loaded && (loading || !!error));
  const statText = (n: number): string => (unknown ? '—' : String(n));
  const reviewProbesSampled = $derived(
    repos.length > MAX_REVIEW_PROBES || prs.length > MAX_REVIEW_PROBES,
  );
  $effect(() => onnote?.(hasData ? `${queueCount(summary.stats.openPrs, missingRepos || cappedRepos > 0)} open` : ''));
</script>

<!-- At rest a plain list; zoomed, the figures and each row's whole state. -->
<div class="prq">
  {#if zoomed}
  <div class="stats">
    <div class="stat" title={cappedRepos > 0 ? `Showing first ${PR_PAGE_SIZE} open PRs per repo (${plural(cappedRepos, 'repository')} reached the ${PR_PAGE_SIZE}-PR page cap)` : undefined}>
      <span class="n" class:warn={!unknown && summary.stats.openPrs > 0}>{queueCount(summary.stats.openPrs, missingRepos || cappedRepos > 0)}</span>
      <span class="l">{cappedRepos > 0 ? `open PRs (${PR_PAGE_SIZE}+ cap)` : 'open PRs'}</span>
    </div>
    <div class="stat" title={reviewProbesSampled ? `AI review status sampled across the latest ${MAX_REVIEW_PROBES} PRs and ${MAX_REVIEW_PROBES} repos` : undefined}>
      <span class="n" class:info={!unknown && summary.stats.reviewing > 0}>{queueCount(summary.stats.reviewing, missingRepos || missingReviews)}</span>
      <span class="l">{reviewProbesSampled ? `reviewing (top ${MAX_REVIEW_PROBES})` : 'reviewing'}</span>
    </div>
    <div class="stat">
      <span class="n">{statText(summary.stats.repos)}</span>
      <span class="l">repos</span>
    </div>
  </div>
  {/if}

  <LoadState
    what="PR review queue"
    variant="compact"
    loading={loading && !hasData}
    error={error || null}
    empty={summary.rows.length === 0}
    onretry={() => poller?.now()}
  >
    {#snippet emptyView()}
      <EmptyState
        icon="branch"
        title="No open PRs or reviews"
        body={repos.length === 0
          ? 'Add a repository in Git to track pull requests and AI reviews here.'
          : reviewProbesSampled
            ? `No open PRs or reviews in the first ${MAX_REVIEW_PROBES} checked repositories. Open Git for the full workspace.`
            : 'Nothing waiting for review across your workspace repositories.'}
      >
        <button class="btn small" onclick={() => router.go('git')}>Open Git</button>
      </EmptyState>
    {/snippet}

    <ul class="rows">
      {#each summary.rows as row (row.id)}
        <li>
          {#if !zoomed}
            <button class="prow plain" onclick={() => router.go(row.route)} title="{row.title}, {row.detail}, {row.badgeLabel}">
              <span class="title ellipsis" dir="auto">{row.title}</span>
              {#if row.badgeTone !== 'neutral'}<span class="state">{row.badgeLabel}</span>{/if}
              <span class="num">{row.prNumber ? `#${row.prNumber}` : 'local'}</span>
            </button>
          {:else}
          <button class="prow" onclick={() => router.go(row.route)} title={row.title}>
            <span class="ricon"><Icon name={row.kind === 'local-review' ? 'sparkle' : 'pr'} size={12} /></span>
            <span class="meta">
              <span class="title ellipsis">{row.title}</span>
              <span class="sub ellipsis">{row.detail}</span>
            </span>
            <Badge tone={row.badgeTone} label={row.badgeLabel} live={row.live} />
            {#if row.updatedAt}
              <span class="ago" title={fmtPrqTime(row.updatedAt)}>{rel(row.updatedAt, { compact: true })}</span>
            {/if}
            <span class="go" aria-hidden="true"><Icon name="chevronRight" size={12} /></span>
          </button>
          {/if}
        </li>
      {/each}
    </ul>

    <div class="foot-bar">
      <button class="foot" onclick={() => router.go('git')}>
        Open Git<Icon name="chevronRight" size={12} />
      </button>
      <span class="more">
        {[
          !zoomed && !unknown && summary.stats.reviewing > 0 ? `${queueCount(summary.stats.reviewing, missingRepos || missingReviews)} reviewing` : '',
          !zoomed && !unknown ? plural(summary.stats.repos, 'repo') : '',
          summary.truncatedCount > 0 ? `+${summary.truncatedCount} more` : '',
        ].filter(Boolean).join(', ')}
      </span>
    </div>
  </LoadState>
</div>

<style>
  .prq {
    display: flex;
    flex-direction: column;
    gap: 8px;
    height: 100%;
    min-height: 0;
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 0;
  }
  .stat {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    min-width: 0;
    padding: 2px 12px;
    border-inline-start: 1px solid var(--separator);
  }
  .stat:first-child {
    padding-inline-start: 2px;
    border-inline-start: none;
  }
  .n {
    font-size: var(--fs-xl);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1.1;
  }
  .n.info {
    color: var(--info);
  }
  .n.warn {
    color: var(--warning);
  }
  .l {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    min-height: 0;
    flex: 1;
  }
  .prow {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 6px 8px;
    border: none;
    background: transparent;
    color: var(--text);
    border-radius: var(--radius-s);
    cursor: pointer;
    text-align: start;
    font: inherit;
    font-size: var(--fs-s);
  }
  .prow:hover {
    background: var(--hover);
  }
  @media (pointer: coarse) {
    .prow { min-height: 44px; }
  }
  .plain .title { flex: 1; min-width: 0; }
  .state, .num {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ricon {
    display: inline-flex;
    color: var(--text-dim);
    flex: none;
  }
  .meta {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
  }
  .title {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ago {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    flex: none;
  }
  .go {
    display: inline-flex;
    color: var(--text-dim);
    opacity: 0;
    transition: opacity var(--dur-fast) ease-out;
    flex: none;
  }
  .prow:hover .go,
  .prow:focus-visible .go {
    opacity: 1;
  }
  .foot-bar {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .foot {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 2px 0;
    border: none;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .foot:hover {
    text-decoration: underline;
  }
  .more {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
