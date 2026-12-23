<script lang="ts">
  // History side tab → "All connections": single authorization-scoped cursor
  // query (`GET /db/history`) merged server-side, with windowed row rendering.
  import { onMount, untrack } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { api } from '../../lib/api/client';
  import type { DbHistoryEntry } from '../../lib/api/types';
  import { database } from '../../lib/stores/database.svelte';
  import { toastError } from '../../lib/toastError';
  import { stmtPreview } from '../../lib/database/sql-util';
  import { rel } from '../../lib/stores/now.svelte';
  import { plural } from '../../lib/plural';
  import { holdScroll } from '../../lib/scrollAnchor';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import {
    ALL_HISTORY_PER_CONN,
    buildAllHistoryPath,
    historyConnections,
    mergeNewestPage,
    type AllHistoryCursor,
    type AllHistoryPageResp,
    type AllHistoryRow,
  } from './history-all';

  let { search = '' }: { search?: string } = $props();

  let rows = $state.raw<AllHistoryRow[]>([]);
  let connList = $state.raw<{ id: string; name: string }[]>([]);
  let loading = $state(false);
  let loadingMore = $state(false);
  let error = $state<string | null>(null);
  let skipped = $state(0);
  let connId = $state('');
  let nextCursor = $state.raw<AllHistoryCursor | null>(null);
  let loadSeq = 0;
  let activeAc: AbortController | null = null;

  const lw = new ListWindow('.ha-row', { min: 40, overscan: 10 });
  const win = $derived(lw.range(rows.length));
  const visibleRows = $derived(rows.slice(win.start, win.end));

  async function load(append = false): Promise<void> {
    if (append && (!nextCursor || loading || loadingMore)) return;
    const seq = ++loadSeq;
    activeAc?.abort();
    const ac = (activeAc = new AbortController());
    if (append) loadingMore = true;
    else loading = true;
    error = null;
    try {
      const conns = historyConnections(database.connections, 50);
      const path = buildAllHistoryPath({
        connectionIds: conns.map((c) => c.id),
        connId: connId || undefined,
        search,
        cursor: append ? nextCursor : null,
        limit: ALL_HISTORY_PER_CONN,
      });
      const resp = await api.get<AllHistoryPageResp>(path, ac.signal);
      if (seq !== loadSeq || ac.signal.aborted) return;
      rows = append ? [...rows, ...resp.items] : resp.items;
      // A one-connection query answers with just that connection: keep the
      // dropdown listing every readable connection from the unscoped load.
      if (!append && !connId) connList = resp.connections;
      nextCursor = resp.next_cursor;
      skipped = resp.skipped;
      if (conns.length > 0 && resp.connections.length === 0 && rows.length === 0) {
        error = 'No connection’s history could be read.';
      }
    } catch (e) {
      if (seq !== loadSeq || ac.signal.aborted) return;
      error = e instanceof Error ? e.message : 'Couldn’t load query history.';
    } finally {
      if (seq === loadSeq) {
        loading = false;
        loadingMore = false;
      }
    }
  }

  let listEl = $state<HTMLElement>();
  /** A query ran somewhere (`db_history`): the newest page goes over the rows
   *  shown. Pages read with Load more, the filter and the scroll position stay,
   *  there is no loading state, and a failed read keeps the rows. */
  async function refreshNewest(): Promise<void> {
    if (loading || loadingMore) {
      setTimeout(() => void refreshNewest(), 500);
      return;
    }
    const seq = ++loadSeq;
    try {
      const resp = await api.get<AllHistoryPageResp>(buildAllHistoryPath({
        connectionIds: historyConnections(database.connections, 50).map((c) => c.id),
        connId: connId || undefined,
        search,
        cursor: null,
        limit: ALL_HISTORY_PER_CONN,
      }), undefined, { noDedupe: true });
      if (seq !== loadSeq) {
        // Load more took over, and it reads only older rows.
        if (loadingMore) void refreshNewest();
        return;
      }
      const merged = mergeNewestPage(rows, resp);
      await holdScroll(listEl, '.ha-row', () => {
        rows = merged.rows;
        if (!merged.keptOlder) nextCursor = resp.next_cursor;
        if (!connId) connList = resp.connections;
        skipped = resp.skipped;
        error = null;
      });
    } catch {
      /* keep the rows; the next query or reconnect reads again */
    }
  }
  useResourceSync({ kinds: ['db_history'], refetch: refreshNewest, debounceMs: 1_000, maxWaitMs: 4_000 });

  onMount(() => {
    void load(false);
    return () => activeAc?.abort();
  });

  // Reload from server when search or connection scope changes after mount.
  let initialized = false;
  $effect(() => {
    void connId;
    void search;
    if (!initialized) {
      initialized = true;
      return;
    }
    const t = setTimeout(() => void untrack(() => load(false)), 160);
    return () => clearTimeout(t);
  });

  let openReqId = 0;
  async function open(h: AllHistoryRow): Promise<void> {
    const reqId = typeof openReqId === 'number' ? ++openReqId : 0;
    const isLatest = () => typeof openReqId !== 'number' || reqId === openReqId;
    try {
      let statement = h.statement;
      if (h.statement_len != null) {
        statement = (await api.get<DbHistoryEntry>(`/connections/${encodeURIComponent(h.connection_id)}/db/history/${encodeURIComponent(h.id)}`)).statement;
      }
      if (!isLatest()) return;
      if (database.selectedConnId !== h.connection_id) await database.openConnection(h.connection_id);
      if (isLatest() && database.selectedConnId === h.connection_id) database.newTab(statement);
    } catch (e) {
      if (isLatest()) toastError('Couldn’t open this history entry', e);
    }
  }
