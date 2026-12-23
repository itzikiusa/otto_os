<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { untrack } from 'svelte';
  import { vault } from './vault.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { assetPath, restoreVaultRevision, restoreVaultTrash, vaultHistory, vaultNote, vaultRevision, vaultTrash } from '../../lib/api/vault';
  import { ApiError, authedBlobUrl } from '../../lib/api/client';
  import type { VaultRevision, VaultRevisionDetail, VaultTrashEntry } from '../../lib/api/types';
  import DiffView from '../../lib/components/DiffView.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { HISTORY_PAGE, joinHistory } from './historyPage';

  const dateTimeFmt = getDateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  const fmtTime = (iso: string): string => {
    const t = Date.parse(iso);
    return Number.isNaN(t) ? iso : dateTimeFmt.format(t);
  };

  let { mode }: { mode: 'trash' | 'history' } = $props();
  let trash = $state.raw<VaultTrashEntry[]>([]);
  let revisions = $state.raw<VaultRevision[]>([]);
  let selected = $state.raw<VaultRevisionDetail | null>(null);
  let requestedRevisionId = $state<string | null>(null);
  let detailLoading = $state(false);
  let phoneOpen = $state(false);
  let currentHash = $state<string | null>(null);
  let currentContent = $state<string | null>(null);
  /** The open edit's file as someone saved it since: not used until the person takes it. */
  let moved = $state.raw<{ hash: string; raw: string | null } | null>(null);
  let compareWithCurrent = $state(false);
  let diffMode = $state<'line' | 'split'>('line');
  let trashQuery = $state('');
  let trashVisibleLimit = $state(100);
  let busy = $state(false);
  let more = $state(false);
  let loading = $state(false);
  let error = $state('');
  let destination = $state<Record<string, string>>({});
  let seq = 0;
  let detailSeq = 0;
  let autoSelectedSeq = -1;

  // Hoist Date.parse(vault.historySince) outside the filter loop.
  const sinceMs = $derived(vault.historySince ? Date.parse(vault.historySince) : NaN);
  const visibleRevisions = $derived.by(() => {
    if (!Number.isFinite(sinceMs)) return revisions;
    return revisions.filter((r) => Date.parse(r.created_at) >= sinceMs);
  });

  // Filtered + date-grouped trash entries (capped to trashVisibleLimit to avoid mounting huge lists at once).
  const trashMatches = $derived.by(() => {
    const q = trashQuery.trim().toLowerCase();
    return q ? trash.filter((e) => e.original_path.toLowerCase().includes(q)) : trash;
  });
  const trashGroups = $derived.by(() => {
    const list = trashMatches.slice(0, trashVisibleLimit);
    const nowDay = new Date();
    const startToday = new Date(nowDay.getFullYear(), nowDay.getMonth(), nowDay.getDate()).getTime();
    const startYesterday = startToday - 86_400_000;
    const startWeek = startToday - 6 * 86_400_000;
    const buckets: { label: string; items: VaultTrashEntry[] }[] = [
      { label: 'Today', items: [] },
      { label: 'Yesterday', items: [] },
      { label: 'Earlier this week', items: [] },
      { label: 'Older', items: [] },
    ];
    for (const e of list) {
      const t = Date.parse(e.deleted_at);
      if (t >= startToday) buckets[0].items.push(e);
      else if (t >= startYesterday) buckets[1].items.push(e);
      else if (t >= startWeek) buckets[2].items.push(e);
      else buckets[3].items.push(e);
    }
    return buckets.filter((b) => b.items.length > 0);
  });

  async function load(id: number, path: string) {
    const request = ++seq, workspace = vault.wsId;
    loading = true; error = ''; listFailed = false; selected = null; requestedRevisionId = null; detailLoading = false; autoSelectedSeq = -1; currentContent = null; moved = null; compareWithCurrent = false; detailSeq++; trashVisibleLimit = 100;
    trash = []; revisions = []; more = false;
    try {
      if (mode === 'trash') {
        const data = await vaultTrash(workspace, id);
        if (request === seq && vault.current?.id === id && vault.wsId === workspace) trash = data;
      } else {
        const data = await vaultHistory(workspace, id, path);
        if (request === seq && vault.current?.id === id && vault.wsId === workspace) {
          revisions = data;
          more = data.length === HISTORY_PAGE;
        }
      }
    } catch (e) { if (request === seq && vault.current?.id === id && vault.wsId === workspace) { error = loadErrorText(e); listFailed = true; } }
    finally { if (request === seq) { loading = false; ready = true; } }
  }

  // A note deleted, restored or saved elsewhere moves the vault's index, which the
  // page polls: re-read behind what is shown. Twice, because the index can move just
  // before the write behind it is recorded as finished. A failed read stays owed.
  const isPageActive = usePageActive();
  let listFailed = false;
  let owed = 0;
  let ready = false; // the first read of this view is done
  async function follow(signal: AbortSignal): Promise<void> {
    if (!owed || !ready || !vault.current || loading || busy) return;
    const id = vault.current.id, workspace = vault.wsId, path = vault.historyPath, request = seq;
    const here = () => !signal.aborted && request === seq && !loading && !busy && vault.current?.id === id && vault.wsId === workspace;
    if (mode === 'trash') {
      const data = await vaultTrash(workspace, id);
      if (!here()) return;
      trash = data;
    } else {
      const data = await vaultHistory(workspace, id, path);
      if (!here()) return;
      ({ rows: revisions, more } = joinHistory(data, revisions, more));
      const open = selected;
      const now = open && !detailLoading ? await readCurrent(workspace, id, open.path) : null;
      // The hash guards a restore: it stays the one the person saw until they take the new version.
      if (now && here() && selected === open) moved = now.hash === currentHash ? null : now;
    }
    if (listFailed) { error = ''; listFailed = false; }
    owed -= 1;
  }
  function useMoved(): void {
    if (!moved) return;
    currentHash = moved.hash; currentContent = moved.raw; moved = null;
  }
  $effect(() => {
    const poller = pagePollWhileVisible(follow, { ms: 5000, immediate: false }, isPageActive);
    $effect(() => {
      if (!vault.status?.generation) return;
      owed = 2;
      poller.now({ background: true });
    });
    return () => poller.stop();
  });

  // Auto-select newest edit once per history load unless the user already requested one.
  $effect(() => {
    if (mode !== 'history' || loading || requestedRevisionId !== null || autoSelectedSeq === seq) return;
    const first = visibleRevisions[0];
    if (first) {
      autoSelectedSeq = seq;
      untrack(() => void selectRevision(first, false));
    }
  });

  $effect(() => {
    const id = vault.current?.id, path = vault.historyPath;
    void vault.wsId; void mode;
    seq++; detailSeq++; loading = false; ready = false;
    if (!id) { trash = []; revisions = []; selected = null; requestedRevisionId = null; detailLoading = false; autoSelectedSeq = -1; return; }
    const timer = setTimeout(() => void load(id, path), 250);
    return () => { clearTimeout(timer); seq++; detailSeq++; };
  });

  async function loadOlder() {
    if (!vault.current || !revisions.length || loading) return;
    const id = vault.current.id, workspace = vault.wsId, request = seq;
    loading = true;
    try {
      const data = await vaultHistory(workspace, id, vault.historyPath, revisions[revisions.length - 1].id);
      if (request === seq && vault.current?.id === id && vault.wsId === workspace) { revisions = [...revisions, ...data]; more = data.length === HISTORY_PAGE; }
    } catch (e) { if (request === seq && vault.current?.id === id && vault.wsId === workspace) error = loadErrorText(e); }
    finally { if (request === seq) loading = false; }
  }

  /** The file as it is now; a deleted one has no hash. */
  async function readCurrent(workspace: string, id: number, path: string): Promise<{ hash: string; raw: string | null }> {
    try {
      if (/\.md$/i.test(path)) {
        // Single request: vaultNote already returns both raw text and SHA-256 meta.hash.
        const n = await vaultNote(workspace, id, path);
        return { hash: n.meta.hash, raw: n.raw };
      }
      const url = await authedBlobUrl(assetPath(workspace, id, path));
      try {
        const bytes = await (await fetch(url)).arrayBuffer();
        const digest = await crypto.subtle.digest('SHA-256', bytes);
        return { hash: [...new Uint8Array(digest)].map(b => b.toString(16).padStart(2, '0')).join(''), raw: null };
      } finally { URL.revokeObjectURL(url); }
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return { hash: '', raw: null };
      throw e;
    }
  }

  async function selectRevision(entry: VaultRevision, openPhone = true) {
    if (!vault.current) return;
    if (openPhone) phoneOpen = true;
    if (requestedRevisionId === entry.id && (selected?.id === entry.id || detailLoading)) return;
    const request = ++detailSeq, id = vault.current.id, workspace = vault.wsId;
    requestedRevisionId = entry.id;
    detailLoading = true;
    error = ''; selected = null; currentHash = null; currentContent = null; moved = null;
    try {
      const detail = await vaultRevision(workspace, id, entry.id);
      const { hash, raw: liveRaw } = await readCurrent(workspace, id, entry.path);
      if (request !== detailSeq || vault.current?.id !== id || vault.wsId !== workspace) return;
      selected = detail; currentHash = hash; currentContent = liveRaw;
    } catch (e) { if (request === detailSeq) error = loadErrorText(e); }
    finally { if (request === detailSeq) detailLoading = false; }
  }

  async function restoreTrash(entry: VaultTrashEntry) {
    if (!vault.current || busy) return;
    const id = vault.current.id, workspace = vault.wsId, request = seq;
    busy = true; error = '';
    try {
      const result = await restoreVaultTrash(workspace, id, entry.id, destination[entry.id]?.trim() || undefined);
      toasts.success('Restored', result.path);
      if (request !== seq || vault.current?.id !== id || vault.wsId !== workspace) return;
      await load(id, vault.historyPath);
      await vault.refreshTree();
      await vault.refreshStatus();
    } catch (e) { if (request === seq) error = loadErrorText(e); }
    finally { busy = false; }
  }

  async function restoreRevision(version: 'before' | 'after') {
    if (!vault.current || !selected || currentHash === null || busy) return;
    const entry = selected, id = vault.current.id, workspace = vault.wsId, request = seq;
    busy = true; error = '';
    try {
      await restoreVaultRevision(workspace, id, entry.id, version, currentHash);
      toasts.success(`Restored the ${version} version`, entry.path);
      if (request !== seq || vault.current?.id !== id || vault.wsId !== workspace) return;
      await load(id, vault.historyPath);
      await vault.refreshTree();
      await vault.refreshOpenNote();
    } catch (e) { if (request === seq) error = loadErrorText(e); }
    finally { busy = false; }
  }

  function openSelectedNote(): void {
    if (!selected) return;
    if (/\.md$/i.test(selected.path)) void vault.open(selected.path);
    else void vault.openFile(selected.path);
  }
