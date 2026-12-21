<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { BrokerTopicDefaults, TopicDetail } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  let { clusterId, detail }: { clusterId: string; detail: TopicDetail } = $props();
  const ids = $derived([...new Set(detail.partitions.flatMap(p => p.replicas))].sort((a,b) => a - b));
  let selected = $state<number | null>(null);
  const broker = $derived(selected ?? ids[0]);
  let defaults = $state.raw<BrokerTopicDefaults | null>(null);
  let error = $state(''), busy = $state(false);
  let controller: AbortController | undefined;
  $effect(() => {
    void clusterId; void detail; void broker;
    busy = false; defaults = null; error = '';
    return () => controller?.abort();
  });
  async function compare() {
    if (busy) return;
    busy = true; error = '';
    const owner = clusterId, topic = detail.name, id = broker;
    controller = new AbortController();
    const { signal } = controller;
    const current = () => !signal.aborted && clusterId === owner && detail.name === topic && id === broker;
    try {
      const result = await api.get<BrokerTopicDefaults>(`/brokers/clusters/${encodeURIComponent(owner)}/topics/${encodeURIComponent(topic)}/configs?defaults_for=${id}`, signal);
      if (current()) {
        if (Array.isArray(result)) throw new Error('Broker comparison requires a newer daemon.');
        defaults = result;
      }
    } catch (e) { if (current()) error = loadErrorText(e); }
    finally { if (current()) busy = false; }
  }
</script>
{#if ids.length}
  <details>
    <summary>Compare broker defaults</summary>
    <select value={broker} onchange={e => selected = Number(e.currentTarget.value)} aria-label="Replica broker">
      {#each ids as id}<option value={id}>Broker #{id}</option>{/each}
    </select>
    <button type="button" class="btn small" onclick={compare} disabled={busy}>Compare</button>
    <LoadState variant="compact" what="broker defaults" loading={busy} {error} empty={!defaults} onretry={compare} />
    {#if defaults}
      <p>Only supported settings in matching units are shown. Broker defaults can vary across replicas.</p>
      <table>
        <thead><tr><th>Setting</th><th>Topic</th><th>Broker #{broker}</th><th>Comparison</th></tr></thead>
        <tbody>
          {#each detail.configs.filter(c => !c.is_sensitive && c.value != null && Object.hasOwn(defaults!, c.name)) as c}
            <tr><td>{c.name}</td><td>{c.value}</td><td>{defaults[c.name]}</td><td>{c.value === defaults[c.name] ? 'Same' : 'Different'}</td></tr>
          {:else}
            <tr><td colspan="4">No comparable defaults returned.</td></tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </details>
{/if}
<style>
  details { padding: 6px 12px; font-size: var(--fs-s); max-block-size: 32vh; overflow: auto; }
  summary { cursor: pointer; }
  th, td { text-align: start; padding: 4px 8px; border-block-end: 1px solid var(--border); }
  p { color: var(--text-dim); }
</style>
