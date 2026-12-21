<script lang="ts">
  import { tick } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import type { RuntimeThreadMatch, RuntimeThreadPage } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { listNav } from '../../lib/components/side/listNav';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import {
    createSavedHistorySearch,
    deserializeSavedHistorySearches,
    evaluateSavedSearchAccess,
    filterHistoryPage,
    serializeSavedHistorySearches,
    type SavedHistorySearch,
  } from './historySavedSearches';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { historyBrowseState } from './historyBrowseState.svelte';
  import { revealThread } from './threadReveal';
  import { threads } from './threadsStore.svelte';

  const SAVED_SEARCHES_KEY = 'otto_threads_saved_history_searches_v1';

  let { onclose, onselect }: { onclose: () => void; onselect?: () => void } = $props();
  const browseState = $derived(historyBrowseState(ws.currentId));
  let results = $state.raw<RuntimeThreadPage | null>(null);
  let body = $state<HTMLDivElement>();
  let loading = $state(true);
  let opening = $state<string | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  let request: AbortController | undefined;
  let debounce = false;
  let previousOwner: ReturnType<typeof historyBrowseState> | undefined;

  // OT-03.23: Saved cross-workspace history searches with account & workspace ACL checks.
  const currentOwnerId = $derived(auth.me?.id ?? 'local');
  const authorizedWorkspaceIds = $derived.by(() => {
    const ids = new Set<string>();
    for (const w of ws.workspaces) if (w.id) ids.add(w.id);
    if (ws.currentId) ids.add(ws.currentId);
    return ids;
  });
  let savedSearches = $state.raw<SavedHistorySearch[]>(
    typeof localStorage !== 'undefined' ? deserializeSavedHistorySearches(localStorage.getItem(SAVED_SEARCHES_KEY)) : [],
  );
  const mySavedSearches = $derived(savedSearches.filter((s) => s.ownerId === currentOwnerId));
  let activeSavedId = $state<string | null>(null);
  let selectedWorkspaceIds = $state.raw<string[]>([]);
  let statusFilter = $state<'all' | 'closed' | 'failed' | 'completed'>('all');
  let providerFilter = $state('');

  function persistSaved(next: SavedHistorySearch[]): void {
    savedSearches = next;
    try { localStorage.setItem(SAVED_SEARCHES_KEY, serializeSavedHistorySearches(next)); } catch { /* ignore */ }
  }

  async function saveCurrentSearch(): Promise<void> {
    const name = await confirmer.promptText('Name this saved history search', {
      title: 'Save history search',
      confirmLabel: 'Save',
      initial: browseState.search.trim() || 'Recent history',
      placeholder: 'e.g. Auth refactors',
      validate: (v) => (v.trim() ? null : 'Enter a name'),
    });
    if (!name?.trim()) return;
    const created = createSavedHistorySearch({
      name: name.trim(),
      ownerId: currentOwnerId,
      query: browseState.search,
      workspaceIds: selectedWorkspaceIds,
      filters: { status: statusFilter, provider: providerFilter.trim() || null },
    });
    persistSaved([...savedSearches.filter((s) => s.id !== created.id), created]);
    activeSavedId = created.id;
    toasts.info('Saved history search', created.name);
  }

  function applySavedSearch(saved: SavedHistorySearch): void {
    const access = evaluateSavedSearchAccess(saved, authorizedWorkspaceIds, currentOwnerId);
    activeSavedId = saved.id;
    selectedWorkspaceIds = saved.workspaceIds.length ? access.allowedWorkspaceIds : [];
    statusFilter = saved.filters.status ?? 'all';
    providerFilter = saved.filters.provider ?? '';
    filter(saved.query);
  }

  function deleteSavedSearch(id: string): void {
    persistSaved(savedSearches.filter((s) => s.id !== id));
    if (activeSavedId === id) {
      activeSavedId = null;
    }
  }

  function toggleWorkspace(id: string): void {
    activeSavedId = null;
    selectedWorkspaceIds = selectedWorkspaceIds.includes(id)
      ? selectedWorkspaceIds.filter((w) => w !== id)
      : [...selectedWorkspaceIds, id];
  }

  // Keep the displayed page stable while typing. Only a response for the
  // current query, workspace and cursor may be painted or navigate away.
  $effect(() => {
    const owner = browseState;
    if (owner !== previousOwner) {
      activeSavedId = null;
      selectedWorkspaceIds = [];
      statusFilter = 'all';
      providerFilter = '';
      previousOwner = owner;
      results = null;
    }
    const cursor = owner.cursors.at(-1);
    const activeSaved = activeSavedId ? mySavedSearches.find((s) => s.id === activeSavedId) ?? null : null;
    const requestedWs = activeSaved?.workspaceIds.length
      ? evaluateSavedSearchAccess(activeSaved, authorizedWorkspaceIds, currentOwnerId).allowedWorkspaceIds
      : selectedWorkspaceIds.filter((id) => authorizedWorkspaceIds.has(id));
    const params = new URLSearchParams({
      browse: 'true',
      q: owner.search.trim(),
      ...(requestedWs.length > 0 ? { workspace_ids: requestedWs.join(',') } : {}),
      ...(statusFilter !== 'all' ? { status: statusFilter } : {}),
      ...(providerFilter.trim() ? { provider: providerFilter.trim() } : {}),
      ...cursor,
    });
    const controller = new AbortController();
    request = controller;
    void retry;
    loading = true;
    opening = error = null;
    const load = async () => {
      try {
        const page = await api.get<RuntimeThreadPage>('/runtime-sessions?' + params, controller.signal);
        if (controller.signal.aborted) return;
        results = page;
        const scroll = owner.scroll;
        await tick();
        if (body && !controller.signal.aborted) body.scrollTop = scroll;
      } catch (e) {
        if (!controller.signal.aborted) error = loadErrorText(e);
      } finally {
        if (!controller.signal.aborted) loading = false;
      }
    };
    const timer = setTimeout(load, debounce ? 180 : 0);
    debounce = false;
    return () => { clearTimeout(timer); controller.abort(); };
  });

  function go(next: RuntimeThreadMatch | null): void {
    browseState.scroll = 0;
    browseState.cursors = next
      ? [...browseState.cursors, { before_at: next.last_active_at, before_id: next.id }]
      : browseState.cursors.slice(0, -1);
  }

  async function open(row: RuntimeThreadMatch): Promise<void> {
    if (loading || opening) return;
    const pending = request;
    opening = row.id;
    try {
      await runtimeThreads.loadOne(row.id);
      if (pending?.signal.aborted) return;
      browseState.selected = row.id;
      revealThread(row.id);
      threads.selectThread(row.id);
      onclose();
      onselect?.();
    } catch (e) {
      if (!pending?.signal.aborted) { error = loadErrorText(e); opening = null; }
    }
  }

  function filter(value: string): void {
    debounce = true;
    browseState.scroll = 0;
    browseState.cursors = [];
    browseState.search = value;
  }

  function onKey(event: KeyboardEvent): void {
    if (event.key !== 'ArrowDown' && event.key !== 'Enter') return;
    const first = body?.querySelector<HTMLButtonElement>('button[data-side-row]:enabled');
    if (first) {
      event.preventDefault();
      if (event.key === 'Enter') first.click();
      else first.focus();
    }
  }

  const busy = $derived(loading || !!opening);
  const page = $derived.by(() => {
    const raw = results?.rows ?? [];
    const activeSaved = activeSavedId ? mySavedSearches.find((s) => s.id === activeSavedId) ?? null : null;
    const effectiveSearch =
      activeSaved ??
      createSavedHistorySearch({
        id: 'adhoc',
        name: 'Current filter',
        ownerId: currentOwnerId,
        query: browseState.search,
        workspaceIds: selectedWorkspaceIds,
        filters: { status: statusFilter, provider: providerFilter.trim() || null },
      });
    return filterHistoryPage(raw, effectiveSearch, authorizedWorkspaceIds, currentOwnerId, (id) => runtimeThreads.get(id));
  });
  const rows = $derived(page.rows);
  const accessNotice = $derived(page.notice);
