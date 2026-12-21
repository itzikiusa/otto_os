<script module lang="ts">
  import type { ReplayResp as StoredReplayResp } from './types';

  // Persist partial-replay acknowledged-count warnings across Kafka tab switches
  // so returning to Replay never erases the duplicate-replay warning (#55).
  const partialReplayByTarget = new Map<string, StoredReplayResp>();
  const lastPartialByCluster = new Map<string, { source: string; target: string; result: StoredReplayResp }>();

  function replayWarningKey(clusterId: string, sourceTopic: string, targetTopic: string): string {
    return `${clusterId}\0${sourceTopic.trim()}\0${targetTopic.trim()}`;
  }
</script>

<script lang="ts">
  import RangePreview from './RangePreview.svelte';
  import { onDestroy, tick } from 'svelte';
  import { getCollator } from '../../lib/intlCache';
  const TOPIC_COLLATOR = getCollator();
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  // DLQ/Replay panel. Lets an operator re-publish selected messages from a
  // source topic to a target topic, with optional key/header transforms.
  // Evidence is recorded server-side (broker_replays table).

  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import type { BrokerCluster, TopicSummary } from '../../lib/api/types';
  import type { ReplayPrefill, ReplayResp, ReplaySelector } from './types';
  import { buildReplayPrefill, replayPrefillKey, shouldApplyReplayPrefill } from './messagePrefill';

  interface Props {
    cluster: BrokerCluster;
    prefill?: ReplayPrefill | null;
  }
  let { cluster, prefill = null }: Props = $props();

  const guarded = $derived(cluster.read_only || cluster.environment === 'prod');
  let topicNames = $state.raw<string[]>([]);

  let sourceTopic = $state('');
  let targetTopic = $state('');
  let selectorType = $state<'latest' | 'offset_range' | 'timestamp'>('latest');
  let count = $state(10);
  let partition = $state(0);
  let fromOffset = $state(0);
  let toOffset = $state(0);
  let timestampMs = $state('');
  let tsLimit = $state(50);
  // Optional transform.
  let setKey = $state('');
  let addHeaderKey = $state('');
  let addHeaderVal = $state('');

  let running = $state(false);
  // Switching a keyed cluster or leaving Replay retires an unanswered approval.
  function leaveReplay(): void { running = false; }
  onDestroy(leaveReplay);
  let result = $state.raw<ReplayResp | null>(null);
  let targetTopicEl = $state<HTMLInputElement>();
  let loadedClusterId: string | null = null;
  let lastAppliedPrefillKey: string | null = null;

  // Reset form/result and refresh topic suggestions when switching clusters;
  // restore any persisted partial-replay warning for this cluster (#55).
  $effect(() => {
    const cid = cluster.id;
    let alive = true;
    const switched = loadedClusterId !== null && loadedClusterId !== cid;
    loadedClusterId = cid;
    if (switched) {
      sourceTopic = '';
      targetTopic = '';
      selectorType = 'latest';
      result = null;
      lastAppliedPrefillKey = null;
    }
    const saved = lastPartialByCluster.get(cid);
    if (saved) {
      if (!sourceTopic) sourceTopic = saved.source;
      if (!targetTopic) targetTopic = saved.target;
      result = saved.result;
    }
    topicNames = [];
    void api
      .get<TopicSummary[]>(`/brokers/clusters/${encodeURIComponent(cid)}/topics`)
      .then((list) => {
        if (alive && cluster.id === cid) {
          topicNames = list.filter((t) => !t.internal).map((t) => t.name).sort((a, b) => TOPIC_COLLATOR.compare(a, b));
        }
      })
      .catch(() => {});
    return () => { alive = false; };
  });

  // Apply an incoming "Replay to topic…" prefill once per distinct key so
  // re-renders on the same cluster never overwrite the operator's edits.
  $effect(() => {
    if (!shouldApplyReplayPrefill(prefill, lastAppliedPrefillKey)) return;
    const next = buildReplayPrefill(prefill!);
    lastAppliedPrefillKey = replayPrefillKey(prefill);
    sourceTopic = next.sourceTopic;
    selectorType = next.selectorType;
    partition = next.partition;
    fromOffset = next.fromOffset;
    toOffset = next.toOffset;
    void tick().then(() => targetTopicEl?.focus());
  });

  // Why Replay is disabled, in words (a disabled button must say why).
  function validInteger(value: number, min: number, max = Number.MAX_SAFE_INTEGER): boolean {
    return Number.isSafeInteger(value) && value >= min && value <= max;
  }
  const blockReason = $derived.by(() => {
    if (cluster.read_only) return 'Read-only cluster — replaying messages is disabled';
    if (!sourceTopic.trim() || !targetTopic.trim()) return 'Enter a source and a target topic first';
    if (sourceTopic.trim() === targetTopic.trim()) return 'Source and target must be different topics';
    if (selectorType === 'latest' && !validInteger(count, 1, 5000)) return 'Count must be a whole number from 1 to 5000';
    if (selectorType === 'timestamp') {
      if (!timestampMs || !Number.isFinite(new Date(timestampMs).getTime())) return 'Choose a valid start time';
      if (!validInteger(tsLimit, 1, 5000)) return 'Limit must be a whole number from 1 to 5000';
    }
    if (selectorType === 'offset_range') {
      if (![partition, fromOffset, toOffset].every((n) => validInteger(n, 0))) return 'Partition and offsets must be non-negative whole numbers';
      if (toOffset < fromOffset) return '"To offset" must be at or after "From offset"';
      if (toOffset - fromOffset >= 5000) return 'Select at most 5000 offsets per replay';
    }
    return null;
  });

  function buildSelector(): ReplaySelector {
    if (selectorType === 'offset_range') {
      return { type: 'offset_range', partition, from: fromOffset, to: toOffset };
    }
    if (selectorType === 'timestamp') {
      return {
        type: 'timestamp',
        timestamp_ms: new Date(timestampMs).getTime(),
        limit: tsLimit,
      };
    }
    return { type: 'latest', count };
  }

  async function runReplay() {
    if (running || blockReason) {
      if (blockReason) toasts.error('Can’t replay yet', blockReason);
      return;
    }

    const body: Record<string, unknown> = {
      source_topic: sourceTopic.trim(),
      target_topic: targetTopic.trim(),
      selector: buildSelector(),
      confirm: guarded,
    };
    if (setKey.trim() || (addHeaderKey.trim() && addHeaderVal.trim())) {
      const transform: Record<string, unknown> = {};
      if (setKey.trim()) transform['set_key'] = setKey.trim();
      if (addHeaderKey.trim() && addHeaderVal.trim())
        transform['add_header'] = [addHeaderKey.trim(), addHeaderVal.trim()];
      body['transform'] = transform;
    }

    const clusterId = cluster.id;
    const target = () => JSON.stringify([cluster.id, cluster.bootstrap_servers, cluster.ssh,
      cluster.security_protocol, cluster.sasl_mechanism, cluster.sasl_username, cluster.environment, cluster.read_only]);
    const reviewed = target();
    const src = sourceTopic.trim();
    const tgt = targetTopic.trim();
    const warnKey = replayWarningKey(clusterId, src, tgt);
    const prior =
      (result?.error && result.source_topic === src && result.target_topic === tgt ? result : null) ??
      partialReplayByTarget.get(warnKey) ??
      null;
    running = true;
    try {
      const ok = await confirmProd({
        env: cluster.environment,
        verb: 'Replay',
        title: cluster.environment === 'prod' ? 'Replay on production?' : 'Replay messages?',
        where: `${cluster.name} · ${body.source_topic} → ${body.target_topic}${cluster.read_only ? ' (read-only cluster)' : ''}`,
        what: prior?.error
          ? `${plural(prior.count, 'message')} already acknowledged in the previous replay. Retrying can duplicate messages, including a failed send whose outcome is unknown.`
          : 'Produces the selected messages to the target topic.',
        danger: guarded || !!prior?.error,
      });
      if (!ok || !running) return;
      if (target() !== reviewed) return void toasts.info('Cluster settings changed. Review the replay again.');

      const resp = await api.post<ReplayResp>(`/brokers/clusters/${encodeURIComponent(clusterId)}/replay`, body);
      if (cluster.id !== clusterId) return;
      result = resp;
      if (resp.error) {
        partialReplayByTarget.set(warnKey, resp);
        lastPartialByCluster.set(clusterId, { source: src, target: tgt, result: resp });
        toasts.warn('Replay stopped', resp.error);
      } else {
        partialReplayByTarget.delete(warnKey);
        const last = lastPartialByCluster.get(clusterId);
        if (last && last.source === src && last.target === tgt) lastPartialByCluster.delete(clusterId);
        toasts.success('Replay complete', `${plural(resp.count, 'message')} replayed to "${resp.target_topic}"`);
      }
    } catch (e) {
      if (cluster.id === clusterId) toastError('Couldn’t replay messages', e);
    } finally {
      if (cluster.id === clusterId) running = false;
    }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (result?.error) announce(result.error, { assertive: true }); });