</script>

<section class="recovery" aria-label={mode === 'trash' ? 'Vault trash' : 'Vault edit history'}>
  <header>
    <h2>{mode === 'trash' ? 'Trash' : 'Edit history'}</h2>
    <button type="button" class="btn small" disabled={loading} onclick={() => vault.current && void load(vault.current.id, vault.historyPath)}><Icon name="refresh" size={12} /> Refresh</button>
  </header>
  {#if error}
    <LoadState
      what={mode === 'trash' ? 'the trash' : 'the edit history'}
      variant="compact"
      {error}
      empty={mode === 'trash' ? trash.length === 0 : visibleRevisions.length === 0}
      onretry={() => vault.current && void load(vault.current.id, vault.historyPath)}
    />
  {/if}
  {#if mode === 'trash'}
    <p>Restore to the original path or enter a new destination. Existing files are never replaced.</p>
    {#if trash.length > 0}
      <div class="trash-search">
        <input dir="ltr" class="input" type="search" aria-label="Filter trash by path" bind:value={trashQuery} placeholder="Filter deleted items…" />
        {#if trashQuery}<button type="button" class="btn small ghost" onclick={() => (trashQuery = '')}>Clear</button>{/if}
      </div>
    {/if}
    {#if loading}<Skeleton rows={3} height={36} label="the trash" />
    {:else if trash.length === 0 && !error}<p>The trash is empty. Notes you move to trash show up here until you restore them.</p>
    {:else if trashGroups.length === 0}<p>No deleted items match “{trashQuery}”.</p>{/if}
    {#each trashGroups as grp (grp.label)}
      <h3 class="trash-group">{grp.label} ({grp.items.length})</h3>
      {#each grp.items as entry (entry.id)}
        <article class="trash-entry">
          <div><strong>{entry.original_path}</strong><small title={fmtTime(entry.deleted_at)}>Deleted {rel(entry.deleted_at, { long: true })} · {entry.kind === 'dir' ? 'Folder' : 'File'}</small></div>
          <label>Restore path<input dir="ltr" aria-label={`Restore path for ${entry.original_path}`} placeholder={entry.original_path} bind:value={destination[entry.id]} /></label>
          <button type="button" class="btn small" disabled={busy} onclick={() => void restoreTrash(entry)}>Restore</button>
        </article>
      {/each}
    {/each}
    {#if trashMatches.length > trashVisibleLimit}
      <div class="actions">
        <button type="button" class="btn small" onclick={() => (trashVisibleLimit += 100)}>Show more ({trashMatches.length - trashVisibleLimit} remaining)</button>
      </div>
    {/if}
  {:else}
    <p>Review saved before/after versions of editor and agent writes. Restoring creates another recoverable edit.</p>
    {#if vault.historySince}<p>Changes since {fmtTime(vault.historySince)} <button type="button" class="btn small ghost" onclick={() => { vault.historySince = ''; vault.persistView(); }}>Show all dates</button></p>{/if}
    <div class="history-layout">
      <ListDetail
        module="vault"
        pane="revisions"
        name="Edits"
        open={phoneOpen && (!!selected || detailLoading)}
        onback={() => (phoneOpen = false)}
        empty={!loading && !error && !vault.historyPath.trim() && visibleRevisions.length === 0}
      >
        {#snippet list()}
          <ListPane count={visibleRevisions.length} loading={loading && revisions.length === 0}>
            {#snippet searchRow()}
              <input class="input" dir="ltr" type="search" aria-label="History file path" bind:value={vault.historyPath} placeholder="Filter by file path" />
            {/snippet}
            {#each visibleRevisions as entry (entry.id)}
              <SideRow
                icon="clock"
                title={entry.path}
                meta="{rel(entry.created_at, { long: true })} · {entry.reason}{entry.committed ? '' : ' · write not confirmed'}"
                tip={fmtTime(entry.created_at)}
                selected={requestedRevisionId === entry.id}
                onclick={() => void selectRevision(entry)}
              />
            {:else}
              <p class="none">No edits match “{vault.historyPath.trim()}”. <button type="button" class="btn small ghost" onclick={() => (vault.historyPath = '')}>Clear</button></p>
            {/each}
            {#snippet footer()}
              {#if more}<button type="button" class="btn small" disabled={loading} onclick={() => void loadOlder()}>Load older edits</button>{/if}
            {/snippet}
          </ListPane>
        {/snippet}
        <div class="revision-detail">
          {#if visibleRevisions.length === 0 && !loading && !error && !vault.historyPath.trim()}
            <p>No recorded edits. History begins with writes made after this feature was installed.</p>
          {:else if detailLoading && !selected}
            <Skeleton rows={4} height={28} label="revision diff" />
          {:else if selected}
            <div class="rev-head">
              <h3><button type="button" class="title-link" title="Open note" onclick={openSelectedNote}>{selected.path}</button></h3>
              <div class="rev-controls">
                {#if currentContent !== null}
                  <button
                    type="button"
                    class="btn small"
                    class:primary={compareWithCurrent}
                    aria-pressed={compareWithCurrent}
                    onclick={() => (compareWithCurrent = !compareWithCurrent)}
                  >Compare with current note</button>
                {/if}
                <div class="segmented" role="group" aria-label="Diff view mode">
                  <button type="button" class:active={diffMode === 'line'} aria-pressed={diffMode === 'line'} onclick={() => (diffMode = 'line')}>Unified</button>
                  <button type="button" class:active={diffMode === 'split'} aria-pressed={diffMode === 'split'} onclick={() => (diffMode = 'split')}>Split</button>
                </div>
              </div>
            </div>
            {#if moved}
              <Notice announce="This file changed after you opened this edit." action={{ label: 'Use the current version', onclick: useMoved, testid: 'history-use-current' }} testid="history-moved">
                This file {moved.hash ? 'changed' : 'was deleted'} after you opened this edit. A restore is refused until you use the current version.
              </Notice>
            {/if}
            <div class="actions">
              <button type="button" class="btn small" disabled={busy || selected.before === null || currentHash === null} onclick={() => void restoreRevision('before')}>Restore before version</button>
              <button type="button" class="btn small" disabled={busy || currentHash === null} onclick={() => void restoreRevision('after')}>Restore after version</button>
            </div>
            {@const diffBefore = compareWithCurrent && currentContent !== null ? selected.after : (selected.before ?? '')}
            {@const diffAfter = compareWithCurrent && currentContent !== null ? currentContent : selected.after}
            {#if diffBefore.length + diffAfter.length <= 500_000}
              <DiffView before={diffBefore} after={diffAfter} mode={diffMode} contextLines={4} />
            {:else}
              <p>This revision is large. Full versions are available below; restore always uses the complete content.</p>
              <details><summary>Before version</summary><pre>{diffBefore || '(File did not exist)'}</pre></details>
              <details><summary>After version</summary><pre>{diffAfter}</pre></details>
            {/if}
          {:else}<p>Select an edit to compare its versions.</p>{/if}
        </div>
      </ListDetail>
    </div>
  {/if}
</section>

<style>
  .recovery { padding: 18px; overflow: auto; min-height: 0; height: 100%; color: var(--text); display: flex; flex-direction: column; }
  .recovery > * { flex: none; }
  header, .actions, .rev-head, .rev-controls { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  header, .rev-head { justify-content: space-between; }
  h2 { margin: 0; font-size: var(--fs-xl); }
  h3 { overflow-wrap: anywhere; font-size: var(--fs-m); margin: 8px 0; }
  .title-link { background: none; border: none; padding: 0; color: var(--accent-text); font: inherit; font-weight: 600; cursor: pointer; text-align: start; }
  .title-link:hover { text-decoration: underline; }
  .trash-search { display: flex; align-items: center; gap: 8px; max-width: 420px; margin: 4px 0 8px; }
  .trash-search input { flex: 1; min-width: 0; }
  .trash-group { font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.06em; color: var(--text-dim); margin: 12px 0 4px; }
  p, small, label { font-size: var(--fs-s); color: var(--text-dim); }
  .trash-entry input { padding: 6px 8px; border: 1px solid var(--border); background: var(--bg); color: var(--text); border-radius: var(--radius-s); font: inherit; min-width: 0; max-width: 100%; box-sizing: border-box; }
  .trash-entry { display: flex; align-items: center; gap: 12px; padding: 12px 0; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .trash-entry > div { flex: 1; min-width: 180px; overflow-wrap: anywhere; } small { display: block; margin-top: 4px; }
  label { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .recovery > .history-layout { flex: 1 0 360px; display: flex; min-height: 0; margin-top: 14px; border-block-start: 1px solid var(--separator); }
  .revision-detail { flex: 1; min-width: 0; overflow: auto; padding: 0 16px 16px; }
  .actions { margin-bottom: 12px; }
  .none { padding-inline: 8px; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 500px; overflow: auto; font-size: var(--fs-s); }
</style>
