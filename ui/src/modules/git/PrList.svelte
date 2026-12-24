<script lang="ts" module>
  import { getCollator } from '../../lib/intlCache';
  const AUTHOR_COLLATOR = getCollator();
</script>

<script lang="ts">
  // PR list — the PR workspace's list pane (ListPane: "Pull requests" count,
  // + New, ⋯ = Sort / Refresh), or with `table` the whole page: one toolbar
  // row over the table (PrTable). Search takes free text + qualifiers
  // (pr-query.ts) beside the Filters menu, "Needs you" first in the pane
  // (prStatus.needsYou), lazy +/- counts per visible row, multi-select
  // "Open N together", and a quiet background refresh every 2 minutes that
  // never resets scroll, selection or the search.
  import { api, ApiError } from '../../lib/api/client';
  import type { GitAccount, PrChecksResp, PrListResp, PrState, PrSummary } from '../../lib/api/types';
  import { myGitHandles } from './myGitHandles.svelte';
  import { router } from '../../lib/router.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import CreatePr from './CreatePr.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SelectionBar from '../../lib/components/side/SelectionBar.svelte';
  import { ListSelection } from '../../lib/listSelection.svelte';
  import { gitPhoneMenu } from './gitPhoneMenu.svelte';
  import { invalidatePr, prListCache, prListKey } from './pr-cache';
  import { accountCause, ciOf, groupPrs, hasClientFilter, isMine, matchesPr, mergeRefreshed, parsePrQuery, patchedRow, sortPrs, SORT_LABEL, type PrGroup } from './pr-query';
  import { needsYou } from './prStatus';
  import { prWorkspace } from './prWorkspaceStore.svelte';
  import SideSection from '../../lib/components/side/SideSection.svelte';
  import { PrStatsLoader } from './pr-stats.svelte';
  import PrListRow from './PrListRow.svelte';
  import PrTable from './PrTable.svelte';
  import { PrChecksQueue } from './prTableChecks';
  import type { PrRowAction } from './prTable';
  import PrQuickFilters from './PrQuickFilters.svelte';
  import { CLEARED_FILTERS, DEFAULT_PREFS, activeFilters, authorItems, filterItems, listToken, prListUrl, readPrefs, sortItems, writePrefs, type PrListPrefs } from './pr-list-prefs';
  import { tick, untrack } from 'svelte';
  import { latestOnly } from '../../lib/latest';
  import { checksAskedAt, checksFailed, ciRecheck, getCachedPrChecks, noteChecksAsked, noteChecksFailed, prChecksKey } from './prChecksCache';
  import { mapLimit, pollWhileVisible } from '../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();

  interface Props {
    repoId: string;
    /** Highlighted row (the PR shown beside the list). */
    activeNumber?: number | null;
    /** Rows with an open tab in the workspace (a small dot). */
    openNumbers?: number[];
    /** The list is the page: 'wide' = the table with its own toolbar row, 'stack' = a phone. */
    table?: 'wide' | 'stack' | null;
    /** Click = foreground; ⌘/Ctrl-click = background tab; `ask` = the table row's button. Absent → route to the PR. */
    onopen?: (pr: PrSummary, opts: { background: boolean; ask?: PrRowAction }) => void;
    /** "Open N together". */
    onopenmany?: (prs: PrSummary[]) => void;
    /** A fresher copy of one PR (the detail pane's read) — merged into its row. */
    patch?: PrSummary | null;
    /** The rows in list order, once per repo when they first load. */
    onfirst?: (prs: PrSummary[]) => void;
    /** The repository has no pull request at all (every state, no filter): the page's EmptyState takes over. */
    onempty?: () => void;
  }
  let { repoId, activeNumber = null, openNumbers = [], table = null, onopen, onopenmany, patch = null, onfirst, onempty }: Props = $props();

  const PER_PAGE = 50;
  const REFRESH_MS = 2 * 60_000;

  // ── Per-repo preferences (sort, state, filters) ──────────
  let prefs = $state<PrListPrefs>({ ...DEFAULT_PREFS });
  let prefsFor = '';
  $effect.pre(() => {
    if (prefsFor !== repoId) {
      prefsFor = repoId;
      prefs = readPrefs(repoId);
    }
  });
  function setPrefs(p: Partial<PrListPrefs>): void {
    prefs = { ...prefs, ...p };
    writePrefs(repoId, prefs);
  }

  // ── Search (debounced parse; `is:` overrides the state chips) ───────────
  let query = $state('');
  let searchEl = $state<HTMLInputElement | null>(null);
  let parsedSource = $state('');
  $effect(() => {
    const v = query;
    const t = setTimeout(() => (parsedSource = v), v === '' ? 0 : 180);
    return () => clearTimeout(t);
  });
  const parsed = $derived(parsePrQuery(parsedSource));
  const effState: PrState = $derived(parsed.state ?? prefs.state);
  /** The server list: the state, or the "review requested from you" one. */
  const review = $derived(prefs.review && (!parsed.state || parsed.state === 'open'));
  const listTok = $derived(listToken(effState, review));

  // ── Data ─────────────────────────────────────────────────────────────────
  let prs: PrSummary[] = $state.raw([]);
  /** Rows the last page-1 read returned (a refresh replaces exactly those). */
  let page1Count = 0;
  let page = $state(1);
  let hasMore = $state(false);
  let loadingMore = $state(false);
  let loading = $state(true);
  let refreshing = $state(false);
  let lastUpdated = $state(0);
  let error = $state('');
  /** A failed "Load more" — inline beside the button, never wipes the rows. */
  let moreError = $state('');
  let errorCause = $state('The provider is unreachable.');
  let createOpen = $state(false);
  let retryRev = $state(0);
  let loadRevision = 0;
  let lastRetryRev = 0;

  function causeOf(e: unknown): string {
    const msg = e instanceof Error ? e.message : '';
    // A forge quota refusal comes back as a 502 "<provider> rate limited — retry in Ns" (otto-git providers/client.rs).
    if (/\brate limited\b/i.test(msg)) return 'The provider rate-limited this request.';
    return accountCause(msg) ?? (e instanceof ApiError && (e.status === 401 || e.status === 403)
      ? 'The provider rejected the credentials.'
      : e instanceof ApiError && e.status === 404
        ? 'The repository wasn’t found on the provider.'
        : 'The provider is unreachable.');
  }
  /** The cause, then git's own words — unless the cause already says it all. */
  const failText = (cause: string, raw: string): string => (accountCause(raw) ? cause : `${cause} ${raw}`);

  $effect(() => {
    const id = repoId;
    const st = listTok;
    void retryRev;
    const revision = ++loadRevision;
    let active = true;
    loadingMore = false;
    refreshing = false;
    error = '';
    refreshError = '';
    lastUpdated = 0;
    moreError = '';
    selection.stop();
    // Stale-while-revalidate: paint the last answer at once; a fresh one
    // (<45 s, not a Retry) needs no request at all.
    const key = prListKey(id, st, 1);
    const hit = prListCache.get(key);
    if (hit) {
      prs = hit.value.items;
      page1Count = hit.value.items.length;
      hasMore = hit.value.has_more;
      page = 1;
      loading = false;
      if (hit.fresh && retryRev === lastRetryRev) {
        untrack(() => (lastUpdated ||= Date.now()));
        return () => {
          active = false;
          if (loadRevision === revision) loadRevision++;
        };
      }
      refreshing = true;
    } else {
      prs = [];
      hasMore = false;
      loading = true;
    }
    lastRetryRev = retryRev;
    void api
      .get<PrListResp>(prListUrl(id, st, 1, PER_PAGE))
      .then((r) => {
        if (!active) return;
        prListCache.set(key, r);
        // While the cached first page was visible, Load more could already
        // have appended page two. Revalidate only the rows we read.
        prs = hit ? mergeRefreshed(prs, r.items, page1Count) : r.items;
        page1Count = r.items.length;
        if (!hit || page === 1) hasMore = r.has_more;
        if (!hit) page = 1;
        lastUpdated = Date.now();
      })
      .catch((e) => {
        if (!active) return;
        if (hit) {
          // Keep the cached rows, but tell the user revalidation failed with Retry.
          refreshError = failText(causeOf(e), loadErrorText(e));
          return;
        }
        prs = [];
        hasMore = false;
        error = e instanceof Error && e.message ? e.message : 'Couldn’t load pull requests.';
        errorCause = causeOf(e);
        // A missing token: name the account it belongs to.
        const msg = error;
        if (/token missing/i.test(msg)) {
          void api
            .get<GitAccount[]>('/git/accounts')
            .then((accs) => {
              if (active) errorCause = accountCause(msg, (aid) => accs.find((a) => a.id === aid)?.label || undefined) ?? errorCause;
            })
            .catch(() => {});
        }
      })
      .finally(() => {
        if (active) { loading = false; refreshing = false; }
      });
    return () => {
      active = false;
      if (loadRevision === revision) loadRevision++;
    };
  });

  /** Re-read page 1 in place: rows from later pages stay, scroll/selection/
   *  search untouched. `manual` skips the cache and surfaces a failure. */
  async function refresh(manual: boolean): Promise<void> {
    if (refreshing || loading || error) {
      if (manual && error) retryRev++;
      return;
    }
    const revision = loadRevision;
    const st = listTok;
    refreshing = true;
    try {
      if (manual) prListCache.delete(prListKey(repoId, st, 1));
      const r = await api.get<PrListResp>(prListUrl(repoId, st, 1, PER_PAGE) + (manual ? '&fresh=true' : ''));
      if (revision !== loadRevision) return;
      prListCache.set(prListKey(repoId, st, 1), r);
      prs = mergeRefreshed(prs, r.items, page1Count);
      page1Count = r.items.length;
      if (page === 1) hasMore = r.has_more;
      lastUpdated = Date.now();
      // Checks finish without the list noticing: ask again about a few rows,
      // or about every known one when a person asked (the `fresh` list read
      // above dropped the answers the daemon kept, the checks with it).
      void loadCi(manual ? prs.filter((p) => p.state === 'open' && p.ci_status) : ciRecheck(prs, askedAt), true);
    } catch (e) {
      if (manual && revision === loadRevision) {
        moreError = '';
        // Keep the rows; say why the refresh failed under the toolbar.
        refreshError = failText(causeOf(e), loadErrorText(e));
      }
    } finally {
      if (revision === loadRevision) refreshing = false;
    }
  }
  let refreshError = $state('');
  $effect(() => {
    if (lastUpdated) refreshError = '';
  });

  // Quiet background refresh: every 2 min while visible (pollWhileVisible
  // pays a tick missed while hidden on return), plus on window focus when the
  // last read is older than that.
  $effect(() => {
    void repoId;
    const due = () => Date.now() - untrack(() => lastUpdated) >= REFRESH_MS - 1000;
    const poller = pollWhileVisible(async () => {
      if (due()) await refresh(false);
    }, { ms: REFRESH_MS, immediate: false });
    const stopSync = syncPollerWithPageActive(poller, isPageActive);
    const onFocus = () => {
      if (isPageActive() && due()) void refresh(false);
    };
    window.addEventListener('focus', onFocus);
    return () => {
      stopSync();
      poller.stop();
      window.removeEventListener('focus', onFocus);
    };
  });

  async function loadMore(): Promise<void> {
    if (loadingMore || !hasMore) return;
    const revision = loadRevision;
    loadingMore = true;
    moreError = '';
    try {
      const next = page + 1;
      const r = await api.get<PrListResp>(prListUrl(repoId, listTok, next, PER_PAGE));
      if (revision !== loadRevision) return;
      const seen = new Set(prs.map((p) => p.number));
      prs = [...prs, ...r.items.filter((p) => !seen.has(p.number))];
      hasMore = r.has_more;
      page = next;
    } catch (e) {
      if (revision !== loadRevision) return;
      moreError = loadErrorText(e);
    } finally {
      if (revision === loadRevision) loadingMore = false;
    }
  }

  // The detail pane read a fresher copy: fold its summary fields into the row.
  let appliedPatch: PrSummary | null = null;
  $effect(() => {
    const p = patch;
    if (!p || p === appliedPatch || loading) return;
    // Apply each detail event once. A later page refresh owns its newer head.
    appliedPatch = p;
    untrack(() => patchRow(p));
  });
  function patchRow(p: PrSummary): void {
    const i = prs.findIndex((r) => r.number === p.number);
    if (i < 0) return;
    const row = prs[i];
    const scope = review ? 'open' : effState;
    const leftQueue = scope !== 'all' && p.state !== scope;
    const next = patchedRow(row, p);
    if (!leftQueue && JSON.stringify(next) === JSON.stringify(row)) return;
    const copy = prs.slice();
    if (leftQueue) {
      copy.splice(i, 1);
      if (i < page1Count) page1Count--;
    } else copy[i] = next;
    prs = copy;
    const key = prListKey(repoId, listTok, 1);
    const cached = prListCache.get(key);
    if (cached?.value.items.some(it => it.number === next.number)) {
      prListCache.set(key, {
        ...cached.value,
        items: leftQueue ? cached.value.items.filter(it => it.number !== next.number)
          : cached.value.items.map(it => it.number === next.number ? next : it),
      });
    }
  }

  // ── Identity ("Authored by you") ────────────────────────────────────────
  myGitHandles.load();
  const myHandles = $derived(myGitHandles.handles);

  // ── Lazy +/- counts ─────────────────────────────────────────────────────
  let stats = $state.raw<PrStatsLoader | null>(null);
  $effect(() => {
    const l = new PrStatsLoader(repoId);
    stats = l;
    return () => l.dispose();
  });
  const sizeOf = (p: PrSummary): number | null => {
    const s = stats?.get(p);
    return s ? s.add + s.del : null;
  };
  const anyStats = $derived(stats ? stats.stats.size > 0 : false);

  // ── View: filter → sort → group ─────────────────────────────────────────
  const candidates = $derived.by(() => {
    const q = { ...parsed, ci: null };
    if (parsed.ci && prefs.ci && parsed.ci !== prefs.ci) return [];
    const pf = prefs;
    const handles = myHandles;
    return prs.filter((p) => {
      if (!matchesPr(p, q, handles)) return false;
      if (pf.draft === 'hide' && p.draft) return false;
      if (pf.draft === 'only' && !p.draft) return false;
      if (pf.author && p.author !== pf.author) return false;
      if (pf.mine && !isMine(p, handles)) return false;
      return true;
    });
  });
  const ciFilter = $derived(parsed.ci ?? prefs.ci);
  const visible = $derived(ciFilter ? candidates.filter(p => ciOf(p) === ciFilter) : candidates);

  // Real list summaries omit checks. Fetch only on request: one /checks can
  // cost several forge requests. Unknown (failed) probes remain retryable.
  const ciMissing = $derived(ciFilter ? candidates.filter(p => !p.ci_status) : []);
  const ciFailed = $derived(ciFilter ? candidates.filter(p => p.ci_status === 'unknown') : []);
  const ciBatch = $derived(ciMissing.slice(0, 8));
  let lastRetried = 0;
  const askedAt = (p: PrSummary): number => checksAskedAt(prChecksKey(repoId, p.number, p.head_sha));
  const ciReads = latestOnly();
  let ciBusy = $state(false);
  $effect(() => {
    void repoId; void prefs; void parsed; void retryRev;
    ciBusy = false;
    return () => ciReads.cancel();
  });
  async function retryCi(): Promise<void> {
    // Move through the failures even if some PRs stay unreadable.
    const next = ciFailed.findIndex(p => p.number === lastRetried) + 1;
    const batch = [...ciFailed.slice(next), ...ciFailed.slice(0, next)].slice(0, 8);
    lastRetried = batch.at(-1)?.number ?? 0;
    await loadCi(batch);
  }
  /** `quiet`: a re-check behind the rows; a failed one keeps what is shown. */
  async function loadCi(batch = ciBatch, quiet = false): Promise<void> {
    if (ciBusy || !batch.length) return;
    const id = repoId;
    const ticket = ciReads.begin();
    ciBusy = !quiet;
    try {
      await mapLimit(batch, 2, async p => {
        if (!ticket.current) return;
        let state = 'unknown', recount = false;
        try {
          const key = prChecksKey(id, p.number, p.head_sha);
          const cached = !p.ci_status && p.head_sha && getCachedPrChecks(key);
          if (!cached) noteChecksAsked(key);
          const data = cached || await api.bg.get<PrChecksResp>(`/repos/${id}/prs/${p.number}/checks`, ticket.signal);
          state = data.ci.state;
          recount = noteChecksFailed(key, data.ci.failed);
        } catch { if (quiet && p.ci_status) return; /* else show unavailable count and Retry below */ }
        // A newer list or detail read replaces the row object, invalidating
        // the probe even when the PR number didn't change.
        if (ticket.current && prs.includes(p) && (p.ci_status !== state || recount)) prs = prs.map(row => row === p ? { ...p, ci_status: state } : row);
      });
    } finally {
      if (ticket.current) ciBusy = false;
    }
  }
  const needs = (p: PrSummary): boolean => needsYou(p, isMine(p, myHandles));
  // The wide table keeps the chosen order; the pane and a phone lead with "Needs you".
  const groups: PrGroup[] = $derived(groupPrs(sortPrs(visible, prefs.sort, sizeOf), table === 'wide' ? () => false : needs));
  const flat = $derived(groups.flatMap((g) => g.items));
  // The table's Checks column: open rows on screen ask for theirs, a few at a time.
  const checksQueue = new PrChecksQueue(() => prs, askedAt, (batch) => loadCi(batch, true));
  $effect(() => () => checksQueue.dispose());
  $effect(() => {
    void prs;
    if (table && !ciBusy) untrack(() => void checksQueue.kick());
  });
  const watchRow = (pr: PrSummary) => (el: Element): (() => void) => {
    const offs = [checksQueue.observe(pr.number)(el), stats?.observe(pr)(el)];
    return () => offs.forEach((off) => off?.());
  };
  let firstFor = '';
  $effect(() => {
    if (!onfirst || flat.length === 0 || firstFor === repoId) return;
    firstFor = repoId;
    const rows = flat;
    untrack(() => onfirst?.(rows));
  });
  const activeFilterCount = $derived(activeFilters(prefs));
  const filtering = $derived(hasClientFilter(parsed) || activeFilterCount > 0);
  const openSet = $derived(new Set(openNumbers));

  $effect(() => {
    if (!loading && !refreshing && !refreshError && !hasMore && !error && prs.length === 0 && effState === 'all' && !review) untrack(() => onempty?.());
  });

  // The page's "Pull requests 4": only a complete open list says how many.
  $effect(() => {
    if (loading || error || hasMore || listTok !== 'open') return;
    const id = repoId, n = prs.length;
    untrack(() => prWorkspace.setOpenCount(id, n));
  });
  const hasHandles = $derived(myHandles.size > 0 || prs.some((p) => p.is_mine));
  /** Counts on the quick filters, from the rows loaded so far (0 = not shown). */
  const quickCounts = $derived({
    review: review ? prs.length : effState === 'open' ? prs.filter((p) => p.asks_me).length : 0,
    failing: prs.filter((p) => ciOf(p) === 'failing').length,
  });

  // ── Menus ───────────────────────────────────────────────────────────────
  const paneMenu = (): MenuItem[] => [
    { label: `Sort: ${SORT_LABEL[prefs.sort]}`, icon: 'swap', children: sortItems(prefs, anyStats, setPrefs) },
    { label: 'Refresh', icon: 'refresh', hint: lastUpdated ? `updated ${rel(lastUpdated)}` : undefined, disabled: refreshing, action: () => void refresh(true) },
    ...gitPhoneMenu.items(),
  ];

  const toolbarMenu = (e: MouseEvent): void => ctxMenu.showAt(e.currentTarget as HTMLElement, paneMenu(), { align: 'end' });

  function filterMenu(e: MouseEvent): void {
    const trigger = e.currentTarget as HTMLElement;
    const authors = [...new Set(prs.map((p) => p.author).filter(Boolean))].sort(AUTHOR_COLLATOR.compare);
    const pickAuthor = () =>
      ctxMenu.showAt(trigger, authorItems(prefs, authors, setPrefs), {
        filter: authors.length > 8,
        filterPlaceholder: 'Filter authors…',
        maxVisible: 40,
        align: 'end',
      });
    ctxMenu.show(e, filterItems({ ...prefs, review, state: review ? 'open' : effState }, {
      hasHandles, authors, pickAuthor,
      stateLocked: parsed.state !== null, reviewLocked: !!parsed.state && parsed.state !== 'open',
    }, setPrefs));
  }

  // ── Opening + selection ─────────────────────────────────────────────────
  const selection = new ListSelection();
  const visibleIds = $derived(flat.map((pr) => String(pr.number)));
  $effect(() => {
    const visibleSet = new Set(visibleIds);
    untrack(() => selection.prune((id) => visibleSet.has(id)));
  });

  function open(pr: PrSummary, background: boolean, ask?: PrRowAction): void {
    if (onopen) onopen(pr, { background, ask });
    else router.go(`git/${repoId}/pr/${pr.number}`);
  }

  function toggleSelect(pr: PrSummary, shift: boolean): void {
    selection.start();
    selection.click({ shiftKey: shift }, String(pr.number), visibleIds);
  }

  function onRowClick(e: MouseEvent, pr: PrSummary): void {
    // While picking several, a click (a tap) adds or removes the row.
    if (e.shiftKey || (selection.active && !e.metaKey && !e.ctrlKey)) {
      e.preventDefault();
      toggleSelect(pr, e.shiftKey);
      return;
    }
    open(pr, e.metaKey || e.ctrlKey);
  }

  function openSelected(): void {
    const rows = flat.filter((p) => selection.has(String(p.number)));
    if (rows.length === 0) return;
    if (onopenmany) onopenmany(rows);
    else if (onopen) rows.forEach((p, i) => onopen(p, { background: i > 0 }));
    else open(rows[0], false);
    selection.stop();
  }

  // The pane walks the rows (use:listNav on .tr-main); ⌘Enter opens one in the background.
  function bgOpenKey(list: HTMLElement): () => void {
    list.addEventListener('keydown', onListKey);
    return () => list.removeEventListener('keydown', onListKey);
  }
  function onListKey(e: KeyboardEvent): void {
    if (e.key !== 'Enter' || !(e.metaKey || e.ctrlKey)) return;
    const n = Number((e.target as HTMLElement).closest<HTMLElement>('[data-pr]')?.dataset.pr);
    const pr = flat.find((p) => p.number === n);
    if (pr) {
      e.preventDefault();
      open(pr, true);
    }
  }
  function clearSearch(): void {
    query = '';
    parsedSource = '';
  }
  function showAll(): void {
    clearSearch();
    setPrefs({ ...CLEARED_FILTERS, state: 'all' });
  }
  function doneSelecting(): void {
    selection.stop();
    searchEl?.focus();
  }
