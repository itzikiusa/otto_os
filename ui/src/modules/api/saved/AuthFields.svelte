<script lang="ts">
  // The fields of a login: of the open request, or of a saved one in its
  // dialog. A stored secret shows as an empty field that says so; typing
  // replaces it, leaving it empty keeps it.
  import { onDestroy } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { baseUrl, isAbortError } from '../../../lib/api/client';
  import type { ApiAuth, ApiSecretable } from '../../../lib/api/types';
  import { isSecretRef } from '../../../lib/api/types';
  import { toastError } from '../../../lib/toastError';
  import { claimsProblem, type JwtAuth } from './logins';

  interface Props {
    auth: ApiAuth;
    onchange: (patch: Partial<ApiAuth>) => void;
    /** Gets an OAuth token and hands it to the owner. */
    gettoken: (signal: AbortSignal) => Promise<void>;
    /** False where no request is open to come back to from the browser. */
    browserSignIn?: boolean;
    /** Starts the ids of the fields: a dialog stands over the same fields. */
    ids?: string;
  }
  let { auth, onchange, gettoken, browserSignIn = true, ids = 'auth' }: Props = $props();

  let shown = $state(false);
  const claims = $derived(auth.type === 'jwt' ? claimsProblem(auth.claims) : '');
  function set(patch: Partial<ApiAuth>): void { onchange(patch); }

  // A saved secret comes back as a {"$secret": ref} marker: render it masked
  // (empty input + placeholder); typing replaces it with plaintext, which the
  // daemon moves to the Keychain on the next save.
  function secretValue(v: ApiSecretable | undefined): string {
    return typeof v === 'string' ? v : '';
  }
  function secretPlaceholder(v: ApiSecretable | undefined, fallback: string): string {
    return isSecretRef(v) ? '•••••• stored in Keychain — type to replace' : fallback;
  }

  const warmOAuth = (): void => void import('../oauthFlow').catch(() => {});
  let fetchingToken = $state(false);
  let oauthAbort: AbortController | null = null;
  /** Inline field error under Token URL (never a toast for a field error). */
  let tokenUrlError = $state('');
  function cancelToken(): void {
    oauthAbort?.abort();
    oauthAbort = null;
    fetchingToken = false;
  }
  onDestroy(cancelToken);
  async function fetchToken(): Promise<void> {
    if (fetchingToken || auth.type !== 'oauth2') return;
    if (!auth.token_url.trim()) { tokenUrlError = 'Enter the OAuth token endpoint first.'; return; }
    tokenUrlError = '';
    const ac = new AbortController();
    oauthAbort = ac;
    fetchingToken = true;
    try {
      await gettoken(ac.signal);
    } catch (e) {
      if (!ac.signal.aborted && !isAbortError(e)) toastError('Couldn’t get a token', e);
    } finally {
      if (oauthAbort === ac) { oauthAbort = null; fetchingToken = false; }
    }
  }
</script>

