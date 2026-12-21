<script lang="ts">
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import type { ApiCookie } from '../../lib/stores/apiClient/model';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  let { kind, onclose }: { kind: 'cookies' | 'variables'; onclose: () => void } = $props();
  let sources = $state.raw(new Map<ApiCookie, string>());
  $effect(() => {
    if (kind !== 'cookies') return;
    let active = true;
    sources = new Map();
    void apiClient.exec.cookieSources(apiClient.cookies, apiClient.requests, apiClient.draft.requestId)
      .then(next => { if (active) sources = next; }).catch(() => {});
    return () => { active = false; };
  });
  const varEntries = $derived(Object.entries(apiClient.runtimeVars));
  let newVarKey = $state('');
  let newVarVal = $state('');
  function addVar(): void {
    if (!newVarKey.trim()) return;
    if (Object.hasOwn(apiClient.runtimeVars, newVarKey.trim())) { toasts.error('Variable name already in use'); return; }
    apiClient.setRuntimeVar(newVarKey.trim(), newVarVal);
    newVarKey = newVarVal = '';
  }

  async function clearCookies(): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid || !(await confirmer.ask('Delete your API cookies in this workspace? Later requests won’t send them.', { title: 'Clear cookies', confirmLabel: 'Clear cookies' }))) return;
    if (apiClient.wsId() !== wid) return;
    await apiClient.clearCookies();
    if (!apiClient.cookies.length) apiClient.exec.clearCookieOrigins(wid);
  }

</script>

{#if kind === 'cookies'}
  <Modal title="Cookie jar" width={620} onclose={onclose}>
    <p class="tab-help">Cookies that responses set. Otto sends them back on later requests to the same site, like a browser. Sources reflect matching responses from this collection during this session.</p>
    <LoadState
      what="cookies"
      variant="compact"
      loading={apiClient.cookiesLoading}
      error={apiClient.cookiesError}
      empty={apiClient.cookies.length === 0}
      onretry={() => void apiClient.loadCookies()}
    >
      {#snippet emptyView()}<p class="dim-text">No cookies yet.</p>{/snippet}
      <table class="cookie-table">
        <thead><tr><th>Site</th><th>Name</th><th>Value</th></tr></thead>
        <tbody>
          {#each apiClient.cookies as c (`${c.domain}|${c.path}|${c.name}`)}
            <tr>
              <td class="mono">{c.domain}{c.path}</td><td class="mono">{c.name}</td>
              <td class="mono"><details><summary>Show value</summary>{c.value}</details></td>
            </tr>
            {#if sources.has(c)}
              <tr><td colspan="3">Inherited from {sources.get(c)}</td></tr>
            {/if}
          {/each}
        </tbody>
      </table>
    </LoadState>
    {#snippet footer()}
      <button class="btn danger" onclick={clearCookies} disabled={apiClient.cookies.length === 0}>Clear cookies…</button>
      <span class="grow"></span>
      <button class="btn" onclick={() => void apiClient.loadCookies()}>Refresh</button>
      <button class="btn primary" onclick={onclose}>Done</button>
    {/snippet}
  </Modal>
{:else}
  <Modal title="Session variables" width={560} onclose={onclose}>
    <p class="tab-help">Temporary values for this session only. They override the environment’s values of the same name and are cleared when Otto restarts. Scripts set them with <code>pm.environment.set()</code>.</p>
    <div class="kv-list">
      {#each varEntries as [k, v] (k)}
        <div class="kv-row">
          <input dir="ltr" class="input kv-key mono" aria-label="Variable name" value={k} onchange={(e) => { e.currentTarget.value = apiClient.renameRuntimeVar(k, e.currentTarget.value); }} />
          <input dir="ltr" class="input kv-val mono" aria-label="Value of {k}" value={v} oninput={(e) => apiClient.setRuntimeVar(k, (e.currentTarget as HTMLInputElement).value)} />
          <button class="icon-btn" title="Remove variable" aria-label="Remove variable" onclick={() => apiClient.removeRuntimeVar(k)}><Icon name="x" size={12} /></button>
        </div>
        {#if apiClient.exec.variableOrigin(k)}
          <span class="dim-text">Last set by {apiClient.exec.variableOrigin(k)}</span>
        {/if}
      {/each}
      <div class="kv-row">
        <input dir="ltr" class="input kv-key mono" placeholder="base_url" aria-label="New variable name" bind:value={newVarKey} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) addVar(); }} />
        <input dir="ltr" class="input kv-val mono" placeholder="https://api.example.com" aria-label="New variable value" bind:value={newVarVal} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) addVar(); }} />
        <button class="icon-btn" title="Add variable" aria-label="Add variable" onclick={addVar}><Icon name="plus" size={12} /></button>
      </div>
    </div>
    {#snippet footer()}
      <button class="btn primary" onclick={onclose}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .tab-help, .dim-text { font-size: var(--fs-s); color: var(--text-dim); }
  .kv-list { display: grid; gap: 6px; }
  .kv-row { display: flex; align-items: center; gap: 6px; min-inline-size: 0; }
  .kv-key { flex: 0 1 38%; min-inline-size: 0; }
  .kv-val { flex: 1; min-inline-size: 0; }
  .cookie-table { table-layout: fixed; width: 100%; border-collapse: collapse; font-size: var(--fs-s); margin-top: 8px; }
  .cookie-table th { text-align: start; color: var(--text-dim); font-weight: 600; font-size: var(--fs-xs); padding: 4px 6px; border-bottom: 1px solid var(--border); }
  .cookie-table td { padding: 4px 6px; border-bottom: 1px solid var(--border); overflow-wrap: anywhere; vertical-align: top; }
</style>
