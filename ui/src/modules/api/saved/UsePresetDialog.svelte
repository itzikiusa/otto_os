<script lang="ts">
  // One preset on every request of a collection or folder.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import type { ApiSavedKind, ApiUsePresetResp, Id } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import PresetTags from './PresetTags.svelte';

  let { collection, onclose }: { collection: { id: Id; name: string; requests: number }; onclose: () => void } = $props();
  const uid = $props.id();
  const GROUPS: { kind: ApiSavedKind; label: string }[] = [{ kind: 'auth', label: 'Logins' }, { kind: 'headers', label: 'Headers' }, { kind: 'script', label: 'Scripts' }];

  let picked = $state('');
  let slot = $state<'pre' | 'post'>('pre');
  let replace = $state(false);
  let busy = $state(false);
  let error = $state('');
  let result = $state.raw<ApiUsePresetResp | null>(null);
  const part = $derived(savedParts.byId.get(picked) ?? savedParts.of('auth')[0] ?? savedParts.of('headers')[0] ?? savedParts.of('script')[0]);
  const done = $derived(!result?.changed.length ? 'No request was changed.' : `${plural(result.changed.length, 'request')} now ${result.changed.length === 1 ? 'uses' : 'use'} “${part?.name}”.`);
  const reload = () => void savedParts.refresh();
  $effect(() => untrack(reload));

  async function use(): Promise<void> {
    if (!part || busy) return;
    busy = true;
    error = '';
    try {
      result = await savedParts.use(part.id, { collection_id: collection.id, ...(part.kind === 'script' ? { slot } : {}), ...(part.kind === 'auth' && replace ? { replace } : {}) });
      reload();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Use a preset in “{collection.name}”" width={480} dismissable={!busy} {onclose}>
  {#if result}
    <p use:announceShown={done}>{done}</p>
    {#if result.skipped.length}
      <p class="dim">{plural(result.skipped.length, 'request')} left as {result.skipped.length === 1 ? 'it was' : 'they were'}:</p>
      <ul>{#each result.skipped as r (r.id)}<li><span>{r.name}</span><span class="dim">{r.reason}</span></li>{/each}</ul>
    {/if}
  {:else}
    <LoadState what="the presets" loading={savedParts.loading && !savedParts.loaded} error={savedParts.loaded ? null : savedParts.error} empty={!part} onretry={reload}>
      {#snippet emptyView()}<EmptyState icon="layers" title="No presets yet" body="Choose “Save as preset…” beside a login, headers or a script of a request. An agent can make them for you too." />{/snippet}
      <form id="{uid}-form" onsubmit={(e) => { e.preventDefault(); void use(); }}>
        <div class="field">
          <label for="{uid}-preset">Preset</label>
          <select id="{uid}-preset" class="input" value={part?.id} onchange={(e) => (picked = e.currentTarget.value)}>
            {#each GROUPS as g (g.kind)}{#if savedParts.of(g.kind).length}<optgroup label={g.label}>{#each savedParts.of(g.kind) as p (p.id)}<option value={p.id}>{p.name}</option>{/each}</optgroup>{/if}{/each}
          </select>
        </div>
        {#if part?.needs_key || part?.by_agent}<div class="tags"><PresetTags {part} /></div>{/if}
        {#if part?.kind === 'script'}
          <div class="field">
            <label for="{uid}-slot">When it runs</label>
            <select id="{uid}-slot" class="input" bind:value={slot}><option value="pre">Before sending</option><option value="post">After the response</option></select>
          </div>
        {:else if part?.kind === 'auth'}
          <label class="check"><input type="checkbox" bind:checked={replace} />Also replace the login of requests that have another one</label>
        {/if}
        <p class="dim">{collection.requests === 1 ? 'The request' : `All ${plural(collection.requests, 'request')}`} in “{collection.name}”, folders included. Each of them follows the preset when it changes.</p>
      </form>
    </LoadState>
    {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {/if}
  {#snippet footer()}
    {#if result}<button type="button" class="btn primary" onclick={onclose}>Done</button>
    {:else}
      <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
      {#if part}<button type="submit" form="{uid}-form" class="btn primary" disabled={busy}>{busy ? 'Working…' : 'Use preset'}</button>{/if}
    {/if}
  {/snippet}
</Modal>

<style>
  form { display: flex; flex-direction: column; gap: 10px; }
  form .field { margin-block-end: 0; }
  p { margin: 0; font-size: var(--fs-m); line-height: 1.45; }
  p.dim { font-size: var(--fs-s); }
  .dim { color: var(--text-dim); }
  .tags { display: flex; align-items: center; gap: 6px; }
  .check { display: flex; align-items: center; gap: 8px; font-size: var(--fs-s); }
  .error { margin-block-start: 10px; font-size: var(--fs-s); color: var(--danger); }
  ul { list-style: none; max-block-size: 240px; overflow-y: auto; margin: 8px 0 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); }
  p + p { margin-block-start: 12px; }
  li { display: flex; flex-wrap: wrap; gap: 0 8px; justify-content: space-between; padding: 8px 12px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  li + li { border-block-start: 1px solid var(--separator); }
  @media (max-width: 640px), (pointer: coarse) { select, .check { min-block-size: 44px; } }
</style>
