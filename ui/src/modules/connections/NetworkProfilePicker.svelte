<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import type { NetworkProfile } from '../../lib/api/types';
  import NetworkProfiles from './NetworkProfiles.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  let { workspaceId, value = '', onchange, onprofilesaved, editable = false, disabled = false }: {
    workspaceId: string; value?: string; onchange: (id: string) => void; onprofilesaved?: (profile: NetworkProfile) => void; editable?: boolean; disabled?: boolean;
  } = $props();
  let profiles = $state.raw<NetworkProfile[]>([]);
  let loading = $state(false);
  let error = $state('');
  let managing = $state(false);
  let reload = $state(0);
  $effect(() => {
    const scope = workspaceId; void reload;
    let alive = true;
    profiles = []; loading = true; error = ''; managing = false;
    void api.get<NetworkProfile[]>(`/workspaces/${encodeURIComponent(scope)}/network-profiles`).then((rows) => { if (alive) profiles = rows; })
      .catch((e) => { if (alive) error = loadErrorText(e); }).finally(() => { if (alive) loading = false; });
    return () => { alive = false; };
  });
  // Changed on another window or device: re-read quietly (Manage stays open).
  useResourceSync({
    kinds: ['network_profile'],
    workspaceId: () => workspaceId,
    refetch: () => {
      const scope = workspaceId;
      return api.get<NetworkProfile[]>(`/workspaces/${encodeURIComponent(scope)}/network-profiles`)
        .then((rows) => { if (scope === workspaceId) profiles = rows; }).catch(() => {});
    },
  });
  function saved(profile: NetworkProfile) {
    profiles = [...profiles.filter((p) => p.id !== profile.id), profile];
    onprofilesaved?.(profile);
    // Editing or creating a profile in Manage must never retarget the active
    // selection; only clear the selection if the currently selected profile was archived (#59).
    if (profile.archived && value === profile.id) onchange('');
  }
  $effect(() => { if (error) announce(`${error}`, { assertive: true }); });
</script>
<div class="network-picker">
  <label>Network profile<select aria-label="Network profile" value={value} disabled={disabled || loading} onchange={(e) => onchange(e.currentTarget.value)}>
    <option value="">None — direct connection</option>
    {#each profiles.filter((p) => !p.archived) as profile (profile.id)}<option value={profile.id}>{profile.name}</option>{/each}
    {#if value && !profiles.some((p) => p.id === value && !p.archived)}<option value={value} disabled>Selected profile unavailable</option>{/if}
  </select></label>
  {#if editable}<button type="button" aria-expanded={managing} disabled={disabled || loading} onclick={() => managing = !managing}>Manage network profiles</button>{/if}
  {#if error}<LoadState variant="compact" what="network profiles" {error} empty={false} onretry={() => reload++} />{/if}
  {#if managing}{#key workspaceId}<NetworkProfiles {workspaceId} {profiles} onsaved={saved} />{/key}{/if}
</div>
<style>
  .network-picker { display: grid; gap: 6px; min-width: 0; margin-block: 10px; }
  label { display: grid; gap: 4px; font-size: var(--fs-s); }
  select { height: 30px; }
  select, button { min-width: 0; max-width: 100%; padding: 6px; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); }
</style>
