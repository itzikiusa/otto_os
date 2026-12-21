<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { untrack } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { AthenaExecution } from '../../lib/api/types';
  import { fmtBytes } from './util';
  import { observeScans, readSaved, saveRevision, savedScope, type SavedSql } from './athenaSaved';

  let { accountId, region, group, sql, history, load }: {
    accountId: string; region: string; group: string; sql: string;
    history: AthenaExecution[]; load: (sql: string) => void;
  } = $props();
  const key = $derived(savedScope(auth.me?.id ?? '', accountId, region, group));
  let items = $state.raw<SavedSql[]>([]);
  let error = $state('');

  function write(rows: SavedSql[]) {
    const raw = JSON.stringify(rows);
    lsSet(key, raw);
    if (lsGet(key) !== raw) {
      error = 'Local storage is full or unavailable. Couldn’t save the changes.';
      return;
    }
    error = '';
    items = rows;
  }
  $effect(() => {
    const raw = lsGet(key), saved = readSaved(raw);
    const rows = observeScans(saved, history);
    items = rows;
    error = '';
    if (saved.length && JSON.stringify(rows) !== raw) untrack(() => write(rows));
  });

  async function save() {
    const scope = key, text = sql.trim();
    const name = (await confirmer.promptText('Use the same name to save another revision. SQL stays in this browser.', {
      title: 'Save query locally', confirmLabel: 'Save', placeholder: 'Daily orders',
    }))?.trim();
    if (!name || key !== scope) return;
    const next = saveRevision(items, name, text);
    if (next === items) { error = 'This exact revision is already saved.'; return; }
    write(observeScans(next, history));
  }

  const groups = $derived([...new Set(items.map(item => item.name))]);
  async function remove(name: string) {
    const scope = key;
    const ok = await confirmer.ask('Remove all local revisions and scan totals for “' + name + '”?', {
      title: 'Remove saved query', confirmLabel: 'Remove', danger: true,
    });
    if (ok && scope === key) write(items.filter(item => item.name !== name));
  }
</script>

<div class="saved">
  <div class="saved-line">
    <button class="btn small" disabled={!sql.trim() || !auth.me || !group} onclick={() => void save()}>Save editor SQL…</button>
    <span>{region} · {group || 'No workgroup selected'}</span>
  </div>
  <p>Scans include up to 200 measured executions per revision seen in this workgroup’s history, matched by exact SQL. Saved on this device.</p>
  {#if error}<p class="save-issue" use:announceShown={error}>{error}</p>{/if}
  {#each groups as name (name)}
    <div class="saved-line revision">
      <strong>{name}</strong>
      <button class="btn small" onclick={() => void remove(name)}>Remove all revisions…</button>
    </div>
    {#each items.filter(item => item.name === name) as item (item.revision)}
      <div class="saved-line result">
        <button class="btn small" onclick={() => load(item.sql)}>Load r{item.revision}</button>
        <code dir="ltr" title={item.sql}>{item.sql}</code>
        <span>{item.runs.length ? fmtBytes(item.runs.reduce((n, r) => n + r.bytes, 0)) + ' scanned · ' + item.runs.length + ' measured' : 'No measured runs'}</span>
      </div>
    {/each}
  {:else}
    <p>Save a query to compare its scan totals as you edit it.</p>
  {/each}
</div>

<style>
  .saved { padding: 10px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .saved-line { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .result { padding-block: 6px; }
  .revision { justify-content: space-between; padding-block: 10px; border-block-start: 1px solid var(--border); }
  p { color: var(--text-dim); }
  .save-issue { color: var(--warning); }
  code { flex: 1 1 160px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
