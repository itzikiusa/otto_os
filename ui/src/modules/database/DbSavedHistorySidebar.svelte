<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Saved Queries + Query History sidebar body extracted from DatabasePage.svelte.
  import { focusOnMount } from '../../lib/focusOnMount';
  import { rowMenu } from '../../lib/rowMenu';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import HistoryAll from './HistoryAll.svelte';
  import { stmtPreview } from '../../lib/database/sql-util';
  import { savedInScope, savedQueryGroups } from '../../lib/stores/database/statement';
  import { toasts } from '../../lib/toast.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { rememberWork } from '../../lib/rememberWork';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { dbSidebarState } from './dbSidebarState.svelte';
  import type { DbSavedQuery } from '../../lib/api/types';

  interface Props {
    mode: 'saved' | 'history';
  }
  let { mode }: Props = $props();

  const scopeKey = $derived(mode === 'saved' ? 'savedAll' : 'historyAll');
  const scopeLabel = $derived(dbSidebarState[scopeKey] ? 'All connections' : 'This connection');
  /** Whose rows: the pane's menu-button picker (redesign.md "HeaderChrome"), not a native select. */
  function pickScope(e: MouseEvent): void {
    ctxMenu.show(e, [false, true].map((all) => ({ label: all ? 'All connections' : 'This connection', checked: dbSidebarState[scopeKey] === all, action: () => (dbSidebarState[scopeKey] = all) })));
  }
  /** The connection a saved query was written for, when it is not the focused one. */
  const otherConn = (q: DbSavedQuery): string | null =>
    q.connection_id && q.connection_id !== database.selectedConnId ? (database.connections.find((c) => c.id === q.connection_id)?.name ?? 'another connection') : null;
  /** Opening runs on the focused connection; say so when it was saved for another (C-129). */
  function openSaved(q: DbSavedQuery): void {
    const other = otherConn(q);
    database.openSavedQuery(q);
    const conn = database.selectedConn;
    if (!other && conn && (!conn.workspace_id || conn.workspace_id === q.workspace_id)) {
      rememberWork({ kind: 'database', id: q.id, connection: conn.id, environment: conn.environment, label: q.name }, q.workspace_id);
    }
    if (other) toasts.info(`Saved for ${other}`, `Opened on ${database.selectedConn?.name ?? 'this connection'}.`);
  }

  let renamingId = $state<string | null>(null);
  let renameDraft = $state('');

  // Memoize lowercased text per row so keystrokes don't re-lowercase whole scripts.
  const searchText = new WeakMap<object, { src: string; lower: string }>();
  function lowered(row: object, text: string): string {
    const hit = searchText.get(row);
    if (hit && hit.src === text) return hit.lower;
    const lower = text.toLowerCase();
    searchText.set(row, { src: text, lower });
    return lower;
  }

  const scopedSaved = $derived(savedInScope(database.savedQueries, database.selectedConnId, dbSidebarState.savedAll));
  const filteredSaved = $derived.by(() => {
    const s = dbSidebarState.savedSearch.trim().toLowerCase();
    if (!s) return scopedSaved;
    return scopedSaved.filter(
      (q) => q.name.toLowerCase().includes(s) || lowered(q, q.statement).includes(s),
    );
  });

  const filteredHistory = $derived.by(() => {
    const s = dbSidebarState.historySearch.trim().toLowerCase();
    if (!s) return database.history;
    return database.history.filter((h) =>
      lowered(h, h.error ? `${h.statement}\n${h.error}` : h.statement).includes(s),
    );
  });
  const histLw = new ListWindow('.hist-item', { min: 80, overscan: 15, rowH: 30 });
  const histWin = $derived(histLw.range(filteredHistory.length));

  // "reports/daily" files a query under a collapsible "reports" group; a filter shows every match.
  const savedGroups = $derived(savedQueryGroups(filteredSaved));
  let collapsed = $state<Record<string, boolean>>({});
  const isOpen = (folder: string): boolean => !folder || !!dbSidebarState.savedSearch.trim() || !collapsed[folder];

  function startRename(q: DbSavedQuery): void {
    renamingId = q.id;
    renameDraft = q.name;
  }
  async function commitRename(): Promise<void> {
    const id = renamingId;
    if (id && renameDraft.trim()) await database.renameSavedQuery(id, renameDraft);
    renamingId = null;
  }
  function cancelRename(): void {
    renamingId = null;
  }
  function savedMenu(e: MouseEvent, q: DbSavedQuery): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'file', action: () => openSaved(q) },
      { label: 'Rename', icon: 'edit', action: () => startRename(q) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteSaved(q) },
    ]);
  }
  const deletingSavedIds = new Set<string>();
  async function deleteSaved(q: DbSavedQuery): Promise<void> {
    if (deletingSavedIds.has(q.id)) return;
    deletingSavedIds.add(q.id);
    try {
      const ok = await confirmer.ask(
        `Delete saved query “${q.name}”? Open tabs keep their text but are no longer linked to it.`,
        { title: 'Delete saved query', confirmLabel: 'Delete query', danger: true },
      );
      if (ok) await database.deleteSavedQuery(q.id);
    } finally {
      deletingSavedIds.delete(q.id);
    }
  }
