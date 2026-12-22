<script lang="ts">
  // db_query (read-only) and db_execute (Write SQL): a statement against one
  // of the workspace's Database Explorer connections, picked by name · engine
  // · environment. Write SQL runs unattended only once a person allows it here.
  import type { WorkflowNode } from '../../../lib/api/types';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import IdPicker from './IdPicker.svelte';
  import type { InspectorOptions } from './options.svelte';
  import { allowWrite, connectionOptions, jsonValue, paramBool, paramJson, paramNum, paramStr, writeRefusal, type SetParam } from './util';

  let { node, set, wsId, pickers }: { node: WorkflowNode; set: SetParam; wsId: string; pickers: InspectorOptions } = $props();
  const selectedConn = $derived(
    (pickers.dbConnections.rows(wsId) ?? []).find((c) => c.id === paramStr(node, 'connection_id')) ?? null,
  );
  const writes = $derived(node.kind === 'db_execute');
  const allowed = $derived(allowWrite(node));
  const refusal = $derived(writes ? writeRefusal(selectedConn) : '');
  let confirming = $state(false);
  const day = (at: string) => at.slice(0, 10);
</script>

<label for="np-conn">Connection</label>
<IdPicker id="np-conn" value={paramStr(node, 'connection_id')} cache={pickers.dbConnections} key={wsId} toOptions={connectionOptions}
  noun="connection" placeholder="DB-Explorer connection id" what="database connections"
  emptyHint="No database connections in this workspace yet — add one in Database Explorer." onchange={(v) => set('connection_id', v)} />
{#if refusal}
  <div class="prod-warn">
    {#if selectedConn}<EnvBadge env={selectedConn.environment} />{/if}
    <span>{refusal}</span>
  </div>
{:else if !writes && selectedConn?.environment === 'prod'}
  <div class="prod-warn">
    <EnvBadge env={selectedConn.environment} />
    <span>This step reads a production database. Keep statements bounded.</span>
  </div>
{/if}
<label for="np-stmt">{writes ? 'Write statement' : 'Read-only query'}</label>
<textarea dir="ltr"
  id="np-stmt"
  rows="4"
  placeholder={writes ? 'UPDATE orders SET status = :status WHERE id = :id' : 'SELECT * FROM users WHERE id = :id'}
  value={paramStr(node, 'statement')}
  oninput={(e) => set('statement', e.currentTarget.value)}
></textarea>
<p class="node-hint">{writes ? 'Writes run only after a Human Approval on every path, or once you allow them below.' : 'Writes are refused; use a Write SQL step for them.'} Put values in Binds and write <code>:name</code>.</p>
{#if writes}
  {#if allowed}
    <p class="node-hint allowed">
      {allowed.migrated ? 'Writes allowed: migrated from DB Query' : `Writes allowed by ${allowed.by}`} · {day(allowed.at)}
      <button type="button" class="btn small" onclick={() => set('allow_write', undefined)}>Revoke</button>
    </p>
  {:else if confirming && selectedConn}
    <div class="confirm" role="group" aria-label="Allow unattended writes">
      <span>Let this step write to <strong>{selectedConn.name}</strong> <EnvBadge env={selectedConn.environment} /> without an approval?</span>
      <button type="button" class="btn small danger" onclick={() => { set('allow_write', { by: auth.me?.display_name || auth.me?.username || 'you', at: new Date().toISOString() }); confirming = false; }}>Allow writes</button>
      <button type="button" class="btn small" onclick={() => (confirming = false)}>Cancel</button>
    </div>
  {:else}
    <button type="button" class="btn small" disabled={!selectedConn || !!refusal} title={refusal || (selectedConn ? undefined : 'Choose a connection first')} onclick={() => (confirming = true)}>Allow unattended writes…</button>
  {/if}
{/if}
<label for="np-maxrows">Max rows (1–5,000, default 100)</label>
<input
  id="np-maxrows"
  type="number"
  min="1"
  max="5000"
  value={paramNum(node, 'max_rows', 100)}
  oninput={(e) => set('max_rows', Number(e.currentTarget.value))}
/>
<details class="np-sec">
  <summary>More options</summary>
  <label for="np-binds">Binds (JSON: name → value, or {'{'}"expr": "input.id"{'}'})</label>
  <textarea dir="ltr" id="np-binds" rows="3" placeholder={'{"id": {"expr": "input.id"}}'} value={paramJson(node, 'binds')}
    oninput={(e) => set('binds', e.currentTarget.value.trim() ? jsonValue(e.currentTarget.value) : undefined)}></textarea>
  <label for="np-db">Database (default: the connection’s)</label>
  <input dir="ltr" id="np-db" type="text" value={paramStr(node, 'database')} oninput={(e) => set('database', e.currentTarget.value.trim())} />
  <label for="np-timeout">Time limit in ms (up to 3,600,000 = 1 hour; empty: none)</label>
  <input id="np-timeout" type="number" min="1" max="3600000" placeholder="none" value={paramStr(node, 'timeout_ms')}
    oninput={(e) => { const v = Number(e.currentTarget.value); set('timeout_ms', v > 0 ? v : undefined); }} />
  <label class="np-chk"><input type="checkbox" checked={paramBool(node, 'mask')} onchange={(e) => set('mask', e.currentTarget.checked)} /> Mask personal data in the rows passed on</label>
</details>

<style>
  .prod-warn,
  .confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-block-start: 6px;
    padding: 6px 8px;
    border: 1px solid color-mix(in srgb, var(--danger) 35%, transparent);
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
  }
  .confirm {
    color: var(--text);
  }
  .allowed {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
</style>
