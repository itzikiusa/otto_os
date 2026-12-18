<script lang="ts">
  // After an import: the created profiles that still need a password, each
  // with an inline field that saves it to the Keychain (PATCH with `secret`).
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import type { Connection } from '../../lib/api/types';

  let { rows }: { rows: Connection[] } = $props();
  let values = $state<Record<string, string>>({});
  let saved = $state.raw<Record<string, boolean>>({});
  let busy = $state('');

  async function save(c: Connection): Promise<void> {
    const secret = values[c.id] ?? '';
    if (!secret || busy) return;
    busy = c.id;
    try {
      await api.patch<Connection>(`/connections/${encodeURIComponent(c.id)}`, {
        name: c.name, kind: c.kind, params: c.params, secret, first_command: c.first_command, section_id: c.section_id,
      });
      saved = { ...saved, [c.id]: true };
      values = { ...values, [c.id]: '' };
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
    {#each rows as c (c.id)}
      <form class="pw-row" role="listitem" onsubmit={(e) => { e.preventDefault(); void save(c); }}>
        <span class="pw-name">{c.name}</span>
        <Badge variant="outline" label={c.kind} />
        {#if saved[c.id]}
          <Badge tone="ok" label="Saved" />
        {:else}
          <input
            class="input pw-input"
            type="password"
            autocomplete="new-password"
            aria-label={`Password for ${c.name}`}
            bind:value={values[c.id]}
            disabled={busy === c.id}
          />
          <button class="btn small" type="submit" disabled={!values[c.id] || busy === c.id}>Save</button>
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
