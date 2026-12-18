<script lang="ts">
  import { environmentLabel } from './environmentLabels.svelte';
  // Environment picker: dropdown of environments with an active indicator,
  // create/activate/delete, and an inline variable editor (key/value rows).
  import Icon from '../../lib/components/Icon.svelte';
  import { focusAfterRowRemoval, rowListOf } from '../../lib/rowFocus';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { ApiEnvironment } from '../../lib/api/types';

  interface Props {
    /** Compact mode hides the variable editor (panel use). */
    compact?: boolean;
  }
  let { compact = false }: Props = $props();

  const canEdit = $derived(apiClient.home.canEdit);
  let editing: string | null = $state(null);

  // Local key/value rows for the env being edited. A `secret` row's value
  // lives in the macOS Keychain: it renders masked, `touched` marks a newly
  // typed replacement value (the only case where a value is sent on save).
  // `storedKey` is the name the secret is stored under in the Keychain (null
  // for new rows) — renaming the row sends `secret_renames` so the stored
  // value follows the new name instead of being deleted.
  interface VarRow { key: string; value: string; secret: boolean; touched: boolean; storedKey: string | null; }
  let rows: VarRow[] = $state.raw([]);

  function startEdit(env: ApiEnvironment): void {
    editing = editing === env.id ? null : env.id;
    if (editing) {
      rows = [
        ...Object.entries(env.variables).map(([key, value]) => ({ key, value, secret: false, touched: false, storedKey: null })),
        // Secret keys carry no value in the row — masked placeholder instead.
        ...env.secret_keys.map((key) => ({ key, value: '', secret: true, touched: false, storedKey: key })),
      ];
    }
  }

  function addRow(): void {
    rows = [...rows, { key: '', value: '', secret: false, touched: false, storedKey: null }];
  }
  function updateRow(i: number, patch: Partial<VarRow>): void {
    rows = rows.map((r, idx) => (idx === i ? { ...r, ...patch, ...(patch.value !== undefined ? { touched: true } : {}) } : r));
  }
  function removeRow(i: number, e?: Event): void {
    const list = e ? rowListOf(e, '.var-editor') : null;
    rows = rows.filter((_, idx) => idx !== i);
    void focusAfterRowRemoval(list, i, '.var-actions .btn');
  }
  /** Toggle the lock: marking secret hides the value from the row on save;
   * unmarking turns it back into a plain variable (value must be re-typed
   * unless it was just entered). Unmarking a STORED secret nobody retyped
   * deletes its Keychain value on save — ask first. */
  async function toggleSecret(i: number): Promise<void> {
    const row = rows[i];
    if (!row) return;
    if (row.secret && row.storedKey !== null && !(row.touched && row.value !== '')) {
      const ok = await confirmer.ask(
        `“${row.key || row.storedKey}” is stored in the Keychain and can’t be shown. Making it a plain variable deletes the stored value when you save — type the value again to keep it.`,
        { title: 'Make variable plain?', confirmLabel: 'Make plain' },
      );
      if (!ok) return;
    }
    rows = rows.map((r, idx) => (idx === i ? { ...r, secret: !r.secret } : r));
  }

  async function saveVars(env: ApiEnvironment): Promise<void> {
    const variables: Record<string, string> = {};
    const secret_keys: string[] = [];
    const secret_values: Record<string, string> = {};
    const secret_renames: Record<string, string> = {};
    for (const r of rows) {
      const key = r.key.trim();
      if (key === '') continue;
      if (r.secret) {
        secret_keys.push(key);
        // Only new/changed values travel; untouched secrets keep their stored value.
        if (r.touched && r.value !== '') secret_values[key] = r.value;
        // A renamed stored secret: its Keychain value moves to the new name.
        else if (r.storedKey !== null && r.storedKey !== key) secret_renames[r.storedKey] = key;
      } else {
        variables[key] = r.value;
      }
    }
    const saved = await apiClient.saveEnvironment(
      { name: env.name, variables, secret_keys, secret_values, secret_renames }, env.id,
    );
    if (saved) editing = null;
  }

  let destroyed = false;
  let prompting = false;
  const removingIds = new Set<string>();
  $effect(() => () => { destroyed = true; });

  async function create(): Promise<void> {
    if (!canEdit || (typeof prompting === 'boolean' && prompting) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    prompting = true;
    try {
      const name = await confirmer.promptText('Environment name', {
        title: 'New environment',
        confirmLabel: 'Create',
      });
      if (!name || (typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      await apiClient.saveEnvironment({ name }, undefined);
    } finally {
      prompting = false;
    }
  }

  async function rename(env: ApiEnvironment): Promise<void> {
    if (!canEdit || (typeof prompting === 'boolean' && prompting) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    prompting = true;
    try {
      const name = await confirmer.promptText('Rename environment', {
        title: 'Rename environment',
        confirmLabel: 'Rename',
        initial: env.name,
      });
      if (!name || name === env.name || (typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      // Carry secret_keys through — omitting them would un-mark every secret.
      await apiClient.saveEnvironment(
        { name, variables: env.variables, secret_keys: env.secret_keys }, env.id,
      );
    } finally {
      prompting = false;
    }
  }

  async function remove(env: ApiEnvironment): Promise<void> {
    if (!canEdit || (typeof removingIds !== 'undefined' && removingIds.has(env.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    if (typeof removingIds !== 'undefined') removingIds.add(env.id);
    try {
      if (!(await confirmer.ask(`Delete environment “${env.name}”?`, { title: 'Delete environment' }))) return;
      if ((typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      if (editing === env.id) editing = null;
      await apiClient.deleteEnvironment(env.id);
    } finally {
      if (typeof removingIds !== 'undefined') removingIds.delete(env.id);
    }
  }

  function activate(env: ApiEnvironment): void {
    void apiClient.activateEnvironment(env.id);
  }
</script>

<div class="env-wrap">
  <div class="env-head">
    <span class="env-title">Environments</span>
    {#if canEdit}
      <span class="env-actions">
        <button class="icon-btn" title="Secure secrets: move plaintext tokens/passwords (requests + environments) to the macOS Keychain" aria-label="Secure secrets" onclick={() => apiClient.secureAll()}><Icon name="shield" size={13} /></button>
        <button class="icon-btn" title="New environment" aria-label="New environment" onclick={create}><Icon name="plus" size={13} /></button>
      </span>
    {/if}
  </div>

  {#if apiClient.environments.length === 0}
    <div class="empty-mini">No environments. Variables let you reuse {'{{base_url}}'} etc.</div>
  {:else}
    <div class="env-list">
      {#each apiClient.environments as env (env.id)}
        <div class="env-item">
          <div class="env-row">
            <button
              class="env-pick"
              class:active={env.is_active}
              onclick={() => activate(env)}
              title={env.is_active ? 'Active' : 'Set active'}
            >
              <span class="radio" class:on={env.is_active}>
                {#if env.is_active}<Icon name="check" size={12} />{/if}
              </span>
              <span class="env-name ellipsis grow">{environmentLabel(env)}</span>
              <span class="env-count">{Object.keys(env.variables).length + env.secret_keys.length} variables{#if env.secret_keys.length}{' '}· {env.secret_keys.length} secret{/if}</span>
            </button>
            {#if !compact && canEdit}
              <button class="icon-btn" title="Edit variables" aria-label="Edit variables" onclick={() => startEdit(env)}><Icon name="edit" size={12} /></button>
              <button class="icon-btn" title="Rename" aria-label="Rename" onclick={() => rename(env)}><Icon name="note" size={12} /></button>
              <button class="icon-btn" title="Delete" aria-label="Delete" onclick={() => remove(env)}><Icon name="trash" size={12} /></button>
            {/if}
          </div>

          {#if !compact && editing === env.id}
            <div class="var-editor">
              {#each rows as row, i (i)}
                <div class="var-row">
                  <input dir="ltr" class="input var-key mono" placeholder="base_url" aria-label="Variable name" value={row.key} oninput={(e) => updateRow(i, { key: (e.currentTarget as HTMLInputElement).value })} />
                  <input
                    class="input var-val mono"
                    class:secret={row.secret}
                    type={row.secret ? 'password' : 'text'}
                    aria-label="Variable value"
                    placeholder={row.secret && !row.touched ? '•••••• stored in Keychain — type to replace' : 'https://api.example.com'}
                    value={row.value}
                    oninput={(e) => updateRow(i, { value: (e.currentTarget as HTMLInputElement).value })}
                  />
                  <button class="icon-btn" class:lock-on={row.secret} title="Keep the value in the Keychain" aria-label="Keep the value in the Keychain" aria-pressed={row.secret} onclick={() => void toggleSecret(i)}><Icon name={row.secret ? 'lock' : 'unlock'} size={12} /></button>
                  <button class="icon-btn" data-remove-row title="Remove variable {row.key || i + 1}" aria-label="Remove variable {row.key || i + 1}" onclick={(e) => removeRow(i, e)}><Icon name="x" size={12} /></button>
                </div>
              {/each}
              <div class="var-actions">
                <button class="btn small ghost" onclick={addRow}><Icon name="plus" size={12} />Add</button>
                <span class="grow"></span>
                <button class="btn small primary" onclick={() => saveVars(env)}>Save vars</button>
              </div>
            </div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .env-wrap {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .env-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 2px 6px;
  }
  .env-actions {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  :global(.icon-btn.lock-on) {
    color: var(--accent-text);
  }
  .env-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .env-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .env-row {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .env-pick {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    height: 28px;
    padding: 0 6px;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    border-radius: var(--radius-s);
    text-align: start;
  }
  .env-pick:hover {
    background: var(--hover);
  }
  .env-pick.active {
    background: var(--accent-soft);
  }
  .radio {
    display: grid;
    place-items: center;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 1.5px solid var(--text-dim);
    color: var(--accent-contrast);
    flex-shrink: 0;
  }
  .radio.on {
    background: var(--accent);
    border-color: var(--accent);
  }
  .env-name {
    font-size: var(--fs-m);
    font-weight: 500;
    min-width: 0;
  }
  .env-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .var-editor {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 6px 10px; padding-inline: 22px 4px;
  }
  .var-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .var-key {
    flex: 0 1 40%;
    min-width: 0;
  }
  .var-val {
    flex: 1;
    min-width: 0;
  }
  .var-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .empty-mini {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 8px 2px;
    line-height: 1.5;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
