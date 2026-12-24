<script lang="ts">
  import { tick } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { RuntimeThreadMatch, RuntimeThreadPage } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { listNav } from '../../lib/components/side/listNav';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { historyBrowseState } from './historyBrowseState.svelte';
  import { revealThread } from './threadReveal';
  import { threads } from './threadsStore.svelte';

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

  // Keep the displayed page stable while typing. Only a response for the
  // current query, workspace and cursor may be painted or navigate away.
  $effect(() => {
    const owner = browseState;
    if (owner !== previousOwner) {
      previousOwner = owner;
      results = null;
    }
    const cursor = owner.cursors.at(-1);
    const params = new URLSearchParams({ browse: 'true', q: owner.search.trim(), ...cursor });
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
  const rows = $derived(results?.rows ?? []);
</script>

<Modal title="Search all threads" width={620} height={590} {onclose}>
  <div class="browse">
    <input class="input" type="search" dir="auto" aria-label="Search all thread titles, folders and providers"
      placeholder="Title, folder or provider…" maxlength="256" value={browseState.search}
      oninput={(e) => filter(e.currentTarget.value)} onkeydown={onKey} />
    <div class="results" bind:this={body} use:listNav aria-busy={busy}
      onscroll={(e) => { if (!loading) browseState.scroll = e.currentTarget.scrollTop; }}>
      <LoadState what="threads" variant="panel" {loading} {error} empty={rows.length === 0} onretry={() => retry++}>
        {#snippet emptyView()}
          <EmptyState variant="panel" title="No matching threads" actionLabel="Start over" actionKind="secondary" onaction={() => filter('')} />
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
    <button class="btn ghost" type="button" disabled={busy || !results?.more} onclick={() => go(rows[rows.length - 1])}>Next</button>
  {/snippet}
</Modal>

<style>
  :global(.sheet-body-inner):has(> .browse) { block-size: 100%; }
  .browse { display: flex; flex-direction: column; block-size: 100%; gap: var(--sp-3); min-block-size: 0; }
  .results { overflow-y: auto; scrollbar-gutter: stable; overflow-anchor: none; }
  .result { display: flex; flex-direction: column; gap: var(--sp-1); text-align: start; inline-size: 100%; padding: var(--sp-3); color: var(--text); font-size: var(--fs-m); }
  .result > span { max-inline-size: 100%; }
  .result[aria-current] { background: var(--sel-fill); box-shadow: var(--sel-edge); font-weight: 600; }
  .result:hover { background: var(--hover); }
  .details { font-size: var(--fs-s); color: var(--text-dim); }
</style>
