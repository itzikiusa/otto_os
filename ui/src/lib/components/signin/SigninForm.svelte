<script lang="ts">
  // Add or change a sign-in: the service's address, the account (a Site
  // Credential, so the password stays in the Keychain) and the exact hosts that
  // may get the password, which the person confirms before anything is saved.
  import { onMount, untrack } from 'svelte';
  import * as browserApi from '../../api/browser';
  import { signinsApi } from '../../api/signins';
  import type { BrowserCredential, CreateSigninReq, Signin } from '../../api/types';
  import { announceShown } from '../../announce.svelte';
  import { loadErrorText } from '../../loadError';
  import { ENTRA_HOST, hostsProblem, parseHosts, urlProblem } from '../../signinModel';
  import type { SigninFormRequest } from '../../stores/signinRequests.svelte';
  import { signins } from '../../stores/signins.svelte';
  import { ws } from '../../stores/workspace.svelte';
  import { toasts } from '../../toast.svelte';
  import LoadState from '../LoadState.svelte';
  import Modal from '../Modal.svelte';

  interface Props {
    request: SigninFormRequest;
    onclose: () => void;
  }
  let { request, onclose }: Props = $props();

  // Snapshots on purpose: the form is mounted anew for each request.
  const init = untrack(() => request);
  const old = untrack(() => signins.get(init.id));
  const NEW = 'new';

  let name = $state(old?.name ?? '');
  let url = $state(old?.url ?? init.url ?? '');
  let account = $state(old?.credential?.id ?? '');
  let username = $state('');
  let password = $state('');
  let hosts = $state((old?.hosts ?? [ENTRA_HOST]).join(', '));
  let provider = $state(old?.provider ?? '');
  let saving = $state(false);
  let error = $state('');
  let tried = $state(false);
  let passwordEl = $state<HTMLInputElement | null>(null);

  let credentials = $state.raw<BrowserCredential[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  // Site Credentials belong to a workspace: the current one, else the first.
  const workspaceId = ws.currentId ?? ws.workspaces[0]?.id ?? '';

  async function loadCredentials(): Promise<void> {
    loading = true;
    loadError = '';
    try {
      credentials = workspaceId ? await browserApi.listCredentials(workspaceId) : [];
      if (!account && !credentials.length) account = NEW;
    } catch (e) {
      loadError = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  onMount(() => {
    void loadCredentials();
    if (init.focus === 'password') passwordEl?.focus();
  });

  /** The account in use may live in another workspace: keep it selectable. */
  const elsewhere = $derived(old?.credential && !credentials.some((c) => c.id === old.credential?.id) ? old.credential : null);

  const list = $derived(parseHosts(hosts));
  const hostsChanged = $derived(!old || list.join() !== old.hosts.join());
  // Another account's password would go to these hosts: confirm them again.
  const mustConfirm = $derived(hostsChanged || account !== old?.credential?.id);
  /** The hosts and account the box was ticked for: any change unticks it. */
  let confirmedFor = $state('');
  const agreement = $derived(`${list.join()}|${account}`);
  const confirmed = $derived(confirmedFor === agreement);

  const problems = $derived({
    name: name.trim() ? '' : 'Enter a name.',
    url: urlProblem(url),
    account: !account ? 'Choose the account.' : account === NEW && !workspaceId ? 'Open a workspace first: accounts are kept in one.' : '',
    username: account === NEW && !username.trim() ? 'Enter the user name.' : '',
    password: account === NEW && !password ? 'Enter the password.' : '',
    hosts: hostsProblem(list),
    confirmed: mustConfirm && !confirmed ? 'Check the hosts, then tick the box.' : '',
  });
  const ready = $derived(Object.values(problems).every((p) => !p));
  const show = (p: string): string => (tried ? p : '');
  const dirty = $derived(
    name !== (old?.name ?? '') || url !== (old?.url ?? init.url ?? '') || provider !== (old?.provider ?? '') || !!password || !!username || (!!old && mustConfirm),
  );

  async function save(andSignIn: boolean): Promise<void> {
    if (saving) return;
    tried = true;
    error = '';
    if (!ready) return;
    saving = true;
    try {
      if (account === NEW) {
        const made = await browserApi.createCredential(workspaceId, { domain: list[0], username: username.trim(), password, notes: `Used by the sign-in “${name.trim()}”` });
        // Kept selected, so a second try after an error below doesn't store it twice.
        credentials = [...credentials, made];
        account = made.id;
        [username, password] = ['', ''];
        confirmedFor = agreement;
      } else if (password) {
        await browserApi.updateCredential(account, { password });
        password = '';
      }
      const body: CreateSigninReq = { name: name.trim(), url: url.trim(), credential_id: account, hosts: list, provider: provider.trim() };
      const s: Signin = old
        ? await signinsApi.update(old.id, { ...body, credential_id: account === old.credential?.id ? undefined : account })
        : await signinsApi.create(body);
      signins.apply(s);
      toasts.success(old ? 'Sign-in saved' : 'Sign-in added', s.name);
      init.onsaved?.(s);
      onclose();
      if (andSignIn) signins.open(s.id, { start: true });
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      saving = false;
    }
  }
</script>

{#snippet problem(text: string)}{#if text}<span class="hint bad">{text}</span>{/if}{/snippet}

<Modal title={old ? 'Edit sign-in' : 'Add sign-in'} width={560} {onclose} {dirty} dismissable={!saving}>
  <form class="form" id="signin-form" onsubmit={(e) => { e.preventDefault(); void save(true); }} data-testid="signin-form">
    <div class="field">
      <label for="si-name">Name</label>
      <input id="si-name" class="input" dir="auto" bind:value={name} placeholder="Jenkins" maxlength="80" aria-invalid={!!show(problems.name)} />
      {@render problem(show(problems.name))}
    </div>
    <div class="field">
      <label for="si-url">Address of the service</label>
      <input id="si-url" class="input mono" dir="ltr" bind:value={url} placeholder="https://jenkins.example.com/" autocapitalize="off" spellcheck={false} aria-invalid={!!show(problems.url)} />
      <span class="hint">The address behind Cloudflare Access. The session is sent only there.</span>
      {@render problem(show(problems.url))}
    </div>
    <div class="field">
      <label for="si-account">Account</label>
      <LoadState variant="compact" what="your accounts" {loading} error={loadError} empty={loading || !!loadError} onretry={() => void loadCredentials()}>
        <select id="si-account" class="input" bind:value={account} aria-invalid={!!show(problems.account)}>
          <option value="" disabled>Choose an account…</option>
          {#if elsewhere}<option value={elsewhere.id}>{elsewhere.username} · {elsewhere.domain}</option>{/if}
          {#each credentials as c (c.id)}<option value={c.id}>{c.username} · {c.domain}</option>{/each}
          <option value={NEW}>New account…</option>
        </select>
      </LoadState>
      {@render problem(show(problems.account))}
    </div>
    {#if account === NEW}
      <div class="field">
        <label for="si-user">User name</label>
        <input id="si-user" class="input mono" dir="ltr" bind:value={username} placeholder="you@example.com" autocapitalize="off" autocomplete="off" spellcheck={false} aria-invalid={!!show(problems.username)} />
        {@render problem(show(problems.username))}
      </div>
    {/if}
    {#if account}
      <div class="field">
        <label for="si-password">{account === NEW ? 'Password' : 'New password'}</label>
        <input id="si-password" class="input" type="password" dir="ltr" bind:this={passwordEl} bind:value={password} autocomplete="off" placeholder={account === NEW ? '' : 'Leave empty to keep the stored password'} aria-invalid={!!show(problems.password)} />
        <span class="hint">Kept in the macOS Keychain as a site credential. Agents can’t use it.</span>
        {@render problem(show(problems.password))}
      </div>
    {/if}
    <div class="field">
      <label for="si-hosts">Hosts that may get the password</label>
      <input id="si-hosts" class="input mono" dir="ltr" bind:value={hosts} placeholder={ENTRA_HOST} autocapitalize="off" spellcheck={false} aria-invalid={!!show(problems.hosts)} />
      <span class="hint">The page where you type your password today. For Microsoft Entra ID (Azure) it is <code>{ENTRA_HOST}</code>; separate several with commas.</span>
      {@render problem(show(problems.hosts))}
      {#if mustConfirm}
        <label class="check">
          <input type="checkbox" checked={confirmed} onchange={(e) => (confirmedFor = e.currentTarget.checked ? agreement : '')} data-testid="signin-confirm-hosts" />
          <span>Otto may type my password on {list.length === 1 ? 'this host' : 'these hosts'} and nowhere else: <strong class="mono" dir="ltr">{list.join(', ') || '—'}</strong></span>
        </label>
        {@render problem(show(problems.confirmed))}
      {/if}
    </div>
    <div class="field">
      <label for="si-provider">Sign-in choice <span class="dim">(optional)</span></label>
      <input id="si-provider" class="input" dir="auto" bind:value={provider} placeholder="Azure AD" maxlength="80" />
      <span class="hint">The button to press when the Cloudflare page offers several. Otto asks you if it can’t tell.</span>
    </div>
    {#if error}<div class="err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" disabled={saving} onclick={onclose}>Cancel</button>
    <span class="spacer"></span>
    <button type="button" class="btn" disabled={saving} onclick={() => void save(false)}>Save</button>
    <button type="submit" form="signin-form" class="btn primary" disabled={saving} data-testid="signin-save">{saving ? 'Saving…' : 'Save and sign in'}</button>
  {/snippet}
</Modal>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  .field {
    margin: 0;
  }
  .hint {
    line-height: 1.5;
  }
  .field .hint.bad,
  .err {
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .check {
    display: flex;
    gap: var(--sp-4);
    align-items: flex-start;
    margin-block-start: var(--sp-2);
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
  }
  .check strong {
    overflow-wrap: anywhere;
    font-weight: 600;
  }
  .dim {
    color: var(--text-dim);
    font-weight: 400;
  }
  .mono,
  code {
    font-family: var(--font-mono);
  }
  .spacer {
    flex: 1;
  }
</style>