</script>

<div class="replay">
  <h5>DLQ / Replay</h5>
  <p class="muted small">
    Re-publish messages from a source topic (e.g. a dead-letter queue) to a target topic.
    Select up to 5000 messages or offsets and 16 MiB per replay. An evidence record is saved for auditing.
  </p>

  <datalist id="replay-topics-{cluster.id}">
    {#each topicNames as t (t)}<option value={t}></option>{/each}
  </datalist>

  <div class="form">
    <label>
      Source topic
      <input dir="ltr" type="text" list="replay-topics-{cluster.id}" bind:value={sourceTopic} placeholder="e.g. orders-dlq" />
    </label>
    <label>
      Target topic
      <input dir="ltr" type="text" list="replay-topics-{cluster.id}" bind:this={targetTopicEl} bind:value={targetTopic} placeholder="e.g. orders" />
    </label>

    <label>
      Selector
      <select bind:value={selectorType}>
        <option value="latest">Last N messages</option>
        <option value="offset_range">Offset range (single partition)</option>
        <option value="timestamp">Since timestamp</option>
      </select>
    </label>

    {#if selectorType === 'latest'}
      <label>
        Count
        <input type="number" bind:value={count} min="1" max="5000" class="narrow" />
      </label>
    {:else if selectorType === 'offset_range'}
      <div class="inline-row">
        <label>
          Partition
          <input type="number" bind:value={partition} min="0" class="narrow" />
        </label>
        <label>
          From offset
          <input type="number" bind:value={fromOffset} min="0" class="narrow" />
        </label>
        <label>
          To offset
          <input type="number" bind:value={toOffset} min="0" class="narrow" />
        </label>
      </div>
    {:else}
      <div class="inline-row">
        <label>
          From (local time)
          <input type="datetime-local" bind:value={timestampMs} />
        </label>
        <label>
          Limit
          <input type="number" bind:value={tsLimit} min="1" max="5000" class="narrow" />
        </label>
      </div>
    {/if}

    <details class="transform-details">
      <summary class="small muted">Transform (optional)</summary>
      <div class="transform-body">
        <label>
          Override key
          <input dir="auto" type="text" bind:value={setKey} placeholder="leave blank to keep original" />
        </label>
        <div class="inline-row">
          <label>
            Add/overwrite header key
            <input dir="ltr" type="text" bind:value={addHeaderKey} placeholder="x-replayed-from" />
          </label>
          <label>
            Value
            <input dir="ltr" type="text" bind:value={addHeaderVal} placeholder="source-topic-name" />
          </label>
        </div>
      </div>
    </details>

    {#if selectorType === 'offset_range' && !blockReason && toOffset - fromOffset < 100}
      {@const transform = { ...(setKey.trim() ? { set_key: setKey.trim() } : {}), ...(addHeaderKey.trim() && addHeaderVal.trim() ? { add_header: [addHeaderKey.trim(), addHeaderVal.trim()] } : {}) }}
      {#key JSON.stringify([cluster, sourceTopic, targetTopic, partition, fromOffset, toOffset, transform])}
        <RangePreview {cluster} source={sourceTopic.trim()} target={targetTopic.trim()} range={{ type: 'offset_range', partition, from: fromOffset, to: toOffset }} {transform} />
      {/key}
    {:else}
    {#if selectorType === 'offset_range' && !blockReason}
      <p class="muted small">Select at most 100 offsets to preview and resume. Larger ranges use one bulk send.</p>
    {/if}
    <button
      class="btn primary"
      onclick={runReplay}
      disabled={running || blockReason !== null}
      title={blockReason ?? 'Re-publish the selected messages to the target topic'}
    >
      {running ? 'Replaying…' : 'Replay'}
    </button>
    {/if}
    {#if blockReason && sourceTopic.trim() && targetTopic.trim()}
      <p class="field-err">{blockReason}</p>
    {/if}
  </div>

  <!-- Evidence table -->
  {#if result}
    <div class="evidence">
      {#if result.error}<p class="field-err">{result.error}</p>{/if}
      <h5>{result.evidence_saved === false ? 'Unsaved evidence' : 'Evidence'} — replay {result.replay_id.slice(0, 8)}…</h5>
      <p class="muted small">
        {plural(result.count, 'message')} replayed
        from <code>{result.source_topic}</code> → <code>{result.target_topic}</code>
      </p>
      <table>
        <thead>
          <tr>
            <th>Src P</th><th>Src offset</th><th>Key preview</th>
            <th>Dst P</th><th>Dst offset</th>
          </tr>
        </thead>
        <tbody>
          {#each result.evidence as e (e.partition + '-' + e.offset)}
            <tr>
              <td>{e.partition}</td>
              <td class="mono">{e.offset}</td>
              <td class="mono muted">{e.key_preview ?? '—'}</td>
              <td>{e.target_partition}</td>
              <td class="mono">{e.target_offset}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<style>
  .replay {
    padding: 14px;
    overflow: auto;
    height: 100%;
  }
  h5 {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 10px;
    max-width: 560px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  label input,
  label select {
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 4px 6px;
    color: var(--text);
    font-size: var(--fs-m);
  }
  .narrow {
    width: 100px;
  }
  .inline-row {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }
  .transform-details {
    font-size: var(--fs-s);
  }
  .transform-details summary {
    cursor: pointer;
    padding: 4px 0;
  }
  .transform-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 0 4px;
  }
  .evidence {
    margin-top: 20px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
    margin-top: 6px;
  }
  th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 4px 8px;
    border-bottom: 1px solid var(--border);
  }
  td {
    padding: 2px 8px;
    border-top: 1px solid var(--border);
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  code {
    font-family: var(--font-mono);
    background: var(--surface-2);
    padding: 0 4px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .field-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
</style>