</script>

{#snippet selBar()}
  <SelectionBar count={selection.size} total={visibleIds.length} noun="pull request"
    onall={() => selection.all(visibleIds)} onclear={() => selection.clear()} ondone={doneSelecting}
    action={{ label: selection.size ? `Open ${selection.size} together` : 'Open together', onclick: openSelected }} />
{/snippet}

{#snippet quickFilters()}
  <PrQuickFilters {prefs} state={parsed.state} {setPrefs} mine={hasHandles || prefs.mine} counts={quickCounts} segmented={table === 'wide'} />
{/snippet}

<ListPane
  head={table !== 'wide'}
  filterRow={table === 'wide' ? undefined : quickFilters}
  count={loading || error ? null : visible.length}
  primary={{ icon: 'plus', label: 'New pull request', onclick: () => (createOpen = true) }}
  menu={paneMenu}
  selection={selection.active ? selBar : undefined}
  {loading}
  error={error ? failText(errorCause, error) : null}
  onretry={() => retryRev++}
  rows=".tr-main"
  testid="pr-list"
>
  {#snippet searchRow()}
    <div class="pr-search-row" class:wide={table === 'wide'}>
      <div class="side-search pr-search-field">
      <Icon name="search" size={14} />
      <input
        bind:this={searchEl}
        dir="auto"
        class="pr-search"
        type="search"
        bind:value={query}
        placeholder="Find a pull request"
        aria-label="Filter pull requests"
        title="Text, #number, author:, label:, base:, head:, is:open|merged|declined|draft|mine, ci:failing"
        onkeydown={(e) => {
          if (e.isComposing) return;
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            parsedSource = query;
            void tick().then(() => {
              if (!loading) searchEl?.closest('.side-list')?.querySelector<HTMLButtonElement>('.pr-row .tr-main')?.focus();
            });
          }
          if (e.key === 'Escape' && query) {
            e.stopPropagation();
            e.preventDefault();
            clearSearch();
          }
        }}
      />
      </div>
      <button class="icon-btn pr-filters" class:on={activeFilterCount > 0} aria-haspopup="menu" onclick={filterMenu}
        title={activeFilterCount > 0 ? `${plural(activeFilterCount, 'filter')} on` : 'Filter pull requests'}
        aria-label={activeFilterCount > 0 ? `Filters (${activeFilterCount} on)` : 'Filters'}>
        <Icon name="filter" size={14} />
        {#if activeFilterCount > 0}<span class="pr-badge">{activeFilterCount}</span>{/if}
      </button>
      {#if table === 'wide'}
        {@render quickFilters()}
        <span class="grow"></span>
        <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="Pull requests actions" title="More" data-testid="pr-list-more" onclick={toolbarMenu}><Icon name="more" size={16} /></button>
        <button type="button" class="btn" onclick={() => (createOpen = true)}><Icon name="plus" size={14} /> New pull request</button>
      {/if}
    </div>
  {/snippet}

  <!-- Always mounted: a status region inserted with its text is usually silent. -->
  <div class="pr-refresh-err" role="status" class:empty={!refreshError}>
    {#if refreshError}
      <span class="pr-refresh-msg" title={refreshError}>
        {lastUpdated ? `Last refreshed ${rel(lastUpdated)}` : 'Showing cached list'} · Couldn’t refresh
      </span>
      <button type="button" class="btn small ghost" disabled={refreshing} onclick={() => void refresh(true)}>Retry</button><!-- ui-guards: allow -->
    {/if}
  </div>

  <div class="pr-nomatch" class:empty={!ciBatch.length} role="status">
    {#if ciBatch.length}
      <span class="dim">CI not loaded for {ciMissing.length}</span>
      <button class="btn small" disabled={ciBusy} onclick={() => void loadCi()}>
        {ciBusy ? 'Checking…' : `Load CI for ${ciBatch.length}`}
      </button>
    {/if}
  </div>
  {#if ciFailed.length}
    <LoadState variant="compact" what={`CI for ${plural(ciFailed.length, 'pull request')}`}
      error="The provider didn’t return a status." loading={ciBusy} empty onretry={retryCi} />
  {/if}
  {#if prs.length === 0 && hasMore}
    <div class="pr-nomatch"><span class="dim">No matches on the pages loaded so far.</span></div>
  {:else if prs.length === 0 && review}
    <EmptyState icon="eye" title="No reviews requested from you" body="No open pull request asks you for a review right now."
      actionLabel="Show every pull request" actionIcon="pr" onaction={showAll} />
  {:else if prs.length === 0}
    <div class="pr-nomatch">
      <span class="dim">No {effState} pull requests.</span>
      <button class="btn small ghost" onclick={showAll}>Show every state</button>
    </div>
  {:else}
    <div class="pr-rows" role={table ? undefined : 'list'} aria-label={table ? undefined : 'Pull requests'} {@attach bgOpenKey}>
      {#snippet rows(items: PrSummary[], strong: boolean)}
        {#each items as pr (pr.number)}
          <PrListRow
            {pr}
            stat={stats?.get(pr) ?? null}
            active={!selection.active && activeNumber === pr.number}
            selected={selection.has(String(pr.number))}
            needs={strong}
            openTab={openSet.has(pr.number)}
            observe={stats ? stats.observe(pr) : null}
            ontoggle={(shift) => toggleSelect(pr, shift)}
            onrowclick={(e) => onRowClick(e, pr)}
            onopen={(background) => open(pr, background)}
          />
        {/each}
      {/snippet}
      <!-- Headings only when something needs you: "Needs you", then the rest. -->
      {#if table && visible.length > 0}
        <PrTable {groups} stack={table === 'stack'} {activeNumber} openNumbers={openSet} selecting={selection.active} selected={(pr) => selection.has(String(pr.number))}
          mine={(pr) => isMine(pr, myHandles)} stat={(pr) => stats?.get(pr) ?? null} failed={(pr) => checksFailed(prChecksKey(repoId, pr.number, pr.head_sha))}
          observe={watchRow} ontoggle={toggleSelect} onrowclick={onRowClick} onopen={open} />
      {/if}
      {#each table ? [] : groups as g (g.id)}
        {#if g.id === 'all'}
          {@render rows(g.items, false)}
        {:else}
          <SideSection title={g.label} count={g.items.length}>{@render rows(g.items, g.id === 'needs')}</SideSection>
        {/if}
      {/each}
      {#if visible.length === 0 && !ciBatch.length && !ciFailed.length && !ciBusy}
        <div class="pr-nomatch">
          <span class="dim">No pull request matches {query.trim() ? `“${query.trim()}”` : 'these filters'}.</span>
          {#if query.trim()}<button class="btn small ghost" onclick={clearSearch}>Clear search</button>{/if}
          {#if activeFilterCount > 0}
            <button class="btn small ghost" onclick={() => setPrefs({ ...CLEARED_FILTERS })}>Clear filters</button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  {#if hasMore}
    <div class="pr-more">
      {#if moreError}
        <LoadState variant="compact" what="more pull requests" error={moreError} loading={loadingMore} empty onretry={loadMore} />
      {:else}
        <button class="btn small" disabled={loadingMore} onclick={loadMore}>
          {loadingMore ? 'Loading more pull requests…' : 'Load more'}
        </button>
      {/if}
      {#if filtering}<span class="dim pr-more-hint">Search covers the {prs.length} loaded</span>{/if}
    </div>
  {/if}
</ListPane>

{#if createOpen}
  <CreatePr
    {repoId}
    onclose={() => (createOpen = false)}
    oncreated={(pr) => {
      createOpen = false;
      invalidatePr(repoId);
      retryRev++;
      if (onopen) onopen(pr, { background: false });
      else router.go(`git/${repoId}/pr/${pr.number}`);
    }}
  />
{/if}

<style>
  .pr-search-row {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .pr-search-field {
    flex: 1;
  }
  .pr-search-row.wide { flex-wrap: wrap; gap: 8px; }
  .wide .pr-search-field { flex: 0 1 300px; }
  .pr-filters {
    position: relative;
    flex: none;
  }
  .pr-filters.on {
    color: var(--accent-text);
  }
  .pr-badge {
    position: absolute;
    inset-block-start: -2px;
    inset-inline-end: -2px;
    min-width: 14px;
    height: 14px;
    padding: 0 4px;
    border-radius: 999px;
    background: var(--accent-solid);
    color: var(--accent-contrast);
    font-size: var(--fs-xs);
    line-height: 14px;
    text-align: center;
  }
  .pr-nomatch.empty,
  .pr-refresh-err.empty {
    padding: 0;
  }
  .pr-refresh-err {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 12px;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .pr-refresh-msg {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pr-rows {
    display: flex;
    flex-direction: column;
  }
  .pr-nomatch {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 14px 8px;
    font-size: var(--fs-s);
  }
  .pr-more {
    display: flex;
    align-items: center;
    justify-content: center;
    flex-wrap: wrap;
    gap: 10px;
    margin-top: 10px;
  }
  .pr-more-hint {
    font-size: var(--fs-xs);
  }
</style>
