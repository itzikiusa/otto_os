<script lang="ts">
  import { onDestroy } from 'svelte';
  import LoadState from './LoadState.svelte';
  import { announce, announceShown } from '../announce.svelte';
  import { api } from '../api/client';
  import type { Session, ProviderAccount } from '../api/types';
  import { ws } from '../stores/workspace.svelte';
  import ControlHelp from '../firstRun/ControlHelp.svelte';
  import LazyTerminal from './LazyTerminal.svelte';
  import { loadErrorText } from '../loadError';
  let { provider, value = '', workspaceId, onchange, onchecked, inlineLogin = false }: {
    inlineLogin?: boolean;
    onchecked?: (id: string, signedIn: boolean) => void;
    provider: string; value?: string; workspaceId: string; onchange: (id: string) => void;
  } = $props();
  const picker = $props.id();
  let action = $state<'profile' | 'login' | 'check'>('profile');
  let accounts = $state.raw<ProviderAccount[]>([]);
  let adding = $state(false);
  let label = $state('');
  let busy = $state(false);
  let error = $state('');
  let status = $state('');
  let loginSession = $state.raw<Session | null>(null);
  let listLoading = $state(false);
  let listError = $state('');
  let accountLoadSeq = 0;
  let actionSeq = 0;
  let destroyed = false;
  onDestroy(() => {
    if (typeof destroyed === 'boolean') destroyed = true;
    ++accountLoadSeq;
    if (typeof actionSeq === 'number') ++actionSeq;
  });
  function cancelAccountLoad(): void { ++accountLoadSeq; }
  async function loadAccounts(): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const currentProvider = provider;
    const seq = ++accountLoadSeq;
    listLoading = true;
    listError = '';
    try {
      const all = await api.get<ProviderAccount[]>('/auth/provider-accounts');
      if (isDestroyed() || seq !== accountLoadSeq || provider !== currentProvider) return;
      accounts = all.filter((a) => a.provider === currentProvider);
    } catch (e) {
      if (!isDestroyed() && seq === accountLoadSeq && provider === currentProvider) listError = loadErrorText(e);
    } finally {
      if (!isDestroyed() && seq === accountLoadSeq) listLoading = false;
    }
  }
  $effect(() => {
    void provider;
    if (typeof actionSeq === 'number') ++actionSeq;
    busy = false;
    error = status = '';
    loginSession = null;
    accounts = [];
    void loadAccounts();
    return cancelAccountLoad;
  });
  async function add() {
    if (busy) return;
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const hasActionSeq = typeof actionSeq === 'number';
    const targetProvider = provider;
    const seq = hasActionSeq ? ++actionSeq : 0;
    busy = true; error = '';
    try {
      const account = await api.post<ProviderAccount>('/auth/provider-accounts', { provider: targetProvider, label });
      if (isDestroyed() || (hasActionSeq && seq !== actionSeq) || provider !== targetProvider) return;
      if (typeof accountLoadSeq === 'number') ++accountLoadSeq;
      if (typeof listLoading === 'boolean') listLoading = false;
      accounts = [...accounts, account]; onchange(account.id); label = ''; adding = false;
      status = 'Profile created. Sign in to connect its subscription.';
      announce(status);
    } catch (e) {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq) && provider === targetProvider) error = loadErrorText(e);
    } finally {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq)) busy = false;
    }
  }
  async function login() {
    if (busy || !value) return;
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const hasActionSeq = typeof actionSeq === 'number';
    const selected = value;
    const seq = hasActionSeq ? ++actionSeq : 0;
    busy = true; error = ''; status = '';
    try {
      const sess = await api.post<Session>(`/auth/provider-accounts/${encodeURIComponent(selected)}/login`, { workspace_id: workspaceId });
      if (isDestroyed() || (hasActionSeq && seq !== actionSeq) || value !== selected) return;
      loginSession = sess;
      // addSession also navigates to Agents. A setup draft needs the terminal
      // inline. The session-created event still registers it in the sidebar.
      if (!inlineLogin) ws.addSession(sess);
    } catch (e) {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq) && value === selected) {
        onchecked?.(selected, false);
        error = loadErrorText(e);
      }
    } finally {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq)) busy = false;
    }
  }
  async function check() {
    if (busy || !value) return;
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const hasActionSeq = typeof actionSeq === 'number';
    const selected = value;
    const seq = hasActionSeq ? ++actionSeq : 0;
    busy = true; error = ''; status = '';
    try {
      const result = await api.get<{signed_in: boolean}>(`/auth/provider-accounts/${encodeURIComponent(selected)}/status`);
      if (isDestroyed() || (hasActionSeq && seq !== actionSeq) || value !== selected) return;
      status = result.signed_in ? 'Signed in' : 'Sign-in required';
      if (result.signed_in) loginSession = null;
      onchecked?.(selected, result.signed_in);
      announce(status);
    } catch (e) {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq) && value === selected) {
        onchecked?.(selected, false);
        error = loadErrorText(e);
      }
    } finally {
      if (!isDestroyed() && (!hasActionSeq || seq === actionSeq)) busy = false;
    }
  }
