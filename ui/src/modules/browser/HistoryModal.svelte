<script lang="ts">
  // The person's own history in this workspace: find a page, open it, forget
  // it. Kept by the daemon, so it is the same on every device; private tabs
  // and local files are never in it.
  import * as browserApi from '../../lib/api/browser';
  import type { BrowserHistoryEntry } from '../../lib/api/types';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { shortHostLabel } from './bookmarks.svelte';
  import { siteMemory } from './native/siteMemory';

  let { workspaceId, onopen, onclose }: { workspaceId: string; onopen: (url: string) => void; onclose: () => void } = $props();

  const PAGE = 100;
  let q = $state('');
  let rows = $state.raw<BrowserHistoryEntry[]>([]);
  let more = $state(false);
  let loading = $state(true);
  let error = $state('');
  let asked = 0;

  async function load(next = false): Promise<void> {
    const mine = ++asked;
    loading = true;
    error = '';
    try {
      const got = await browserApi.listHistory(workspaceId, { q: q.trim(), limit: PAGE, offset: next ? rows.length : 0 });
      if (mine !== asked) return;
      const have = new Set(next ? rows.map((r) => r.id) : []);
      rows = next ? [...rows, ...got.filter((r) => !have.has(r.id))] : got;
      more = got.length === PAGE;
    } catch (e) {
      if (mine === asked) error = loadErrorText(e);
    } finally {
      if (mine === asked) loading = false;
    }
  }
  $effect(() => {
    void q;
    const wait = setTimeout(() => void load(), q ? 150 : 0);
    return () => clearTimeout(wait);
  });

  const day = getDateTimeFormat(undefined, { weekday: 'long', day: 'numeric', month: 'long' });
  const time = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  /** With a search the best match leads, so days would jump back and forth. */
  const groups = $derived.by(() => {
    if (q.trim()) return [{ day: '', rows }];
    const today = day.format(new Date());
    const out: { day: string; rows: BrowserHistoryEntry[] }[] = [];
    for (const r of rows) {
      const name = day.format(new Date(r.last_visited_at));
      const label = name === today ? 'Today' : name;
      if (out.at(-1)?.day !== label) out.push({ day: label, rows: [] });
      out.at(-1)!.rows.push(r);
    }
    return out;
  });

  async function forget(row: BrowserHistoryEntry): Promise<void> {
    try {
      await browserApi.deleteVisit(row.id);
      rows = rows.filter((r) => r.id !== row.id);
    } catch (e) { toastError('Couldn’t remove this address', e); }
  }

  async function clear(words: string, since?: Date): Promise<void> {
    const ok = await confirmer.ask(`Otto forgets the addresses you opened ${words} in this workspace, on every device. Open tabs, cookies and sign-ins stay.`, {
      title: 'Clear history?', confirmLabel: 'Clear history', danger: true,
    });
    if (!ok) return;
    try {
      await browserApi.clearHistory(workspaceId, since?.toISOString());
      await load();
    } catch (e) { toastError('Couldn’t clear the history', e); }
  }
  function clearMenu(e: MouseEvent): void {
    const midnight = new Date();
    midnight.setHours(0, 0, 0, 0);
    ctxMenu.show(e, [
      { label: 'Last hour…', action: () => void clear('in the last hour', new Date(Date.now() - 3_600_000)) },
      { label: 'Today…', action: () => void clear('today', midnight) },
      { label: 'All history…', danger: true, action: () => void clear('so far') },
    ]);
  }
</script>

<Modal title="History" width={640} height={620} {onclose}>
  <div class="history">
    <input class="input" type="search" dir="auto" placeholder="Search history" aria-label="Search history" bind:value={q} />
    <LoadState what="your history" {loading} {error} empty={rows.length === 0} onretry={() => void load()}>
      {#snippet emptyView()}
        <EmptyState icon="clock" title={q.trim() ? 'Nothing matches' : 'No history yet'}
          body={q.trim() ? 'Try another word from the address or the title.' : 'Pages you open show here. Private tabs and local files do not.'} />
      {/snippet}
      <div class="list" data-testid="history-list">
        {#each groups as g (g.day)}
          {#if g.day}<h3>{g.day}</h3>{/if}
          <ul>
            {#each g.rows as r (r.id)}
              {@const icon = siteMemory.icon(r.url)}
              <li>
                <button type="button" class="open" title={r.url} onclick={() => { onopen(r.url); onclose(); }}>
                  {#if icon}<img src={icon} alt="" width="16" height="16" />{:else}<Icon name="globe" size={16} />{/if}
                  <span class="what"><span class="name" dir="auto">{r.title || shortHostLabel(r.url)}</span><small dir="ltr">{shortHostLabel(r.url)}</small></span>
                  <time datetime={r.last_visited_at}>{time.format(new Date(r.last_visited_at))}</time>
                </button>
                <button type="button" class="icon-btn" aria-label="Remove {r.title || r.url} from history" title="Remove from history" onclick={() => void forget(r)}><Icon name="x" size={14} /></button>
              </li>
            {/each}
          </ul>
        {/each}
        {#if more}<button type="button" class="btn small" disabled={loading} onclick={() => void load(true)}>Show older</button>{/if}
      </div>
    </LoadState>
  </div>
  {#snippet footer()}
    <button type="button" class="btn ghost" aria-haspopup="menu" disabled={rows.length === 0} onclick={clearMenu}>Clear history</button>
    <button type="button" class="btn" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  .history { display: flex; flex-direction: column; gap: var(--sp-5); }
  h3 { margin: var(--sp-5) 0 var(--sp-2); font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: var(--sp-2); }
  .open {
    flex: 1; min-inline-size: 0; display: flex; align-items: center; gap: var(--sp-5); padding: var(--sp-3) var(--sp-4); text-align: start;
    border: 0; border-radius: var(--radius-s); background: none; color: var(--text); font: inherit; cursor: pointer;
  }
  .open:hover { background: var(--surface-2); }
  img { flex: none; border-radius: var(--radius-s); }
  .what { flex: 1; min-inline-size: 0; }
  .name, small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name { font-size: var(--fs-m); }
  small, time { font-size: var(--fs-s); color: var(--text-dim); }
  small { text-align: start; }
  time { flex: none; font-variant-numeric: tabular-nums; }
  .list > :global(.btn) { margin-block-start: var(--sp-5); }
  @media (pointer: coarse) { .open { min-block-size: 44px; } li > :global(.icon-btn) { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); } }
</style>