<div class="login-fields">
  {#if auth.type === 'bearer'}
    <div class="field-row">
      <label for="{ids}-token">Token</label>
      <input dir="ltr" id="{ids}-token" class="input mono grow" type={shown ? 'text' : 'password'} value={secretValue(auth.token)} oninput={(e) => set({ token: e.currentTarget.value })} placeholder={secretPlaceholder(auth.token, '{{api_token}}')} />
      <button type="button" class="icon-btn" aria-label={shown ? 'Hide token' : 'Show token'} title={shown ? 'Hide token' : 'Show token'} aria-pressed={shown} onclick={() => (shown = !shown)}>
        <Icon name={shown ? 'eyeOff' : 'eye'} size={14} />
      </button>
    </div>
  {:else if auth.type === 'basic'}
    <div class="field-row">
      <label for="{ids}-user">Username</label>
      <input dir="auto" id="{ids}-user" class="input grow" value={auth.username} oninput={(e) => set({ username: e.currentTarget.value })} />
    </div>
    <div class="field-row">
      <label for="{ids}-pass">Password</label>
      <input id="{ids}-pass" class="input grow" type="password" value={secretValue(auth.password)} oninput={(e) => set({ password: e.currentTarget.value })} placeholder={secretPlaceholder(auth.password, '')} />
    </div>
  {:else if auth.type === 'api_key'}
    <div class="field-row">
      <label for="{ids}-key">Key name</label>
      <input dir="ltr" id="{ids}-key" class="input mono grow" value={auth.key} oninput={(e) => set({ key: e.currentTarget.value })} placeholder="X-Api-Key" />
    </div>
    <div class="field-row">
      <label for="{ids}-value">Value</label>
      <input dir="ltr" id="{ids}-value" class="input mono grow" type={shown ? 'text' : 'password'} value={secretValue(auth.value)} oninput={(e) => set({ value: e.currentTarget.value })} placeholder={secretPlaceholder(auth.value, '{{api_key}}')} />
      <button type="button" class="icon-btn" aria-label={shown ? 'Hide API key value' : 'Show API key value'} title={shown ? 'Hide value' : 'Show value'} aria-pressed={shown} onclick={() => (shown = !shown)}>
        <Icon name={shown ? 'eyeOff' : 'eye'} size={14} />
      </button>
    </div>
    <div class="field-row">
      <label for="{ids}-in">Send as</label>
      <select id="{ids}-in" class="input" value={auth.in} onchange={(e) => set({ in: e.currentTarget.value as 'header' | 'query' })}>
        <option value="header">A header</option>
        <option value="query">A query parameter</option>
      </select>
    </div>
  {:else if auth.type === 'jwt'}
    <div class="field-row">
      <label for="{ids}-alg">Algorithm</label>
      <select id="{ids}-alg" class="input" value={auth.algorithm} onchange={(e) => set({ algorithm: e.currentTarget.value as JwtAuth['algorithm'] })}>
        <option value="HS256">HS256 (shared key)</option>
        <option value="HS384">HS384 (shared key)</option>
        <option value="HS512">HS512 (shared key)</option>
        <option value="RS256">RS256 (private key)</option>
        <option value="ES256">ES256 (private key)</option>
      </select>
    </div>
    <div class="field-row">
      <label for="{ids}-skey">Key</label>
      {#if auth.algorithm.startsWith('HS')}
        <input dir="ltr" id="{ids}-skey" class="input mono grow" type={shown ? 'text' : 'password'} autocomplete="off" value={secretValue(auth.signing_key)} oninput={(e) => set({ signing_key: e.currentTarget.value })} placeholder={secretPlaceholder(auth.signing_key, '{{jwt_key}}')} />
        <button type="button" class="icon-btn" aria-label={shown ? 'Hide key' : 'Show key'} title={shown ? 'Hide key' : 'Show key'} aria-pressed={shown} onclick={() => (shown = !shown)}>
          <Icon name={shown ? 'eyeOff' : 'eye'} size={14} />
        </button>
      {:else}
        <textarea dir="ltr" id="{ids}-skey" class="input mono grow" rows="4" spellcheck="false" autocomplete="off" value={secretValue(auth.signing_key)} oninput={(e) => set({ signing_key: e.currentTarget.value })} placeholder={secretPlaceholder(auth.signing_key, '-----BEGIN PRIVATE KEY-----')}></textarea>
      {/if}
    </div>
    {#if auth.algorithm.startsWith('HS')}
      <div class="field-row">
        <label for="{ids}-enc">Key is used as</label>
        <select id="{ids}-enc" class="input" value={auth.key_encoding} onchange={(e) => set({ key_encoding: e.currentTarget.value as JwtAuth['key_encoding'] })}>
          <option value="text">Text, as typed</option>
          <option value="base64">The base64 text of the key</option>
          <option value="base64-decoded">Bytes, decoded from base64</option>
        </select>
      </div>
    {/if}
    <div class="field-row">
      <label for="{ids}-sub">Subject</label>
      <input dir="ltr" id="{ids}-sub" class="input mono grow" value={auth.subject} oninput={(e) => set({ subject: e.currentTarget.value })} placeholder={'{{user_id}}'} />
    </div>
    <div class="field-row">
      <label for="{ids}-exp">Valid for (minutes)</label>
      <input id="{ids}-exp" class="input num" type="number" min="1" step="1" value={auth.expires_in_minutes || ''} aria-invalid={auth.expires_in_minutes > 0 ? undefined : 'true'} oninput={(e) => set({ expires_in_minutes: Math.max(0, Math.trunc(Number(e.currentTarget.value)) || 0) })} />
    </div>
    <div class="field-row">
      <label for="{ids}-claims">More claims</label>
      <textarea dir="ltr" id="{ids}-claims" class="input mono grow" rows="3" spellcheck="false" value={auth.claims} aria-invalid={claims ? 'true' : undefined} aria-describedby={claims ? `${ids}-claims-err` : undefined} oninput={(e) => set({ claims: e.currentTarget.value })} placeholder={'{ "role": "admin" }'}></textarea>
    </div>
    {#if claims}<p class="field-error" id="{ids}-claims-err">{claims}</p>{/if}
    <div class="field-row">
      <label for="{ids}-hname">Header</label>
      <input dir="ltr" id="{ids}-hname" class="input mono grow" value={auth.header} oninput={(e) => set({ header: e.currentTarget.value })} placeholder="Authorization" />
    </div>
    <div class="field-row">
      <label for="{ids}-prefix">Prefix</label>
      <input dir="ltr" id="{ids}-prefix" class="input mono grow" value={auth.prefix} oninput={(e) => set({ prefix: e.currentTarget.value })} placeholder="None: only the token" />
    </div>
    <p class="tab-help">Sent as <code dir="ltr">{auth.header.trim() || 'Authorization'}: {auth.prefix.trim() ? `${auth.prefix.trim()} ` : ''}&lt;token&gt;</code></p>
  {:else if auth.type === 'oauth2'}
    <div class="field-row">
      <label for="{ids}-grant">How to sign in</label>
      <select id="{ids}-grant" class="input" value={auth.grant} onchange={(e) => set({ grant: e.currentTarget.value as 'client_credentials' | 'password' | 'refresh_token' | 'authorization_code' })}>
        <option value="authorization_code">In the browser (authorization code + PKCE)</option>
        <option value="client_credentials">Client credentials (app-to-app)</option>
        <option value="password">Username and password</option>
        <option value="refresh_token">Refresh token</option>
      </select>
    </div>
    {#if auth.grant === 'authorization_code'}
      <div class="field-row"><label for="{ids}-aurl">Authorization URL</label><input dir="ltr" id="{ids}-aurl" class="input mono grow" value={auth.authorization_url ?? ''} oninput={(e) => set({ authorization_url: e.currentTarget.value })} placeholder="https://auth.example.com/oauth/authorize" /></div>
      <p class="tab-help">Register this callback URL with your provider: <code>{baseUrl().replace(/\/$/, '')}/api/v1/api-client/oauth2/callback</code>. {browserSignIn ? '“Get token” saves the request, opens your browser and stores the tokens in the Keychain.' : 'Signing in with the browser starts from a request: sign in there, then save that login as a preset.'}</p>
    {/if}
    <div class="field-row">
      <label for="{ids}-turl">Token URL</label>
      <input dir="ltr" id="{ids}-turl" class="input mono grow" value={auth.token_url}
        aria-invalid={tokenUrlError ? 'true' : undefined} aria-describedby={tokenUrlError ? `${ids}-turl-err` : undefined}
        oninput={(e) => { tokenUrlError = ''; set({ token_url: e.currentTarget.value }); }} placeholder="https://auth.example.com/oauth/token" />
    </div>
    {#if tokenUrlError}<p class="field-error" id="{ids}-turl-err">{tokenUrlError}</p>{/if}
    <div class="field-row">
      <label for="{ids}-cid">Client ID</label>
      <input dir="ltr" id="{ids}-cid" class="input mono grow" value={auth.client_id} oninput={(e) => set({ client_id: e.currentTarget.value })} />
    </div>
    <div class="field-row">
      <label for="{ids}-csec">Client secret</label>
      <input id="{ids}-csec" class="input mono grow" type="password" value={secretValue(auth.client_secret)} oninput={(e) => set({ client_secret: e.currentTarget.value })} placeholder={secretPlaceholder(auth.client_secret, '')} />
    </div>
    {#if auth.grant === 'password'}
      <div class="field-row">
        <label for="{ids}-ouser">Username</label>
        <input dir="auto" id="{ids}-ouser" class="input grow" value={auth.username} oninput={(e) => set({ username: e.currentTarget.value })} />
      </div>
      <div class="field-row">
        <label for="{ids}-opass">Password</label>
        <input id="{ids}-opass" class="input grow" type="password" value={secretValue(auth.password)} oninput={(e) => set({ password: e.currentTarget.value })} placeholder={secretPlaceholder(auth.password, '')} />
      </div>
    {/if}
    {#if auth.grant === 'refresh_token'}
      <div class="field-row">
        <label for="{ids}-rt">Refresh token</label>
        <input dir="ltr" id="{ids}-rt" class="input mono grow" value={secretValue(auth.refresh_token)} oninput={(e) => set({ refresh_token: e.currentTarget.value })} placeholder={secretPlaceholder(auth.refresh_token, '')} />
      </div>
    {/if}
    <div class="field-row">
      <label for="{ids}-scope">Scope</label>
      <input dir="ltr" id="{ids}-scope" class="input mono grow" value={auth.scope} oninput={(e) => set({ scope: e.currentTarget.value })} placeholder="read write" />
    </div>
    <div class="field-row">
      <span class="field-spacer"></span>
      <button class="btn small" onpointerenter={warmOAuth} onfocus={warmOAuth} onclick={() => void fetchToken()} disabled={fetchingToken || (!browserSignIn && auth.grant === 'authorization_code')}>
        <Icon name="key" size={12} />{fetchingToken ? 'Getting token…' : 'Get token'}
      </button>
      {#if fetchingToken}
        <button class="btn small" onclick={cancelToken}>
          <Icon name="stop" size={12} />Cancel
        </button>
      {/if}
      {#if isSecretRef(auth.access_token) || auth.access_token}
        <span class="chip ok">{isSecretRef(auth.access_token) ? 'Access token stored in Keychain' : 'Access token received'}</span>
      {/if}
    </div>
  {/if}
  {#if auth.type !== 'none'}
    <p class="keychain-note"><Icon name="lock" size={12} /><span>When you save, tokens and passwords move to the macOS Keychain. They’re never written to disk, shown again, or included in exports.{#if browserSignIn}{' '}To share one login across requests, save it as a preset, or put the secret in an environment and use a <code>{'{{variable}}'}</code>.{/if}</span></p>
  {/if}
</div>

<style>
  .login-fields { display: flex; flex-direction: column; gap: 8px; container-type: inline-size; }
  .field-row { display: flex; align-items: center; gap: 8px; }
  .field-row > label, .field-spacer { inline-size: 120px; flex-shrink: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .field-row:has(textarea) { align-items: flex-start; }
  .field-row:has(textarea) > label { padding-block-start: 6px; }
  textarea { min-inline-size: 0; resize: vertical; font-size: var(--fs-s); }
  .num { inline-size: 110px; }
  .field-error { margin: 0; font-size: var(--fs-s); color: var(--danger); }
  .tab-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); overflow-wrap: anywhere; }
  .keychain-note { display: flex; align-items: flex-start; gap: 6px; margin: 4px 0 0; font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.5; }
  .keychain-note :global(svg) { margin-block-start: 2px; flex-shrink: 0; }
  @container (max-width: 560px) {
    .field-row { flex-wrap: wrap; }
    .field-row > label, .field-spacer { inline-size: 100%; }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .field-row :is(input, select, button) { min-block-size: 44px; }
    .field-row :global(.icon-btn) { min-inline-size: 44px; }
  }
</style>
