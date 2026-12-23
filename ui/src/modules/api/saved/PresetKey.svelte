<script lang="ts">
  // The one field a person fills in for a login preset that was made without
  // its key, by an agent for example. It goes to the Keychain.
  import { keyMember } from '../../../lib/api/savedParts';
  import type { ApiAuth, ApiSavedPart } from '../../../lib/api/types';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';

  let { part }: { part: ApiSavedPart } = $props();
  const uid = $props.id();
  let value = $state('');
  let saving = $state(false);
  const auth = $derived(part.data.auth ?? ({ type: 'none' } as ApiAuth));
  const label = $derived(({ bearer: 'Token', basic: 'Password', oauth2: 'Client secret' } as Record<string, string>)[auth.type] ?? 'Key');
  const pem = $derived(auth.type === 'jwt' && !auth.algorithm.startsWith('HS'));

  async function save(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const member = keyMember(auth);
    if (!member || !value.trim() || saving) return;
    saving = true;
    try {
      await savedParts.change(part, { data: { auth: { ...auth, [member]: value } as ApiAuth } });
      value = '';
      toasts.success('Key saved', `“${part.name}” is ready to use.`);
    } catch (err) {
      toastError('Couldn’t save the key', err);
    } finally {
      saving = false;
    }
  }
</script>

<form onsubmit={save}>
  <label for="{uid}-key">{label}</label>
  {#if pem}
    <textarea dir="ltr" id="{uid}-key" class="input mono" rows="4" spellcheck="false" autocomplete="off" placeholder="-----BEGIN PRIVATE KEY-----" bind:value></textarea>
  {:else}
    <input dir="ltr" id="{uid}-key" class="input mono" type="password" autocomplete="off" bind:value />
  {/if}
  <button class="btn small" disabled={saving || !value.trim()}>{saving ? 'Saving…' : 'Save key'}</button>
  <p>Kept in the macOS Keychain for every request that uses this preset. It isn’t shown again.</p>
</form>

<style>
  form { flex: 1 1 100%; display: flex; align-items: center; flex-wrap: wrap; gap: 8px; padding-block-start: 8px; border-block-start: 1px solid var(--separator); }
  label { font-size: var(--fs-s); color: var(--text-dim); }
  input, textarea { flex: 1 1 200px; min-inline-size: 0; }
  textarea { font-size: var(--fs-s); resize: vertical; }
  p { flex: 1 1 100%; margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  @media (max-width: 640px), (pointer: coarse) { input, button { min-block-size: 44px; } }
</style>
