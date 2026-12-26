<script lang="ts">
  import { environmentLabel } from './environmentLabels.svelte';
  import EnvironmentRoute from './EnvironmentRoute.svelte';
  // Environments, edited in the main area (they used to be squeezed into the
  // 280 px sidebar). A list of environments on the left — the active one is
  // what {{variables}} resolve against when you send — and the selected
  // environment's variables as a full-width table on the right.
  import Icon from '../../lib/components/Icon.svelte';
  import { focusAfterRowRemoval, rowListOf } from '../../lib/rowFocus';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SigninPicker from '../../lib/components/signin/SigninPicker.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import { plural } from '../../lib/plural';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { router } from '../../lib/router.svelte';
  import { routeFromUrl } from '../../lib/api/k8sRoute';
  import type { ApiEnvironment, Id, K8sRoute } from '../../lib/api/types';

  interface Props {
    /** Preselect this environment (e.g. from the header switcher). */
    initialId?: Id | null;
  }
  let { initialId = null }: Props = $props();

  const canEdit = $derived(apiClient.home.canEdit);
  let search = $state('');
  const searchable = $derived(apiClient.environments.length > 1 || !!search);
  const filtered = $derived.by(() => {
    const q = search.trim().toLowerCase();
    if (!q) return apiClient.environments;
    return apiClient.environments.filter(env => [environmentLabel(env), ...Object.keys(env.variables), ...env.secret_keys]
      .some(label => label.toLowerCase().includes(q)));
  });
  // svelte-ignore state_referenced_locally
  let selectedId = $state<Id | null>(initialId);
  // Phone: the list is the page until an environment is opened ("‹ Environments").
  // svelte-ignore state_referenced_locally
  let phoneOpen = $state(initialId !== null);
  const selected = $derived(
    apiClient.environments.find((e) => e.id === selectedId) ??
      apiClient.environments.find((e) => e.is_active) ??
      apiClient.environments[0] ??
      null,
  );

  // Local key/value rows for the selected env. A `secret` row's value lives in
  // the macOS Keychain: it renders masked; `touched` marks a newly typed
  // replacement (the only case where a value is sent on save). `storedKey` is
  // the Keychain name (null for new rows) — renaming sends `secret_renames` so
  // the stored value follows the new name instead of being deleted.
  interface VarRow { id: number; key: string; value: string; secret: boolean; touched: boolean; storedKey: string | null; }
  let nextRowId = 1;
  let rows: VarRow[] = $state([]);
  /** The cluster its requests go through by default. */
  let route: K8sRoute | null = $state.raw(null);
  const internalUrl = $derived(rows.find((r) => !r.secret && routeFromUrl(r.value))?.value ?? '');
  let picker = $state<ReturnType<typeof SigninPicker> | null>(null);
  let dirty = $state(false);
  let loadedFor = $state<string | null>(null);

  let leavePending: Promise<boolean> | null = null;
  export function approveLeave(): Promise<boolean> {
    if (!dirty) return Promise.resolve(true);
    if (leavePending) return leavePending;
    leavePending = (async () => {
      const { value } = await confirmer.choose(`“${selected?.name ?? 'This environment'}” has unsaved changes.`, {
        title: 'Save environment changes?',
        options: [{ label: 'Save', value: 'save', kind: 'primary' }, { label: 'Discard', value: 'discard', kind: 'danger' }],
      });
      if (value === 'save') return save();
      if (value !== 'discard') return false;
      // The shell can keep this editor mounted after navigation. Do not
      // let discarded values (including secrets) reappear on return.
      seed(selected);
      return true;
    })().finally(() => { leavePending = null; });
    return leavePending;
  }
  // The router asks these same guards before module and workspace changes.
  // Secret drafts stay only in this mounted editor, never browser storage.
  $effect(() => router.guard(() => approveLeave()));

  // Selection/reseed ownership is distinct from edits within the same draft.
  let editorGeneration = 0;
  function seed(env: ApiEnvironment | null): void {
    editorGeneration++;
    loadedFor = env?.id ?? null;
    dirty = false;
    route = env?.k8s_route ?? null;
    picker?.reset();
    rows = env
      ? [
          ...Object.entries(env.variables).map(([key, value]) => ({ id: nextRowId++, key, value, secret: false, touched: false, storedKey: null })),
          ...env.secret_keys.map((key) => ({ id: nextRowId++, key, value: '', secret: true, touched: false, storedKey: key })),
        ]
      : [];
    if (env && canEdit) rows.push(blankRow());
  }
  function blankRow(): VarRow {
    return { id: nextRowId++, key: '', value: '', secret: false, touched: false, storedKey: null };
  }
  $effect(() => {
    const env = selected;
    if ((env?.id ?? null) !== loadedFor) seed(env);
  });

  async function pick(env: ApiEnvironment): Promise<void> {
    if (env.id === selected?.id) {
      selectedId = env.id;
      phoneOpen = true;
      return;
    }
    if (!(await approveLeave())) return;
    phoneOpen = true;
    selectedId = env.id;
    seed(env);
  }

  function markDirty(): void {
    // Active is only the initial fallback. Changing the send destination
    // here or in another window must never reseed an in-progress draft.
    selectedId = loadedFor;
    dirty = true;
  }

  function updateRow(i: number, patch: Partial<VarRow>): void {
    rows = rows.map((r, idx) => (idx === i ? { ...r, ...patch, ...(patch.value !== undefined ? { touched: true } : {}) } : r));
    markDirty();
    // Keep one empty row at the end so adding a variable is just typing.
    const last = rows[rows.length - 1];
    if (canEdit && last && (last.key !== '' || last.value !== '')) rows = [...rows, blankRow()];
  }
  function removeRow(i: number, e?: Event): void {
    const list = e ? rowListOf(e, '.var-table') : null;
    rows = rows.filter((_, idx) => idx !== i);
    markDirty();
    if (canEdit && !rows.some((r) => r.key === '' && r.value === '')) rows = [...rows, blankRow()];
    void focusAfterRowRemoval(list, i, '.var-key');
  }
  /** Marking secret moves the value to the Keychain on save; making a STORED
   *  secret plain deletes its Keychain value unless it is typed again — ask. */
  async function toggleSecret(i: number): Promise<void> {
    const row = rows[i];
    if (!row) return;
    if (row.secret && row.storedKey !== null && !(row.touched && row.value !== '')) {
      const ok = await confirmer.ask(
        `“${row.key || row.storedKey}” is stored in the Keychain and can’t be shown. Making it a plain variable deletes the stored value when you save, so type the value again to keep it.`,
        { title: 'Make variable plain?', confirmLabel: 'Make plain' },
      );
      if (!ok) return;
    }
    rows = rows.map((r, idx) => (idx === i ? { ...r, secret: !r.secret } : r));
    markDirty();
  }

  // Validate normalized duplicate keys across BOTH plain and secret rows (UX #80).
  function findDuplicateKeys(list: readonly VarRow[]): Set<string> {
    const counts = new Map<string, number>();
    for (const r of list) {
      const k = r.key.trim();
      if (!k) continue;
      counts.set(k, (counts.get(k) ?? 0) + 1);
    }
    const dups = new Set<string>();
    for (const [k, n] of counts) if (n > 1) dups.add(k);
    return dups;
  }
  const duplicateKeys = $derived(findDuplicateKeys(rows));
  const hasDuplicates = $derived(duplicateKeys.size > 0);

  let saving = $state(false);
  let savePending: Promise<boolean> | null = null;
  function save(): Promise<boolean> {
    const dups = findDuplicateKeys(rows);
    if (dups.size > 0) {
      const list = [...dups].slice(0, 3).map((k) => `“${k}”`).join(', ');
      toasts.error('Fix duplicate variable names', `${list} appears more than once.`);
      return Promise.resolve(false);
    }
    // A leave decision made during a normal Save waits for that same write.
    if (savePending) return savePending;
    savePending = saveDraft().finally(() => { savePending = null; saving = false; });
    return savePending;
  }
  function onKeydown(e: KeyboardEvent): void {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || ui.overlayOpen || e.defaultPrevented) return;
    if (e.key.toLowerCase() !== 's') return;
    if (!selected || !canEdit || !dirty || saving) return;
    e.preventDefault();
    void save();
  }
  async function saveDraft(): Promise<boolean> {
    const env = selected;
    if (!env) return false;
    const submittedRows = rows, submittedRoute = route;
    const submittedGeneration = editorGeneration;
    const workspaceId = apiClient.wsId();
    const variables: Record<string, string> = {};
    const secret_keys: string[] = [];
    const secret_values: Record<string, string> = {};
    const secret_renames: Record<string, string> = {};
    for (const r of rows) {
      const key = r.key.trim();
      if (key === '') continue;
      if (r.secret) {
        secret_keys.push(key);
        // Send value overrides and renames independently so swapping A↔B while
        // also entering a new value for A still carries both renames to the
        // server (which moves all renamed secrets before applying overrides).
        if (r.touched && r.value !== '') secret_values[key] = r.value;
        if (r.storedKey !== null && r.storedKey !== key) secret_renames[r.storedKey] = key;
      } else {
        variables[key] = r.value;
      }
    }
    saving = true;
    const saved = await apiClient.saveEnvironment({ name: env.name, variables, secret_keys, secret_values, secret_renames, k8s_route: route }, env.id);
    if (!saved || selected?.id !== env.id || loadedFor !== env.id || apiClient.wsId() !== workspaceId) return false;
    try {
      await picker?.save(env.id);
    } catch (e) {
      // The variables are stored; the draft stays unsaved for the sign-in alone.
      toastError('Couldn’t set the sign-in', e);
      return false;
    }
    if (selected?.id !== env.id || loadedFor !== env.id) return false;
    if ((rows === submittedRows && route === submittedRoute) || (editorGeneration !== submittedGeneration && !dirty)) {
      seed(saved);
    } else {
      // An unchanged secret row can drop its submitted plaintext. A secret
      // renamed again while saving must now refer to the first persisted name.
      // Keep all newer keys/values and the dirty flag for the next Save.
      rows = rows.map((row) => {
        if (!row.secret) return row;
        const submitted = submittedRows.find((r) => r === row || (r.storedKey !== null && r.storedKey === row.storedKey));
        const storedKey = submitted?.key.trim();
        if (!submitted || !storedKey || !saved.secret_keys.includes(storedKey)) return row;
        return row === submitted
          ? { ...row, storedKey, touched: false, value: '' }
          : { ...row, storedKey };
      });
    }
    // A successful write only approves leaving when it saved the whole
    // current draft; edits made while awaiting it still belong to the user.
    return !dirty;
  }

  export async function create(): Promise<void> {
    if (!(await approveLeave())) return;
    const generation = editorGeneration;
    const workspaceId = apiClient.wsId();
    const name = await confirmer.promptText('Name', { title: 'New environment', confirmLabel: 'Create', initial: '' });
    if (!name || apiClient.wsId() !== workspaceId) return;
    const saved = await apiClient.saveEnvironment({ name }, undefined);
    // Creating another environment must not overwrite edits or a selection
    // made while its request was in flight.
    if (saved && !dirty && editorGeneration === generation && apiClient.wsId() === workspaceId) {
      search = '';
      phoneOpen = true;
      selectedId = saved.id;
      seed(saved);
    }
  }
  let destroyed = false;
  let prompting = false;
  let securing = false;
  const removingIds = new Set<string>();
  $effect(() => () => { destroyed = true; });

  async function rename(env: ApiEnvironment): Promise<void> {
    if ((typeof prompting === 'boolean' && prompting) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    prompting = true;
    try {
      const name = await confirmer.promptText('Name', { title: 'Rename environment', confirmLabel: 'Rename', initial: env.name });
      if (!name || name === env.name || (typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      // Carry secret_keys through — omitting them would un-mark every secret.
      await apiClient.saveEnvironment({ name, variables: env.variables, secret_keys: env.secret_keys }, env.id);
    } finally {
      prompting = false;
    }
  }
  async function remove(env: ApiEnvironment): Promise<void> {
    if ((typeof removingIds !== 'undefined' && removingIds.has(env.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    if (typeof removingIds !== 'undefined') removingIds.add(env.id);
    try {
      const secrets = env.secret_keys.length ? ` Its ${env.secret_keys.length} secret value${env.secret_keys.length === 1 ? ' is' : 's are'} removed from the Keychain.` : '';
      if (!(await confirmer.ask(`Delete the environment “${env.name}”?${secrets} Requests that use its {{variables}} will send them unresolved.`, { title: 'Delete environment' }))) return;
      if ((typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      const deleted = await apiClient.deleteEnvironment(env.id);
      if (deleted && !(typeof destroyed === 'boolean' && destroyed) && selectedId === env.id) selectedId = null;
    } finally {
      if (typeof removingIds !== 'undefined') removingIds.delete(env.id);
    }
  }
  async function secureAll(): Promise<void> {
    if ((typeof securing === 'boolean' && securing) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    securing = true;
    try {
      if (!(await confirmer.ask(
        'Move every plaintext credential in your API client into the macOS Keychain: auth tokens and passwords in saved requests, and environment variables whose names look secret (token, secret, password, api key…). They are masked from then on.',
        { title: 'Secure plaintext secrets', confirmLabel: 'Secure secrets', danger: false },
      ))) return;
      if ((typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      await apiClient.secureAll();
    } finally {
      securing = false;
    }
  }
  function menu(e: MouseEvent, env: ApiEnvironment): void {
    ctxMenu.show(e, [
      { label: 'Rename…', icon: 'edit', action: () => void rename(env), disabled: !canEdit },
      { label: 'Secure plaintext secrets…', icon: 'shield', action: () => void secureAll(), disabled: !canEdit },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(env), disabled: !canEdit },
    ]);
  }
  const varCount = (env: ApiEnvironment) => Object.keys(env.variables).length + env.secret_keys.length;
</script>

<svelte:window onkeydown={onKeydown} />

<ListDetail
  module="api"
  pane="environments"
  name="Environments"
  open={phoneOpen}
  onback={() => (phoneOpen = false)}
  empty={apiClient.environments.length === 0 && !apiClient.listsPending && !apiClient.envLoadError}
  legacy={{ w: 'api.envListW' }}
>
  {#snippet list()}
    {#snippet searchBox()}
      <label class="side-search">
        <Icon name="search" size={12} />
        <input dir="auto" type="search" aria-label="Find an environment or variable name" placeholder="Environment or variable" bind:value={search}
          onkeydown={e => {
            if (!e.isComposing && !e.repeat && e.key === 'Enter' && filtered[0]) {
              e.preventDefault(); void pick(filtered[0]);
            }
          }} />
      </label>
    {/snippet}
    <!-- A failed/in-flight load is not "No environments yet". -->
    <ListPane
      count={filtered.length}
      searchRow={searchable ? searchBox : undefined}
      primary={canEdit ? { icon: 'plus', label: 'New environment', onclick: () => void create(), testid: 'api-new-environment' } : undefined}
      loading={apiClient.environments.length === 0 && apiClient.listsPending}
      error={apiClient.environments.length === 0 ? apiClient.envLoadError : null}
      issue={apiClient.envIssue}
      onretry={() => void apiClient.loadAll()}
    >
      {#if apiClient.environments.length > 0 && apiClient.envLoadError}
        <LoadState
          what="environments"
          variant="compact"
          loading={apiClient.loading}
          error={apiClient.envLoadError}
          issue={apiClient.envIssue}
          empty={false}
          onretry={() => void apiClient.loadAll()}
        />
      {/if}
      {#if search && !filtered.length}
        <button class="btn small ghost" onclick={() => search = ''}>No matches. Clear search</button>
      {/if}
      {#each filtered as env (env.id)}
        <SideRow
          title={environmentLabel(env)}
          meta="{plural(varCount(env), 'variable')}{env.secret_keys.length ? ` · ${plural(env.secret_keys.length, 'secret')}` : ''}"
          selected={env.id === selected?.id}
          testid="api-env-row"
          onclick={() => void pick(env)}
        >
          {#snippet trailing()}{#if env.is_active}<span class="chip ok" title="Used when you send">Active</span>{/if}{/snippet}
        </SideRow>
      {/each}
    </ListPane>
  {/snippet}

  {#if apiClient.environments.length === 0}
    {#if !apiClient.listsPending && !apiClient.envLoadError}<EmptyState
      variant="page"
      icon="globe"
      title="No environments yet"
      body="Create one per place you call, for example Staging and Production, each with its own base_url and api_token."
      actionLabel={canEdit ? 'New environment' : undefined}
      actionIcon="plus"
      onaction={canEdit ? create : undefined}
    />{/if}
  {:else}
    <div class="envs">
      {#if selected}
        <section class="editor" aria-label="Variables in {selected.name}">
          <header class="ed-head">
            <div class="ed-title">
              <h2>{environmentLabel(selected)}</h2>
              <span class="ed-status">{selected.is_active ? 'Active for requests' : 'Inactive'}</span>
            </div>
            <div class="ed-actions">
              {#if !selected.is_active}
                <button class="btn small" onclick={() => void apiClient.activateEnvironment(selected.id)} disabled={!canEdit}>Make active</button>
              {/if}
              <button class="btn small primary" onclick={save} disabled={!canEdit || !dirty || saving || hasDuplicates} title={hasDuplicates ? 'Resolve duplicate variable names before saving' : 'Save changes (⌘S)'}>{saving ? 'Saving…' : 'Save changes'}</button>
              <button class="icon-btn" onclick={(e) => menu(e, selected)} aria-label="Environment options" title="Environment options"><Icon name="more" size={14} /></button>
            </div>
          </header>

          <p class="intro">
            Use <code>{'{{name}}'}</code> in a URL, header, body or auth field. Otto uses the active environment when you send.
            Lock a value to store it in the macOS Keychain and restrict it to its original hosts.
          </p>

          <div class="var-table">
            <div class="vt-row vt-head">
              <span>Name</span>
              <span>Value</span>
              <span class="vt-secret" aria-hidden="true">Secret</span>
              <span></span>
            </div>
            {#each rows as row, i (row.id)}
              {@const normKey = row.key.trim()}
              {@const isDup = normKey !== '' && duplicateKeys.has(normKey)}
              <div class="vt-row var-row">
                <input dir="ltr" class="input mono var-key" class:invalid={isDup} placeholder="base_url" value={row.key} disabled={!canEdit}
                  aria-label="Variable name" aria-invalid={isDup ? 'true' : undefined} aria-describedby={isDup ? `env-dup-${row.id}` : undefined}
                  oninput={(e) => updateRow(i, { key: (e.currentTarget as HTMLInputElement).value })} />
                <input
                  class="input mono var-val"
                 
                  type={row.secret ? 'password' : 'text'}
                  placeholder={row.secret && !row.touched ? '•••••• stored in Keychain — type to replace' : 'https://api.example.com'}
                  value={row.value}
                  disabled={!canEdit}
                  aria-label="Value of {row.key || 'new variable'}"
                  oninput={(e) => updateRow(i, { value: (e.currentTarget as HTMLInputElement).value })}
                />
                <span class="vt-secret">
                  <button class="icon-btn" disabled={!canEdit}
                    title="Keep the value in the Keychain"
                    aria-label="Keep the value in the Keychain" aria-pressed={row.secret} onclick={() => void toggleSecret(i)}>
                    <Icon name={row.secret ? 'lock' : 'unlock'} size={14} />
                  </button>
                </span>
                <span>
                  {#if canEdit && !(i === rows.length - 1 && row.key === '' && row.value === '')}
                    <button class="icon-btn" data-remove-row title="Remove variable {row.key || i + 1}" aria-label="Remove variable {row.key || i + 1}" onclick={(e) => removeRow(i, e)}><Icon name="x" size={12} /></button>
                  {/if}
                </span>
              </div>
              {#if isDup}
                <p class="vt-err" id="env-dup-{row.id}">Duplicate name “{normKey}” — variable names must be unique across plain and secret entries.</p>
              {/if}
            {/each}
          </div>
          <p class="foot">Use a variable as <code>{'{{base_url}}'}</code>. Session variables (set by scripts or in a request’s ⋯ menu) override these for the current session only.</p>
          {#key loadedFor}
            <EnvironmentRoute value={route} url={internalUrl} disabled={!canEdit} onchange={(next) => { route = next; markDirty(); }} />
            {#if selected.id === loadedFor && !route}<div class="signin"><SigninPicker bind:this={picker} kind="api_env" consumerId={selected.id} disabled={!canEdit} onchange={markDirty} /></div>{/if}
          {/key}
        </section>
      {/if}
    </div>
  {/if}
</ListDetail>

<style>
  .envs {
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 0 20px 24px;
    background: var(--surface);
    container-type: inline-size;
    min-height: 0;
    overflow-y: auto;
    flex: 1;
  }
  .intro {
    margin: 0;
    max-width: 760px;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .signin {
    max-inline-size: 560px;
  }
  .editor {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .ed-head {
    position: sticky;
    inset-block-start: 0;
    z-index: 1;
    background: var(--surface);
    padding-block: 12px;
    border-block-end: 1px solid var(--separator);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
  .ed-title, .ed-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    min-inline-size: 0;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ed-status {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .var-table {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  @container (min-width: 481px) {
    .var-table { border: 1px solid var(--border); border-radius: var(--radius-m); gap: 0; overflow: hidden; }
    .var-table .vt-head { padding: 8px 0; background: var(--surface-2); }
    .vt-head span:not(.vt-secret) { padding-inline: 10px; }
    .var-row { border-block-start: 1px solid var(--separator); }
    .var-row :is(.var-key, .var-val) { padding-inline: 10px; block-size: 36px; border: 0; border-radius: 0; background: transparent; }
    .var-row .var-key { border-inline-end: 1px solid var(--separator); }
    .var-row :is(.var-key, .var-val):focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
    .var-row .var-key.invalid { outline: 2px solid var(--danger); outline-offset: -2px; }
    .var-table .vt-err { padding-inline: 10px; padding-block: 6px; }
  }
  .vt-row {
    display: grid;
    grid-template-columns: minmax(120px, 30%) minmax(0, 1fr) 52px 36px;
    gap: 0;
    align-items: center;
  }
  .vt-head {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 0 2px;
  }
  .vt-secret {
    display: flex;
    justify-content: center;
  }
  .var-key,
  .var-val {
    min-width: 0;
    width: 100%;
    font-size: var(--fs-s);
  }
  .var-key.invalid {
    border-color: var(--danger);
  }
  .vt-err {
    margin: 0 0 2px;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .vt-secret > button[aria-pressed='true'] {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .foot {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .envs {
      padding: 0 14px 24px;
    }
  }
  @container (max-width: 480px) {
    .vt-row { grid-template-columns: minmax(0, 1fr) 44px 44px; gap: 4px; padding-block: 6px; border-block-start: 1px solid var(--separator); }
    .vt-head { display: none; }
    .var-val { grid-row: 2; grid-column: 1 / -1; }
    .vt-row :is(input, button), .ed-actions button { min-block-size: 44px; }
    .vt-row button, .ed-actions :global(.icon-btn) { min-inline-size: 44px; }
  }
  @media (max-height: 560px) { .ed-head { position: static; } }
</style>