</script>

<div class="account-picker">
  <!-- One row: the picker and its actions side by side (they used to stack,
       leaving "Add account" stranded under the select). -->
  <div class="actions">
    <label>
      <span>{provider} account</span>
      <select class="input" value={value} disabled={busy} onchange={(e) => { onchange(e.currentTarget.value); status = ''; error = ''; loginSession = null; }}>
        <option value="">Default CLI account</option>
        {#if value && !accounts.some((account) => account.id === value)}<option value={value}>Selected account</option>{/if}
        {#each accounts as account (account.id)}<option value={account.id}>{account.label}</option>{/each}
      </select>
    </label>
    <button class="btn small" type="button" disabled={busy} aria-expanded={adding} onclick={() => (adding = !adding)}>Add account…</button>
    {#if value}
      <button class="btn small" type="button" disabled={busy} id={picker + "-login"} onclick={() => { action = 'login'; onchecked?.(value, false); void login(); }}>Sign in</button>
      <button class="btn small" type="button" disabled={busy} id={picker + "-check"} onclick={() => { action = 'check'; void check(); }}>Check sign-in</button>
    {/if}
  </div>
  {#if listLoading}<LoadState what="accounts" variant="compact" loading empty />{/if}
  {#if listError}<p class="error" use:announceShown={{ text: listError, assertive: true }}>{listError} <button class="btn small" type="button" id={picker + "-retry"} onclick={loadAccounts} disabled={listLoading}>Retry accounts</button></p>{/if}
  {#if listError}
    <ControlHelp label="loading accounts" control={picker + '-retry'} text="Check your connection to Otto and retry. Retrying keeps the selected login and any draft." />
  {/if}
  {#if adding}
    <div class="actions">
      <input dir="auto" class="input" id={picker + "-profile"} aria-label="Account label" placeholder="Personal, Work…" maxlength="80" bind:value={label} />
      <button class="btn small" type="button" disabled={busy || !label.trim()} onclick={() => { action = 'profile'; void add(); }}>Create profile</button>
    </div>
    <p>Each profile has its own subscription login. Your default CLI account stays available.</p>
  {/if}
  <!-- Spoken through announce() where it's set; this is the visible copy. -->
  {#if status}<p>{status}</p>{/if}
  {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {#if error && action === 'profile' && adding}
    <ControlHelp label="the account label" control={picker + '-profile'} text="Choose a short, unique name such as Work. Keep credentials out of the label." />
  {:else if value && (status === 'Sign-in required' || (error && action === 'check'))}
    <ControlHelp label="agent sign-in" control={picker + '-check'} text="Use Sign in to open the provider terminal. Follow its instructions, then check this account again. Never paste a token into a request." />
  {:else if value && error && action === 'login'}
    <ControlHelp label="starting sign-in" control={picker + '-login'} text="Check that the provider CLI is installed on the Mac running Otto and that you have permission to start a session in this workspace." />
  {/if}
  {#if loginSession}
    <p>Complete the provider’s sign-in below, then check sign-in.</p>
    <div class="login-terminal"><LazyTerminal sessionId={loginSession.id} /></div>
  {/if}
</div>

<style>
  .account-picker { display: flex; flex-direction: column; gap: 6px; margin-block: 10px; min-width: 0; }
  label, .actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  label span { font-size: var(--fs-s); }
  label span::first-letter { text-transform: uppercase; }
  @media (pointer: coarse) {
    .actions :is(button, select, input) { min-block-size: var(--hit-min); }
  }
  select, input { width: auto; min-width: 0; max-width: 100%; }
  p { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .error { color: var(--danger); }
  .login-terminal { height: 260px; max-height: 260px; min-width: 0; overflow: hidden; }
</style>