</script>

<Modal title="Search all threads" width={640} height={620} {onclose}>
  <div class="browse" data-testid="thread-history-browser">
    <div class="browse-bar">
      <input type="search" dir="auto" aria-label="Search all thread titles, folders and providers"
        placeholder="Title, folder or provider…" maxlength="256" value={browseState.search}
        oninput={(e) => { activeSavedId = null; filter(e.currentTarget.value); }} onkeydown={onKey} />
      <select class="browse-sel" aria-label="Filter by status" bind:value={statusFilter} onchange={() => { activeSavedId = null; }}>
        <option value="all">All statuses</option>
        <option value="completed">Completed</option>
        <option value="failed">Failed</option>
        <option value="closed">Closed</option>
      </select>
      <button type="button" class="btn small ghost" data-testid="history-save-search" onclick={() => void saveCurrentSearch()}>
        Save search
      </button>
    </div>

    {#if ws.workspaces.length > 1}
      <div class="browse-ws" aria-label="Filter workspaces">
        {#each ws.workspaces as w (w.id)}
          <button
            type="button"
            class="browse-chip"
            class:on={selectedWorkspaceIds.includes(w.id)}
            aria-pressed={selectedWorkspaceIds.includes(w.id)}
            onclick={() => toggleWorkspace(w.id)}
          >
            {w.name}
          </button>
        {/each}
      </div>
    {/if}

    {#if mySavedSearches.length > 0}
      <div class="browse-saved" aria-label="Saved searches" data-testid="history-saved-searches">
        {#each mySavedSearches as saved (saved.id)}
          <span class="browse-saved-item" class:on={activeSavedId === saved.id}>
            <button type="button" class="browse-saved-btn" onclick={() => applySavedSearch(saved)}>{saved.name}</button>
            <button type="button" class="browse-saved-del" aria-label="Delete saved search {saved.name}" title="Delete saved search {saved.name}" onclick={() => deleteSavedSearch(saved.id)}>
              <Icon name="x" size={12} />
            </button>
          </span>
        {/each}
      </div>
    {/if}

    {#if accessNotice}
      <div class="browse-access" data-testid="history-saved-access-notice" use:announceShown={{ text: accessNotice, assertive: false }}>
        <Icon name="warning" size={12} />
        <span>{accessNotice}</span>
      </div>
    {/if}

    <div class="results" bind:this={body} use:listNav aria-busy={busy}
      onscroll={(e) => { if (!loading) browseState.scroll = e.currentTarget.scrollTop; }}>
      <LoadState what="threads" variant="panel" {loading} {error} empty={rows.length === 0} onretry={() => retry++}>
        {#snippet emptyView()}
          <EmptyState variant="panel" title="No matching threads" actionLabel="Start over" actionKind="secondary" onaction={() => { activeSavedId = null; selectedWorkspaceIds = []; statusFilter = 'all'; providerFilter = ''; filter(''); }} />
        {/snippet}
        {#each rows as row (row.id)}
          <button type="button" data-side-row class="result" aria-current={browseState.selected === row.id ? 'true' : undefined}
            title={row.cwd} onclick={() => void open(row)} disabled={busy}>
            <span dir="auto" class="ellipsis">{row.title}</span>
            <span class="details ellipsis">{row.provider} · {row.last_active_at.slice(0, 10)} · <bdi>{row.cwd}</bdi></span>
          </button>
        {/each}
      </LoadState>
    </div>
  </div>
  {#snippet footer()}
    <button class="btn ghost" type="button" disabled={busy || !browseState.cursors.length} onclick={() => go(null)}>Previous</button>
    <span class="details" aria-live="polite">{opening ? 'Opening…' : loading ? 'Searching…' : 'Page ' + (browseState.cursors.length + 1)}</span>
    <button class="btn ghost" type="button" disabled={busy || !results?.more || !results.rows.length} onclick={() => { const last = results?.rows.at(-1); if (last) go(last); }}>Next</button>
  {/snippet}
</Modal>

<style>
  :global(.sheet-body-inner):has(> .browse) { block-size: 100%; }
  .browse { display: flex; flex-direction: column; block-size: 100%; gap: var(--sp-2); min-block-size: 0; }
  .browse-bar { display: flex; align-items: center; gap: 6px; }
  .browse-bar input { flex: 1; min-inline-size: 0; }
  .browse-sel { padding: 4px 6px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); color: var(--text); font: inherit; font-size: var(--fs-xs); }
  .browse-ws, .browse-saved { display: flex; flex-wrap: wrap; gap: 4px; }
  .browse-chip { padding: 2px 8px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; }
  .browse-chip.on { border-color: var(--accent-line-strong); background: var(--accent-soft); color: var(--accent-text); }
  .browse-saved-item { display: inline-flex; align-items: center; border: 1px solid var(--border); border-radius: 999px; background: var(--surface-2); overflow: hidden; }
  .browse-saved-item.on { border-color: var(--accent-line-strong); background: var(--accent-soft); }
  .browse-saved-btn { border: 0; background: transparent; color: var(--text); padding: 2px 8px; font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .browse-saved-del { border: 0; background: transparent; color: var(--text-dim); padding-block: 2px; padding-inline: 2px 6px; cursor: pointer; display: grid; place-items: center; }
  .browse-access { display: flex; align-items: center; gap: 6px; padding: 6px 8px; border-radius: var(--radius-s); background: var(--warning-soft); color: var(--warning); font-size: var(--fs-xs); }
  .results { overflow-y: auto; scrollbar-gutter: stable; overflow-anchor: none; }
  .result { display: flex; flex-direction: column; gap: var(--sp-1); text-align: start; inline-size: 100%; padding: var(--sp-3); color: var(--text); font-size: var(--fs-m); }
  .result > span { max-inline-size: 100%; }
  .result[aria-current] { background: var(--accent-soft); }
  .result:hover { background: var(--hover); }
  .details { font-size: var(--fs-s); color: var(--text-dim); }
</style>
