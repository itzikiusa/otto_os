<script lang="ts">
  // After an import: the created profiles (DB/SSH or Kafka) that still need a
  // password, each with inline field(s) that save credentials to the Keychain.
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import type { BrokerCluster, Connection } from '../../lib/api/types';

  export type PasswordPromptRow =
    | { type: 'connection'; conn: Connection }
    | { type: 'kafka'; cluster: BrokerCluster };

  let { rows }: { rows: PasswordPromptRow[] } = $props();
  let values = $state<Record<string, string>>({});
  let srValues = $state<Record<string, string>>({});
  let saved = $state.raw<Record<string, boolean>>({});
  let busy = $state('');

  function rowId(r: PasswordPromptRow): string {
    return r.type === 'connection' ? r.conn.id : r.cluster.id;
  }
  function rowName(r: PasswordPromptRow): string {
    return r.type === 'connection' ? r.conn.name : r.cluster.name;
  }
  function kafkaWantsSasl(c: BrokerCluster): boolean {
    return !c.has_sasl_password && (Boolean(c.sasl_username) || c.security_protocol === 'sasl_plaintext' || c.security_protocol === 'sasl_ssl');
  }
  function kafkaWantsSr(c: BrokerCluster): boolean {
    return !c.has_sr_password && Boolean(c.schema_registry_username);
  }

  async function save(r: PasswordPromptRow): Promise<void> {
    const id = rowId(r);
    if (busy) return;
    if (r.type === 'connection') {
      const secret = values[id] ?? '';
      if (!secret) return;
      busy = id;
      try {
        const c = r.conn;
        await api.patch<Connection>(`/connections/${encodeURIComponent(c.id)}`, {
          name: c.name, kind: c.kind, params: c.params, secret, first_command: c.first_command, section_id: c.section_id,
        });
        saved = { ...saved, [id]: true };
        values = { ...values, [id]: '' };
      } catch (e) {
        toastError(`Couldn’t save the password for ${r.conn.name}`, e);
      } finally {
        busy = '';
      }
      return;
    }
    const c = r.cluster;
    const sasl_password = values[id] || undefined;
    const schema_registry_password = srValues[id] || undefined;
    if (!sasl_password && !schema_registry_password) return;
    busy = id;
    try {
      await api.patch<BrokerCluster>(`/brokers/clusters/${encodeURIComponent(c.id)}`, {
        name: c.name,
        bootstrap_servers: c.bootstrap_servers,
        security_protocol: c.security_protocol,
        sasl_mechanism: c.sasl_mechanism,
        sasl_username: c.sasl_username,
        tls_skip_verify: c.tls_skip_verify,
        schema_registry_url: c.schema_registry_url,
        schema_registry_username: c.schema_registry_username,
        metrics_url: c.metrics_url,
        color: c.color,
        ...(sasl_password ? { sasl_password } : {}),
        ...(schema_registry_password ? { schema_registry_password } : {}),
      });
      saved = { ...saved, [id]: true };
      values = { ...values, [id]: '' };
      srValues = { ...srValues, [id]: '' };
    } catch (e) {
      toastError(`Couldn’t save the password for ${c.name}`, e);
    } finally {
      busy = '';
    }
  }
</script>

<div class="pw">
  <p class="pw-hint">
    {plural(rows.length, 'imported connection')} still {rows.length === 1 ? 'needs' : 'need'} a password. Add
    {rows.length === 1 ? 'it' : 'them'} now, or later from each connection’s Edit. Passwords go to the Keychain.
  </p>
  <div class="pw-rows" role="list" aria-label="Connections that need a password">
    {#each rows as r (rowId(r))}
      {@const id = rowId(r)}
      {@const name = rowName(r)}
      <form class="pw-row" role="listitem" onsubmit={(e) => { e.preventDefault(); void save(r); }}>
        <span class="pw-name">{name}</span>
        <Badge variant="outline" label={r.type === 'connection' ? r.conn.kind : 'kafka'} />
        {#if saved[id]}
          <Badge tone="ok" label="Saved" />
        {:else if r.type === 'connection'}
          <input
            class="input pw-input"
            type="password"
            autocomplete="new-password"
            aria-label={`Password for ${name}`}
            bind:value={values[id]}
            disabled={busy === id}
          />
          <button class="btn small" type="submit" disabled={!values[id] || busy === id}>Save</button>
        {:else}
          {@const wantsSasl = kafkaWantsSasl(r.cluster)}
          {@const wantsSr = kafkaWantsSr(r.cluster)}
          {#if wantsSasl || !wantsSr}
            <input
              class="input pw-input"
              type="password"
              autocomplete="new-password"
              placeholder="SASL password"
              aria-label={`SASL password for ${name}`}
              bind:value={values[id]}
              disabled={busy === id}
            />
          {/if}
          {#if wantsSr}
            <input
              class="input pw-input"
              type="password"
              autocomplete="new-password"
              placeholder="Schema Registry password"
              aria-label={`Schema Registry password for ${name}`}
              bind:value={srValues[id]}
              disabled={busy === id}
            />
          {/if}
          <button class="btn small" type="submit" disabled={(!values[id] && !srValues[id]) || busy === id}>Save</button>
        {/if}
      </form>
    {/each}
  </div>
</div>

<style>
  .pw { display: flex; flex-direction: column; gap: 12px; }
  .pw-hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
  .pw-rows { display: flex; flex-direction: column; max-height: 46vh; overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius-s); }
  .pw-row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); padding: 8px 10px; }
  .pw-name { flex: 1 1 120px; min-width: 0; font-size: var(--fs-m); font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pw-input { width: 180px; min-width: 0; flex: 0 1 180px; }
</style>
