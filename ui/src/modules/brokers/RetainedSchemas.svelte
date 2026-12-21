<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import type { BrokerCompatCheckReq, BrokerSchemaVersionDetail, ConsumeResp } from '../../lib/api/types';
  import type { CompatCheckResp, SchemaVersion } from './types';
  import { sampledSchemas, topicSubject } from './schemaInspection';

  let { clusterId, subject, versions, candidate }: {
    clusterId: string; subject: string; versions: SchemaVersion[]; candidate: string;
  } = $props();
  const match = $derived(topicSubject(subject));
  let busy = $state(false);
  let error = $state('');
  let lines = $state.raw<string[]>([]);
  let active: AbortController | undefined;
  $effect(() => {
    void subject; void candidate; void clusterId; void versions;
    lines = []; error = ''; busy = false;
    return () => active?.abort();
  });

  async function forecast() {
    if (busy || !match || !candidate.trim()) return;
    const ctl = new AbortController();
    active = ctl;
    const { signal } = ctl;
    const target = match;
    const base = '/brokers/clusters/' + encodeURIComponent(clusterId);
    const registry = base + '/schema-registry/subjects/' + encodeURIComponent(subject);
    const checked = candidate;
    const sample = (type: 'beginning' | 'latest') => api.post<ConsumeResp>(
      base + '/topics/' + encodeURIComponent(target.topic) + '/consume',
      { start: { type }, limit: 100, mask: true, preview: true, decode: 'auto' }, signal);
    lines = []; error = ''; busy = true;
    let stage = 'Kafka sample';
    try {
      const [first, last] = await Promise.all([sample('beginning'), sample('latest')]);
      signal.throwIfAborted();
      const ids = sampledSchemas([...first.messages, ...last.messages], target.field);
      const results: string[] = [];
      if (!ids.size) results.push('No schema IDs recognized. Compatibility is unknown.');
      stage = 'Schema Registry';
      // Bound registry traffic for subjects with thousands of versions.
      const selected = versions.length > 20 ? [...versions.slice(0, 10), ...versions.slice(-10)] : versions;
      for (const { version } of selected) {
        if (!ids.size) break;
        const v = await api.get<BrokerSchemaVersionDetail>(registry + '/versions/' + version, signal);
        signal.throwIfAborted();
        if (!ids.has(v.id)) continue;
        const body: BrokerCompatCheckReq = { schema: checked, schema_type: v.schema_type, version };
        if (v.schema_type === 'AVRO') body.avro_writer_id = v.id;
        const result = await api.post<CompatCheckResp>(registry + '/compatibility', body, signal);
        signal.throwIfAborted();
        const outcome = result.reader === 'full' ? 'Reader compatible'
          : result.reader === 'incompatible' ? 'Reader incompatible'
          : result.reader === 'partial' ? 'Reader partially compatible'
          : `Reader unknown · registry policy ${result.compatible ? 'passed' : 'failed'}`;
        results.push(`v${version} · #${v.id} · ${ids.get(v.id)} sampled · ${outcome} ${result.messages.join(' ')}`);
        ids.delete(v.id);
      }
      for (const id of ids.keys()) results.push(`#${id} · version unknown in the checked history`);
      if (!signal.aborted) lines = results;
    } catch (e) {
      if (!signal.aborted) error = stage + ' failed. ' + loadErrorText(e);
    } finally {
      if (!signal.aborted) busy = false;
    }
  }
</script>
{#if match}
  <details>
    <summary>TopicNameStrategy · {match.topic} · {match.field}</summary>
    <p>Checks the proposed Avro reader against writers found in up to 100 early and 100 recent records. Other formats report registry policy only. For long histories only the oldest and newest 10 versions are searched. Unseen records remain unchecked.</p>
    <button type="button" class="btn small" disabled={busy || !candidate.trim()} onclick={forecast}>
      {busy ? 'Checking…' : error ? 'Check again' : 'Check retained versions'}
    </button>
    {#if error}<p class="err" use:announceShown={error}>{error}</p>{/if}
    <div role="status">{#each lines as line}<p>{line}</p>{/each}</div>
  </details>
{:else}
  <p>No topic can be inferred from this subject. TopicNameStrategy uses a -key or -value suffix.</p>
{/if}
<style>
  details { font-size: var(--fs-s); overflow-wrap: anywhere; margin-block: 8px; }
  summary { cursor: pointer; }
  p { color: var(--text-dim); font-size: var(--fs-s); }
  p.err { color: var(--danger); }
</style>
