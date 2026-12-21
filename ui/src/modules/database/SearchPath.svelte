<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api } from '../../lib/api/client';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { QueryResult } from '../../lib/api/types';
  let loading = $state(false);
  let path = $state('');
  let error = $state('');
  let ctl: AbortController | undefined;
  $effect(() => {
    void database.selectedConn;
    void database.activeDb;
    void database.accessRevision;
    path = error = '';
    loading = false;
    return () => ctl?.abort();
  });
  async function inspect() {
    const conn = database.selectedConn;
    if (conn?.kind !== 'postgres' || loading) return;
    const current = connectionList.captureRevision(conn);
    const node = database.activeDb;
    const epoch = database.accessEpoch;
    const request = ctl = new AbortController();
    const valid = () => !request.signal.aborted && current() && database.selectedConnId === conn.id
      && database.activeDb === node && database.accessEpoch === epoch;
    loading = true;
    path = error = '';
    try {
      const result = await api.post<QueryResult>(database.connBase(conn.id) + '/query', {
        statement:'SHOW search_path', node, read_only:true,
      }, request.signal);
      if (valid()) path = String(result.rows[0]?.[0] ?? 'Unavailable');
    } catch (e) {
      if (valid()) error = loadErrorText(e);
    } finally {
      if (request === ctl) loading = false;
    }
  }
</script>
<div>
  <LoadState empty={loading || !!error} variant="compact" what="search path" {loading} error={error || null} onretry={inspect}>
    <button class="btn small" disabled={loading} onclick={() => void inspect()}>Show search path</button>
    <span role="status">{path && 'First match wins · ' + path}</span>
  </LoadState>
</div>
<style>
  div { padding: 6px; display: grid; gap: 4px; font-size: var(--fs-s); overflow-wrap: anywhere; }
</style>
