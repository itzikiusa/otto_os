<script lang="ts">
  import { onMount } from 'svelte';
  import { accessApi } from '../api/access';
  import type { EffectiveAccess, ResourceKind } from '../api/types';
  import { operationLabel, scopeHint } from '../access-options';
  import { loadErrorText } from '../loadError';
  import { auth } from '../stores/auth.svelte';
  import AccessDecision from './AccessDecision.svelte';
  import LoadState from './LoadState.svelte';

  let {kind, resourceId}: {kind: ResourceKind; resourceId: string} = $props();
  let child = $state('');
  let busy = $state(false);
  let error = $state('');
  let result = $state.raw<EffectiveAccess | null>(null);
  let op = $state('');
  const denied = $derived(Object.entries(result?.operations ?? {}).filter(([, d]) => !d.allowed));
  async function inspect() {
    if (busy) return;
    busy = true;
    result = null;
    error = '';
    try {
      result = await accessApi.capabilities(kind, resourceId, child.trim() || undefined);
      op = denied[0]?.[0] ?? '';
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
  onMount(() => { void inspect(); });
</script>

<div class="own">
  <p>Check your permissions and prepare a local request for a denied operation.</p>
  <form onsubmit={(event) => { event.preventDefault(); void inspect(); }}>
    <label>Child scope
      <input class="input" dir="auto" maxlength="4096" placeholder={scopeHint[kind]} bind:value={child}
        disabled={busy} oninput={() => { result = null; error = ''; }} />
    </label>
    <button class="btn" type="submit" disabled={busy}>Check access</button>
  </form>
  <LoadState what="your access" loading={busy} {error} empty={!result} onretry={inspect}>
    {#if result && denied.length}
      <label>Denied operation
        <select class="input" bind:value={op}>
          {#each denied as [name]}<option value={name}>{operationLabel(name)}</option>{/each}
        </select>
      </label>
      {#key op}<AccessDecision {result} {op} ownUsername={auth.me?.username} />{/key}
    {:else if result}
      <p>No operation is denied at this scope. Native permissions and approval checks still apply.</p>
    {/if}
  </LoadState>
</div>

<style>
  .own, label { display: grid; gap: 8px; min-inline-size: 0; }
  form { display: flex; align-items: end; gap: 8px; flex-wrap: wrap; }
  form label { flex: 1 1 220px; }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  select, input { min-inline-size: 0; max-inline-size: 100%; }
</style>