</script>

<div class="ha-bar">
  <select class="input ha-conn" bind:value={connId} aria-label="Show history of" title="Show history of one connection or all">
    <option value="">All connections</option>
    {#each connList as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
  </select>
  <button class="icon-btn" type="button" onclick={() => void load(false)} disabled={loading} aria-label="Refresh history" title="Refresh history"><Icon name="refresh" size={12} /></button>
</div>
{#if skipped > 0 && connList.length > 0}
  <p class="ha-note">{plural(skipped, 'connection')} could not be read and {skipped === 1 ? 'is' : 'are'} not listed.</p>
{/if}
<LoadState what="query history" variant="compact" {loading} {error} empty={rows.length === 0 && !search.trim() && !connId} onretry={() => void load(false)}>
  {#snippet emptyView()}<EmptyState icon="clock" title="No query history yet" body="Queries you run on any connection show up here." />{/snippet}
  {#if rows.length === 0}
    <EmptyState icon="search" title="No matches" body="No history matches this filter." />
  {:else}
    <div class="ha-list" bind:this={listEl} {@attach lw.attach}>
      {#if win.top > 0}<div style="height: {win.top}px" aria-hidden="true"></div>{/if}
      {#each visibleRows as h (h.connection_id + h.id)}
        <button class="ha-row" class:bad={!h.ok} onclick={() => void open(h)} title={h.error ? stmtPreview(h.error, 1000) : stmtPreview(h.statement, 1000)} data-testid="db-history-all-row">
          <span class="ha-dot" class:ok={h.ok}></span>
          <span class="ha-main">
            <span class="ha-stmt mono" dir="ltr">{stmtPreview(h.statement)}</span>
            <span class="ha-meta">{h.connName} · {h.ok ? `${h.row_count}r` : 'err'} · {rel(h.created_at, { compact: true })}</span>
          </span>
        </button>
      {/each}
      {#if win.bottom > 0}<div style="height: {win.bottom}px" aria-hidden="true"></div>{/if}
    </div>
    {#if nextCursor}
      <button class="ha-more" type="button" onclick={() => void load(true)} disabled={loadingMore}>
        {loadingMore ? 'Loading history…' : 'Load more'}
      </button>
    {/if}
  {/if}
</LoadState>

<style>
  .ha-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 6px 6px;
  }
  .ha-conn {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-s);
  }
  .ha-note {
    margin: 0;
    padding: 0 8px 6px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .ha-row {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    cursor: pointer;
    color: var(--text);
    text-align: start;
    padding: 4px 8px;
  }
  .ha-row:hover {
    background: var(--hover);
  }
  .ha-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-exited);
    flex-shrink: 0;
  }
  .ha-dot.ok {
    background: var(--status-working);
  }
  .ha-main {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
  }
  .ha-stmt,
  .ha-meta {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ha-stmt {
    font-size: var(--fs-xs);
  }
  .ha-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ha-list {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .ha-more {
    display: block;
    width: calc(100% - 16px);
    margin: 6px 8px 8px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: center;
  }
  .ha-more:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
  .ha-more:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
</style>
