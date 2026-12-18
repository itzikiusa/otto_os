<script lang="ts">
  import { formatNumber } from '../../lib/intlCache';
  // Quick switcher (⌘O / ⌘P inside the vault): server-side fuzzy over
  // title/aliases/path; Enter opens, ⌘Enter opens in a new tab, Shift+Enter creates.
  import { onDestroy } from 'svelte';
  import type { VaultSwitchHit } from '../../lib/api/types';
  import { vault } from './vault.svelte';
  import { orderSwitcherWithRecents } from './vaultNavigation';
  import { loadErrorText } from '../../lib/loadError';
  import { announce } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';

  const MAX_SHOWN = 30;
  let query = $state('');
  let hits = $state.raw<VaultSwitchHit[]>([]);
  let sel = $state(0);
  let input = $state<HTMLInputElement | undefined>();
  let seq = 0;
  let loading = $state(false);
  let lookupError = $state('');
  let openError = $state.raw<{ hit: VaultSwitchHit; newTab: boolean; message: string } | null>(null);
  function setOpenError(next: { hit: VaultSwitchHit; newTab: boolean; message: string } | null): void {
    openError = next;
  }
  let resolvedQuery = $state<string | null>(null);
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let activeAbort: AbortController | null = null;
  const recentSet = $derived(new Set(vault.recentPaths));
  const shownHits = $derived(hits.slice(0, MAX_SHOWN));
  const resultsStale = $derived(
    loading || (query.trim().length > 0 ? resolvedQuery !== query : resolvedQuery !== null && resolvedQuery !== query),
  );
  const canCreate = $derived(!loading && !lookupError && resolvedQuery === query && hits.length === 0 && !!query.trim());
  const emptyVault = $derived(!loading && !lookupError && resolvedQuery === '' && hits.length === 0 && !query.trim());

  $effect(() => {
    if (vault.switcherOpen) {
      query = '';
      sel = 0;
      lookupError = '';
      openError = null;
      resolvedQuery = null;
      if (vault.recentPaths.length > 0) {
        hits = orderSwitcherWithRecents([], vault.recentPaths, '');
      }
      scheduleRefresh('', 0);
      const raf = requestAnimationFrame(() => input?.focus());
      return () => cancelAnimationFrame(raf);
    } else {
      cancelPending();
    }
  });

  onDestroy(cancelPending);

  function cancelPending(): void {
    if (debounceTimer) { clearTimeout(debounceTimer); debounceTimer = null; }
    activeAbort?.abort();
    activeAbort = null;
  }

  function scheduleRefresh(q: string, delayMs = 80): void {
    cancelPending();
    const run = () => {
      activeAbort = typeof AbortController !== 'undefined' ? new AbortController() : null;
      void refresh(q, activeAbort?.signal);
    };
    if (delayMs <= 0) run();
    else debounceTimer = setTimeout(run, delayMs);
  }

  async function refresh(q: string, signal?: AbortSignal): Promise<void> {
    const my = ++seq;
    const id = vault.current?.id, workspace = vault.wsId, generation = vault.lookupGeneration;
    const current = () => !signal?.aborted && my === seq && query === q && vault.switcherOpen && vault.current?.id === id && vault.wsId === workspace && vault.lookupGeneration === generation;
    loading = true; lookupError = ''; resolvedQuery = null;
    try {
      const got = await vault.switcherQuery(q, signal);
      if (current()) {
        const recents = Array.isArray(vault.recentPaths) ? vault.recentPaths : [];
        hits = typeof orderSwitcherWithRecents === 'function' ? orderSwitcherWithRecents(got, recents, q) : got;
        sel = 0;
        resolvedQuery = q;
      }
    } catch (e) {
      if (current()) { lookupError = loadErrorText(e); announce(`Couldn’t search notes. ${lookupError}`, { assertive: true }); }
    } finally {
      if (current()) loading = false;
    }
  }

  function close(): void {
    vault.switcherOpen = false;
  }

  async function pick(h: VaultSwitchHit | undefined, newTab = false): Promise<void> {
    if (!h || loading || (query.trim().length > 0 ? resolvedQuery !== query : resolvedQuery !== null && resolvedQuery !== query)) return;
    if (typeof setOpenError === 'function') setOpenError(null);
    await (newTab ? vault.open(h.path, { newTab: true }) : vault.open(h.path));
    if (vault.notePath === h.path) {
      close();
    } else if (vault.noteOpenError?.path === h.path && typeof setOpenError === 'function') {
      setOpenError({ hit: h, newTab, message: vault.noteOpenError.message });
      if (typeof announce === 'function') announce(`Couldn’t open ${h.title}. ${vault.noteOpenError.message}`, { assertive: true });
    }
  }

  function createFromQuery(explicit = false): void {
    const name = query.trim();
    if (!name) return;
    if (!explicit && (loading || lookupError || resolvedQuery !== query || hits.length > 0)) return;
    close();
    void vault.createNote(name.endsWith('.md') ? name : `${name}.md`, `# ${name}\n\n`);
  }

  function onKey(e: KeyboardEvent): void {
    const visibleCount = Math.min(hits.length, 30);
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      sel = Math.max(0, Math.min(sel + 1, visibleCount - 1));
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      sel = Math.max(0, Math.min(sel - 1, visibleCount - 1));
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Home' && visibleCount > 0) {
      e.preventDefault();
      sel = 0;
      if (typeof document !== 'undefined') document.getElementById('vs-opt-0')?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'End' && visibleCount > 0) {
      e.preventDefault();
      sel = visibleCount - 1;
      if (typeof document !== 'undefined') document.getElementById(`vs-opt-${sel}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      if (e.shiftKey) createFromQuery(true);
      else if (loading || lookupError || resolvedQuery !== query) return;
      else if (visibleCount === 0) createFromQuery();
      else void pick(hits[Math.min(sel, visibleCount - 1)], Boolean(e.metaKey || e.ctrlKey));
    }
  }
</script>

{#if vault.switcherOpen}
  <Modal title="Quick switcher" width={620} onclose={close}>
    <div class="vs-body">
      <input dir="auto"
        bind:this={input}
        bind:value={query}
        class="vs-input"
        placeholder="Open note… (⌘Enter new tab · Shift+Enter creates)"
        aria-label="Open note"
        role="combobox"
        aria-autocomplete="list"
        aria-controls="vs-list"
        aria-expanded={hits.length > 0 || canCreate}
        aria-activedescendant={hits.length > 0 ? `vs-opt-${sel}` : canCreate ? 'vs-opt-create' : undefined}
        oninput={() => { openError = null; scheduleRefresh(query, 80); }}
        onkeydown={onKey}
      />
      {#if openError}
        <LoadState
          what={openError.hit.title}
          errorTitle="Couldn’t open note"
          variant="compact"
          error={openError.message}
          onretry={() => { if (openError) void pick(openError.hit, openError.newTab); }}
        />
      {/if}
      {#if loading && hits.length === 0}
        <div class="vs-status">Searching notes…</div>
      {:else if lookupError}
        <LoadState what="notes" errorTitle="Couldn’t search notes" variant="compact" error={lookupError} empty onretry={() => scheduleRefresh(query, 0)} />
      {:else if emptyVault}
        <div class="vs-empty">No notes in this vault yet. Type a name and press Enter to create one.</div>
      {/if}
      <!-- Combobox + listbox: focus stays in the input, ↑/↓ move the active
           option (aria-activedescendant); options are clickable too. -->
      <div class="hits" class:refreshing={resultsStale} aria-busy={resultsStale} id="vs-list" role="listbox" aria-label="Matching notes">
        {#each shownHits as h, i (h.path + (h.alias ?? ''))}
          <button type="button" class="hit" class:sel={i === sel} id="vs-opt-{i}" role="option" aria-selected={i === sel} aria-disabled={resultsStale} tabindex="-1" onmouseenter={() => { if (!resultsStale) sel = i; }} onclick={(e) => void pick(h, Boolean(e.metaKey || e.ctrlKey))}>
            <span class="t">{h.alias ?? h.title}</span>
            {#if !query.trim() && recentSet.has(h.path)}
              <Badge tone="neutral" label="Recent" />
            {/if}
            {#if h.alias}<span class="via">→ {h.title}</span>{/if}
            <span class="p" title={h.path}>{h.path}</span>
          </button>
        {/each}
        {#if canCreate}
          <button type="button" class="hit create-btn sel" id="vs-opt-create" role="option" aria-selected="true" tabindex="-1" onclick={() => createFromQuery()}>
            <span class="t">Create “{query.trim()}”</span>
            <span class="p">New note · Enter</span>
          </button>
        {/if}
      </div>
      {#if hits.length > MAX_SHOWN}
        <div class="vs-foot">Showing {MAX_SHOWN} of {formatNumber(hits.length)} matches · keep typing to narrow</div>
      {/if}
    </div>
  </Modal>
{/if}

<style>
  .vs-body {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .vs-input {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-l);
    padding: 8px 10px;
    outline: none;
  }
  .vs-input:focus {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .vs-status, .vs-empty, .vs-foot {
    padding: 6px 2px 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .vs-foot {
    border-top: 1px solid var(--border);
    margin-top: 4px;
  }
  .hits {
    padding: 6px 0 0;
    max-block-size: 360px;
    overflow-y: auto;
  }
  .hits.refreshing {
    opacity: 0.65;
    pointer-events: none;
  }
  .hit {
    display: flex;
    gap: 8px;
    align-items: baseline;
    width: 100%;
    text-align: start;
    background: none;
    border: none;
    border-radius: var(--radius-s);
    padding: 6px 10px;
    cursor: pointer;
    color: var(--text);
  }
  .hit.sel {
    background: var(--accent-soft);
  }
  .hit:hover:not(.sel) {
    background: var(--hover);
  }
  .t {
    font-size: var(--fs-m);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .via {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .p {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 45%;
  }
  .create-btn .t {
    color: var(--accent-text);
  }
</style>
