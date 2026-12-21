<script lang="ts">
  import { api } from '../../lib/api/client';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { INT_FMT } from '../../lib/dateFmt';
  import type { DbQueryPlan } from '../../lib/api/types';
  import { widgetEstimate } from './widget-query';

  let { id, statement }: { id: string; statement: string } = $props();
  const conn = $derived(database.connections.find(c => c.id === id));
  let busy = $state(false);
  let text = $state('');
  let ctl: AbortController | undefined;
  $effect(() => {
    void statement; void conn; void database.accessRevision;
    text = '';
    busy = false;
    return () => ctl?.abort();
  });
  async function estimate() {
    if (!conn || busy) return;
    const current = connectionList.captureRevision(conn);
    const epoch = database.accessEpoch;
    const request = ctl = new AbortController();
    busy = true;
    text = '';
    try {
      const plan = await api.post<DbQueryPlan>(database.connBase(id) + '/query-plan', {
        statement: statement.trim(), node: null,
      }, request.signal);
      if (request.signal.aborted || !current() || epoch !== database.accessEpoch) return;
      const value = widgetEstimate(plan);
      text = value ? value.label + ' · ' + INT_FMT.format(value.rows) : 'No row estimate available. Add a LIMIT before plotting.';
    } catch (e) {
      if (!request.signal.aborted) text = loadErrorText(e);
    } finally {
      if (request === ctl) busy = false;
    }
  }
</script>

{#if conn && ['mysql', 'postgres', 'clickhouse'].includes(conn.kind)}
  <div class="estimate">
    <button type="button" class="btn small" disabled={busy || !statement.trim()} onclick={estimate}>{busy ? 'Estimating…' : 'Estimate rows'}</button>
    <span>{text || 'Check EXPLAIN on ' + conn.name + ' before plotting a large query.'}</span>
  </div>
{/if}

<style>
  .estimate { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; font-size: var(--fs-s); overflow-wrap: anywhere; }
</style>