</script>

{#if mode === 'saved'}
  <div class="list-search">
    <div class="side-search">
      <Icon name="search" size={14} />
      <input
        dir="ltr"
        class="list-search-input"
        placeholder="Filter saved queries…"
        bind:value={dbSidebarState.savedSearch}
        aria-label="Filter saved queries"
      />
      {#if dbSidebarState.savedSearch}
        <button class="icon-btn" onclick={() => (dbSidebarState.savedSearch = '')} aria-label="Clear filter" title="Clear filter">
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
    <button type="button" class="btn small ghost hist-scope" aria-haspopup="menu" aria-label="Whose saved queries: {scopeLabel}" title="Queries saved on this connection, or on every connection" onclick={pickScope}>
      {scopeLabel}<Icon name="chevronDown" size={12} />
    </button>
  </div>
  <LoadState
    what="saved queries"
    variant="compact"
    loading={database.savedQueriesLoading}
    error={database.savedQueriesError}
    issue={database.saved.savedQueriesIssue}
    empty={database.savedQueries.length === 0}
    onretry={() => database.loadSavedQueries()}
  />
  {#if database.savedQueries.length === 0 && (database.savedQueriesLoading || database.savedQueriesError)}
    <!-- Loading and failed loads are rendered above, never as an empty list. -->
  {:else if database.savedQueries.length === 0}
    <EmptyState icon="file" title="No saved queries" body="Save one from the Query tab." />
  {:else if scopedSaved.length === 0}
    <EmptyState
      icon="file"
      title="None for this connection"
      body="Saved queries of other connections are hidden."
      actionLabel="Show all connections"
      actionKind="secondary"
      onaction={() => (dbSidebarState.savedAll = true)}
    />
  {:else if filteredSaved.length === 0}
    <EmptyState
      icon="search"
      title="No matches"
      body={`No saved queries match “${dbSidebarState.savedSearch}”.`}
      actionLabel="Clear filter"
      actionKind="secondary"
      onaction={() => (dbSidebarState.savedSearch = '')}
    />
  {:else}
    {#each savedGroups as g (g.folder)}
     {#if g.folder}
      <div class="side-row">
        <button class="side-row-main saved-folder" data-side-row aria-expanded={isOpen(g.folder)} onclick={() => (collapsed[g.folder] = isOpen(g.folder))}>
          <Icon name={isOpen(g.folder) ? 'chevronDown' : 'chevronRight'} size={12} />
          <Icon name="folder" size={14} />
          <span class="side-row-title ellipsis" dir="auto">{g.folder}</span>
          <span class="side-row-trailing hist-meta">{g.items.length}</span>
        </button>
      </div>
     {/if}
     {#if isOpen(g.folder)}
     {#each g.items as { q, leaf } (q.id)}
      <div class="side-row has-acts saved-row" class:in-folder={!!g.folder} role="presentation" oncontextmenu={(e) => { e.preventDefault(); savedMenu(e, q); }}>
        {#if renamingId === q.id}
          <input
            dir="auto"
            class="rename-input"
            bind:value={renameDraft}
            use:focusOnMount
            onkeydown={(e) => {
              if (e.key === 'Enter' && !isImeComposing(e)) void commitRename();
              else if (e.key === 'Escape') cancelRename();
            }}
            onblur={() => void commitRename()}
            aria-label="Rename saved query"
          />
        {:else}
          <button class="side-row-main saved-open" data-side-row onclick={() => openSaved(q)} title={stmtPreview(q.statement, 1000)} use:rowMenu>
            <Icon name="file" size={14} />
            <span class="side-row-title ellipsis" dir="auto">{leaf}</span>
            {#if otherConn(q)}<span class="side-row-trailing hist-meta ellipsis" dir="auto">{otherConn(q)}</span>{/if}
          </button>
          <button
            class="icon-btn side-row-more row-del"
            onclick={(e) => savedMenu(e, q)}
            aria-haspopup="menu"
            aria-label="Actions for saved query {q.name}"
            title="Rename or delete"
          >
            <Icon name="more" size={12} />
          </button>
        {/if}
      </div>
     {/each}
     {/if}
    {/each}
  {/if}
{:else}
  <div class="list-search">
    <div class="side-search">
      <Icon name="search" size={14} />
      <input
        dir="ltr"
        class="list-search-input"
        placeholder="Filter history…"
        bind:value={dbSidebarState.historySearch}
        aria-label="Filter query history"
      />
      {#if dbSidebarState.historySearch}
        <button class="icon-btn" onclick={() => (dbSidebarState.historySearch = '')} aria-label="Clear filter" title="Clear filter">
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
    <button type="button" class="btn small ghost hist-scope" aria-haspopup="menu" aria-label="Whose history: {scopeLabel}" title="This connection’s history, or every connection’s" onclick={pickScope}>
      {scopeLabel}<Icon name="chevronDown" size={12} />
    </button>
  </div>
  {#if dbSidebarState.historyAll}
    <HistoryAll search={dbSidebarState.historySearch} />
  {:else}
    <LoadState
      what="query history"
      variant="compact"
      loading={database.historyLoading}
      error={database.historyError}
      empty={database.history.length === 0}
      onretry={() => database.loadHistory()}
    />
    {#if database.history.length === 0 && (database.historyLoading || database.historyError)}
      <!-- Loading and failed loads are rendered above, never as an empty list. -->
    {:else if database.history.length === 0}
      <EmptyState icon="clock" title="No query history yet" body="Queries you run show up here." />
    {:else if filteredHistory.length === 0}
      <EmptyState
        icon="search"
        title="No matches"
        body={`No history matches “${dbSidebarState.historySearch}”.`}
        actionLabel="Clear filter"
        actionKind="secondary"
        onaction={() => (dbSidebarState.historySearch = '')}
      />
    {:else}
      <div {@attach histLw.attach}>
      {#if histWin.top}<div style:height="{histWin.top}px" aria-hidden="true"></div>{/if}
      {#each filteredHistory.slice(histWin.start, histWin.end) as h (h.id)}
        <div class="side-row hist-item">
          <button
            class="side-row-main hist-row"
            class:bad={!h.ok}
            data-side-row
            onclick={() => void database.openHistory(h)}
            title={h.error ? stmtPreview(h.error, 1000) : stmtPreview(h.statement, 1000)}
          >
            <span class="hist-dot" class:ok={h.ok}></span>
            <span class="side-row-title hist-stmt ellipsis mono">{stmtPreview(h.statement)}</span>
            <span class="side-row-trailing hist-meta">{h.ok ? `${h.row_count}r` : 'err'} · {rel(h.created_at, { compact: true })}</span>
          </button>
        </div>
      {/each}
      {#if histWin.bottom}<div style:height="{histWin.bottom}px" aria-hidden="true"></div>{/if}
      </div>
    {/if}
    {#if database.canLoadMoreHistory && database.history.length > 0}
      <button class="load-more" onclick={() => database.loadMoreHistory()} disabled={database.historyLoadingMore}>
        {database.historyLoadingMore ? 'Loading more history…' : 'Load more'}
      </button>
    {/if}
  {/if}
{/if}

<style>
  /* The shared quiet field (app.css .side-search), and the history's scope picker beside it. */
  .list-search {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 0 8px;
  }
  .hist-scope {
    flex: none;
  }
  .rename-input {
    flex: 1;
    min-width: 0;
    border: 1px solid var(--accent);
    background: var(--surface-2);
    color: var(--text);
    border-radius: var(--radius-s);
    padding: 4px 6px;
    margin: 0 2px;
    font-size: var(--fs-s);
  }
  .rename-input:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .in-folder {
    padding-inline-start: 16px;
  }
  .load-more {
    width: 100%;
    border: none;
    background: transparent;
    color: var(--accent-text);
    cursor: pointer;
    font-size: var(--fs-s);
    padding: 8px 6px;
    text-align: center;
  }
  .load-more:hover:not(:disabled) {
    text-decoration: underline;
  }
  .load-more:disabled {
    color: var(--text-dim);
    cursor: default;
  }
  /* Rows: the shared .side-row look (app.css); the ⋯ is the row's .side-row-more. */
  .hist-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-exited);
    flex-shrink: 0;
  }
  .hist-dot.ok {
    background: var(--status-working);
  }
  .hist-stmt {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
  }
  .hist-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
    font-variant-numeric: tabular-nums;
  }
</style>
