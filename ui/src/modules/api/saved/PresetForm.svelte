<script lang="ts">
  // One preset, to change for every request that uses it.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { ApiError } from '../../../lib/api/client';
  import { usedText } from '../../../lib/api/savedParts';
  import { scriptLang } from '../../../lib/api/scriptLangs';
  import type { ApiAuth, ApiKeyVal, ApiSavedPart, ApiSavedPartUses } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import { scriptRuns } from '../../../lib/stores/apiClient/scriptRuns.svelte';
  import { typedScripts } from '../../../lib/stores/apiClient/typedScripts';
  import { toasts } from '../../../lib/toast.svelte';
  import RequestFields from '../RequestFields.svelte';
  import AuthFields from './AuthFields.svelte';
  import ScriptEditor from './ScriptEditor.svelte';
  import { AUTH_TYPES, blankAuth, claimsProblem } from './logins';
  import { KIND_WORD } from './savedActions';

  interface Props { part: ApiSavedPart; onback?: () => void; onclose: () => void; ondone: () => void }
  let { part, onback, onclose, ondone }: Props = $props();
  const uid = $props.id();

  let name = $state(untrack(() => part.name));
  let auth = $state.raw<ApiAuth>(untrack(() => part.data.auth ?? { type: 'none' }));
  let headers = $state.raw<ApiKeyVal[]>(untrack(() => part.data.headers ?? []));
  let code = $state(untrack(() => part.data.code ?? ''));
  let lang = $state(untrack(() => scriptLang(part.data.lang)));
  let busy = $state(false);
  let error = $state('');
  let uses = $state.raw<ApiSavedPartUses | null>(null);
  $effect(() => { const { id } = untrack(() => part); savedParts.uses(id).then((got) => (uses = got), () => {}); });

  const script = (text: string, l: typeof lang): ApiSavedPart['data'] => ({ code: text, ...(l ? { lang: l } : {}) });
  const data = $derived<ApiSavedPart['data']>(part.kind === 'auth' ? { auth } : part.kind === 'headers' ? { headers: headers.filter((h) => h.key.trim()) } : script(code, lang));
  const dirty = $derived(name !== part.name || JSON.stringify(data) !== JSON.stringify(part.kind === 'auth' ? { auth: part.data.auth } : part.kind === 'headers' ? { headers: part.data.headers ?? [] } : script(part.data.code ?? '', scriptLang(part.data.lang))));
  const problem = $derived(
    !name.trim() ? 'Enter a name.'
      : part.kind === 'headers' && !data.headers?.length ? 'Enter at least one header.'
        : part.kind === 'script' && !code.trim() ? 'Write the script first.'
          : auth.type === 'jwt' ? claimsProblem(auth.claims) || (auth.expires_in_minutes > 0 ? '' : 'Enter for how many minutes the token is valid.') : '',
  );
  const usedBy = $derived(uses ? uses.requests.length + uses.hidden : part.used_by);

  async function save(): Promise<void> {
    if (busy || problem) return;
    if (!dirty) return ondone();
    busy = true;
    error = '';
    try {
      const saved = await savedParts.change(part, { name: name.trim(), data });
      toasts.success(`Saved “${saved.name}”`, usedBy ? `${usedText(usedBy).replace('used by ', '')} ${usedBy === 1 ? 'sends' : 'send'} the new version from now on.` : undefined);
      if (lang && typedScripts.has(uid, code)) void scriptRuns.approve(lang, code);
      ondone();
    } catch (e) {
      error = loadErrorText(e);
      if (e instanceof ApiError && e.status === 409) void savedParts.refresh();
    } finally {
      busy = false;
    }
  }

  async function gettoken(signal: AbortSignal): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid) return;
    const { runOAuthTokenFlow } = await import('../oauthFlow');
    const outcome = await runOAuthTokenFlow({ wid, draft: { ...apiClient.draft, auth }, signal, isCurrent: () => !signal.aborted });
    if (outcome.kind !== 'token') return;
    auth = { ...auth, access_token: outcome.access_token, token_type: outcome.token_type, refresh_token: outcome.refresh_token } as ApiAuth;
    toasts.success('Access token received', 'Save the preset to keep it.');
  }
</script>

<Modal title="Edit {KIND_WORD[part.kind]}" width={640} dirty={dirty && !busy} dismissable={!busy} {onclose}>
  <form id="{uid}-form" onsubmit={(e) => { e.preventDefault(); void save(); }}>
    <div class="field"><label for="{uid}-name">Name</label><input id="{uid}-name" class="input" dir="auto" autocomplete="off" bind:value={name} /></div>
    {#if part.kind === 'auth'}
      <div class="field">
        <label for="{uid}-type">Type</label>
        <select id="{uid}-type" class="input" value={auth.type} onchange={(e) => (auth = e.currentTarget.value === part.data.auth?.type ? part.data.auth : blankAuth(e.currentTarget.value as ApiAuth['type']))}>
          {#each AUTH_TYPES.filter((t) => t.id !== 'none') as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
        </select>
      </div>
      {#if part.needs_key}<p class="note"><span class="chip warn">Needs a key</span> Enter it below. It goes to the Keychain and isn’t shown again.</p>{/if}
      {#key auth.type}<AuthFields ids="{uid}-auth" {auth} browserSignIn={false} {gettoken} onchange={(patch) => (auth = { ...auth, ...patch } as ApiAuth)} />{/key}
      {#if part.hosts?.length}<p class="note">Sent to so far: <span class="mono" dir="ltr">{part.hosts.join(', ')}</span>. Otto asks before it goes to another host.</p>{/if}
    {:else if part.kind === 'headers'}
      <RequestFields which="headers" rows={headers} onchange={(rows) => (headers = rows)} />
    {:else}
      <div><ScriptEditor place={uid} label="Language" file="preset" {code} {lang} height={240} onchange={(v) => (code = v)} onlang={(l) => (lang = l)} /></div>
    {/if}
  </form>
  {#if usedBy}
    <details class="uses">
      <summary>{usedText(usedBy)[0].toUpperCase() + usedText(usedBy).slice(1)}. {usedBy === 1 ? 'It sends' : 'They send'} the new version once you save.</summary>
      {#if uses}<ul>{#each uses.requests as r (r.id)}<li>{r.name}</li>{/each}{#if uses.hidden}<li class="dim">{uses.hidden} more you can’t see</li>{/if}</ul>{/if}
    </details>
  {/if}
  {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {#snippet footer()}
    {#if onback}<button type="button" class="btn" disabled={busy} onclick={onback}>Back</button>{:else}<button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>{/if}
    <button type="submit" form="{uid}-form" class="btn primary" disabled={busy || !!problem} title={problem || undefined}>{busy ? 'Saving…' : 'Save'}</button>
  {/snippet}
</Modal>

<style>
  form { display: flex; flex-direction: column; gap: 10px; }
  form .field { margin-block-end: 0; }
  .note, .error { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); overflow-wrap: anywhere; }
  .error { margin-block-start: 10px; color: var(--danger); }
  .uses { margin-block-start: 12px; font-size: var(--fs-s); color: var(--text-dim); }
  .uses summary { padding-block: 4px; cursor: pointer; }
  .uses ul { max-block-size: 160px; overflow-y: auto; margin: 4px 0 0; padding-inline-start: 20px; color: var(--text); }
  .uses .dim { color: var(--text-dim); }
  @media (max-width: 640px), (pointer: coarse) { .field :is(input, select) { min-block-size: 44px; } .uses summary { padding-block: 12px; } }
</style>
