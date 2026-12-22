<script lang="ts">
  // The API client's cookie jar: what responses set, one jar for the daemon.
  // It follows by itself while open: any send may set a cookie, and any window
  // may clear the jar.
  import { onDestroy } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';

  let { onclose }: { onclose: () => void } = $props();

  void apiClient.loadCookies();
  const live = pageLiveQuery({
    run: () => apiClient.refreshCookies(),
    on: ['api_history_appended'],
    fallbackMs: 30_000,
    immediate: false,
  }, usePageActive());
  useResourceSync({ kinds: ['api_cookie'], ignoreOwn: true, refetch: () => apiClient.refreshCookies() });
  onDestroy(() => live.stop());

  async function clearCookies(): Promise<void> {
    if (!(await confirmer.ask('Delete every cookie Otto has collected for the API client? Later requests won’t send them.', { title: 'Clear cookies', confirmLabel: 'Clear cookies' }))) return;
    await apiClient.clearCookies();
  }
</script>

<Modal title="Cookie jar" width={620} {onclose}>
  <p class="tab-help">Cookies that responses set. Otto sends them back on later requests to the same site, like a browser. They’re kept in memory until the daemon restarts.</p>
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
          <tr><td class="mono">{c.domain}</td><td class="mono">{c.name}</td><td class="mono cookie-val" title={c.value}>{c.value}</td></tr>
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

<style>
  .tab-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .dim-text { font-size: var(--fs-s); color: var(--text-dim); }
  .cookie-table { width: 100%; border-collapse: collapse; font-size: var(--fs-s); margin-top: 8px; }
  .cookie-table th { text-align: start; color: var(--text-dim); font-weight: 600; font-size: var(--fs-xs); padding: 4px 6px; border-bottom: 1px solid var(--border); }
  .cookie-table td { padding: 4px 6px; border-bottom: 1px solid var(--border); max-width: 200px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
