<script lang="ts" module>
  import type { ApiAuth as Auth } from '../../../lib/api/types';
  // What was typed per type and tab, for a change of mind between types (U11).
  const typedByTab = new Map<string, Partial<Record<Auth['type'], Auth>>>();
</script>

<script lang="ts">
  // The Auth tab: the login of the open request, its own or a preset.
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { GONE, usedText, withLogin } from '../../../lib/api/savedParts';
  import type { ApiAuth } from '../../../lib/api/types';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { savedAccess } from '../../../lib/stores/apiClient/savedAccess.svelte';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import AuthFields from './AuthFields.svelte';
  import PresetKey from './PresetKey.svelte';
  import PresetTags from './PresetTags.svelte';
  import { AUTH_TYPES, blankAuth, loginFilled, typeLabel } from './logins';
  import { copyLogin, saveLogin } from './savedActions';

  const draft = $derived(apiClient.draft);
  const canEdit = $derived(apiClient.home.canEdit);
  const linkId = $derived(draft.saved?.auth);
  const login = $derived(linkId ? savedParts.byId.get(linkId) : undefined);
  const presets = $derived(savedParts.of('auth'));
  const reload = () => void savedParts.refresh();
  $effect(() => { void apiClient.wsId(); untrack(reload); });

  function choose(value: string): void {
    // Preserve typed auth fields per auth type when toggling away and back.
    const open = new Set(apiClient.tabs.map((t) => t.tabId));
    for (const id of [...typedByTab.keys()]) if (!open.has(id)) typedByTab.delete(id);
    const key = draft.tabId ?? 'default', typed = typedByTab.get(key) ?? {};
    typedByTab.set(key, typed);
    if (!linkId) typed[draft.auth.type] = { ...draft.auth };
    if (value.startsWith('preset:')) {
      apiClient.draft = { ...draft, auth: { type: 'none' }, saved: withLogin(draft.saved, value.slice(7)) };
      return;
    }
    const type = value as ApiAuth['type'], kept = typed[type];
    apiClient.draft = { ...draft, auth: kept ? { ...kept } : blankAuth(type), saved: withLogin(draft.saved, null) };
  }
  function setAuth(patch: Partial<ApiAuth>): void {
    apiClient.draft = { ...draft, auth: { ...draft.auth, ...patch } as ApiAuth };
  }

  async function gettoken(signal: AbortSignal): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid) return;
    // The flow saves the open draft: leave it alone when the tab changed meanwhile.
    const owner = draft, isCurrent = () => apiClient.wsId() === wid && apiClient.draft.tabId === owner.tabId;
    const { runOAuthTokenFlow } = await import('../oauthFlow');
    if (signal.aborted || !isCurrent()) return;
    const outcome = await runOAuthTokenFlow({ wid, draft: owner, signal, isCurrent });
    if (outcome.kind === 'signed_in') {
      toasts.success('Signed in', 'The access token is stored in the Keychain.');
    } else if (outcome.kind === 'token') {
      setAuth({ access_token: outcome.access_token, token_type: outcome.token_type, refresh_token: outcome.refresh_token });
      toasts.success('Access token received', `${outcome.token_type} · expires in ${outcome.expires_in ?? '?'} s`);
    }
  }
</script>

{#snippet types()}{#each AUTH_TYPES as t (t.id)}<option value={t.id}>{t.label}</option>{/each}{/snippet}

<div class="auth">
  <label class="type">
    <span>Type</span>
    <select class="input" value={linkId ? `preset:${linkId}` : draft.auth.type} aria-label="Auth type" onchange={(e) => choose(e.currentTarget.value)}>
      {#if presets.length || linkId}
        <optgroup label="Presets">
          {#if linkId && !login}<option value="preset:{linkId}">{savedParts.loaded ? 'A preset that no longer exists' : 'A preset'}</option>{/if}
          {#each presets as p (p.id)}<option value="preset:{p.id}">{p.name}</option>{/each}
        </optgroup>
        <optgroup label="Only for this request">{@render types()}</optgroup>
      {:else}{@render types()}{/if}
    </select>
  </label>
  {#if linkId}
    <LoadState what="the presets" variant="compact" rows={1} loading={savedParts.loading && !savedParts.loaded} error={savedParts.loaded ? null : savedParts.error} onretry={reload}>
      {#if login}
        <div class="used" data-testid="used-login">
          <div class="what">
            <div class="name"><Icon name="key" size={14} /><span>{login.name}</span><PresetTags part={login} /></div>
            <p>{typeLabel(login.data.auth ?? { type: 'none' })}{login.used_by ? ` · ${usedText(login.used_by)}` : ''}</p>
          </div>
          {#if canEdit}<button type="button" class="btn small" onclick={() => savedAccess.open('auth', login)}>Edit</button>{/if}
          <button type="button" class="btn small" title="The request gets its own version; later changes to the preset don’t reach it" onclick={() => copyLogin(login)}>Make a copy</button>
          {#if login.needs_key && canEdit}{#key login.id}<PresetKey part={login} />{/key}{/if}
        </div>
      {:else if savedParts.loaded}
        <p class="problem">{GONE.auth}</p>
      {/if}
    </LoadState>
  {:else}
    <p class="help">{AUTH_TYPES.find((t) => t.id === draft.auth.type)?.help}</p>
    {#key draft.tabId}<AuthFields auth={draft.auth} onchange={setAuth} {gettoken} />{/key}
    {#if canEdit && loginFilled(draft.auth)}
      <button type="button" class="btn small ghost save" title="Use this login in other requests too" onclick={() => void saveLogin()}><Icon name="layers" size={12} />Save as preset…</button>
    {/if}
    {#if savedParts.error && !savedParts.loaded}<LoadState what="the presets" variant="compact" loading={false} error={savedParts.error} onretry={reload} />{/if}
  {/if}
</div>

<style>
  .auth { display: flex; flex-direction: column; gap: 8px; }
  .type { display: inline-flex; align-items: center; gap: 8px; min-inline-size: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .type select { min-inline-size: 0; max-inline-size: 320px; text-overflow: ellipsis; }
  .help, .problem, .what p { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .problem { color: var(--danger); }
  .used { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); }
  .what { flex: 1 1 200px; min-inline-size: 0; }
  .name { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; font-size: var(--fs-m); font-weight: 500; overflow-wrap: anywhere; }
  .name > :global(svg) { flex: none; color: var(--text-dim); }
  .save { align-self: flex-start; }
  @media (max-width: 640px), (pointer: coarse) { .type select, .used > button, .save { min-block-size: 44px; } }
</style>
