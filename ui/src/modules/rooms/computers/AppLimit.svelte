<script lang="ts">
  // What other Macs may use here: everything, or only chosen apps. A choice is
  // saved as a whole: macOS may ask the person each time, so not at every tick.
  import { untrack } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteHostApp } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { appChoices, sameApps } from './model';

  interface Props {
    /** As saved; null = everything. */
    apps: string[] | null;
    busy: boolean;
    /** True when it was saved. */
    onsave: (apps: string[] | null) => Promise<boolean>;
  }
  let { apps, busy, onsave }: Props = $props();

  let draft = $state.raw<{ only: boolean; ids: string[] } | null>(null);
  const only = $derived(draft ? draft.only : !!apps);
  const ids = $derived(draft?.ids ?? apps ?? []);
  const next = $derived(only ? ids : null);
  const changed = $derived(!!draft && !sameApps(next, apps));

  let installed = $state.raw<RemoteHostApp[] | null>(null);
  let first = $state.raw<string[]>([]);
  let loading = $state(false);
  let error = $state('');
  let query = $state('');
  let asked = false;

  const all = $derived(appChoices(installed ?? [], first, ''));
  const shown = $derived(appChoices(installed ?? [], first, query));

  async function load(): Promise<void> {
    asked = true;
    loading = true;
    error = '';
    try {
      const list = await remoteWorkApi.hostApps();
      first = ids;
      installed = list;
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  // Only once somebody limits it: the list is not needed for Everything.
  $effect(() => {
    if (only) untrack(() => { if (!asked) void load(); });
  });

  function choose(id: string, on: boolean): void {
    draft = { only: true, ids: on ? [...ids, id] : ids.filter((x) => x !== id) };
  }
  async function save(): Promise<void> {
    if (await onsave(next)) draft = null;
  }
</script>

<fieldset disabled={busy} data-testid="app-limit">
  <legend>What other Macs may use</legend>
  <label><input type="radio" name="control-apps" checked={!only} onchange={() => (draft = { only: false, ids })} /> Everything</label>
  <label><input type="radio" name="control-apps" checked={only} onchange={() => (draft = { only: true, ids })} /> Only these apps</label>
  {#if only}
    <div class="choice">
      <LoadState what="the apps on this Mac" variant="compact" {loading} {error} empty={!all.length} onretry={() => void load()} rows={4}>
        {#snippet emptyView()}<p class="about">No apps were found on this Mac.</p>{/snippet}
        <input type="search" class="input app-find" dir="auto" aria-label="Find an app" placeholder="Find an app…" bind:value={query} />
        {#if shown.length}
          <div class="list" role="group" aria-label="Apps other Macs may use">
            {#each shown as a (a.id)}
              <label title={a.id}><input type="checkbox" checked={ids.includes(a.id)} onchange={(e) => choose(a.id, e.currentTarget.checked)} /> <span>{a.name}</span></label>
            {/each}
          </div>
        {:else}
          <p class="about">No app matches “{query.trim()}”.</p>
        {/if}
      </LoadState>
      <p class="about">{ids.length ? `${ids.length} chosen. Nothing else is shown or can be used, and nothing at all while this Mac is locked.` : 'Choose at least one app.'}</p>
    </div>
  {/if}
  {#if changed}
    {#if apps === null && only}<p class="about">Until you save, other Macs can use everything.</p>{/if}
    <div class="buttons">
      <button type="button" class="btn small" onclick={() => (draft = null)}>Cancel</button>
      <button type="button" class="btn small primary" disabled={only && !ids.length} title={only && !ids.length ? 'Choose at least one app' : undefined} onclick={() => void save()}>Save</button>
    </div>
  {/if}
</fieldset>

<style>
  fieldset { display: flex; flex-direction: column; gap: var(--sp-4); margin: 0; padding: 0; border: 0; min-inline-size: 0; font-size: var(--fs-m); }
  legend { padding: 0; margin-block-end: var(--sp-3); font-weight: 500; }
  label { display: flex; align-items: center; gap: var(--sp-4); min-inline-size: 0; overflow-wrap: anywhere; }
  label span { min-inline-size: 0; }
  .choice { display: flex; flex-direction: column; gap: var(--sp-4); padding-inline-start: var(--sp-7); }
  .choice .app-find { inline-size: 100%; max-inline-size: 320px; }
  .list { display: flex; flex-direction: column; gap: var(--sp-4); max-block-size: min(280px, 40vh); overflow-y: auto; padding: var(--sp-4) var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .list label { flex: none; }
  .about { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--sp-4); }
  @media (pointer: coarse) { label, .buttons button { min-block-size: var(--hit-min); } }
</style>
