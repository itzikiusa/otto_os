<script lang="ts">
  import { auth } from '../../lib/stores/auth.svelte';
  import LocalPortCheck from './LocalPortCheck.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { tick } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api } from '../../lib/api/client';
  import type { Connection, NetworkEndpoint, NetworkProfile, NetworkProfileInput } from '../../lib/api/types';
  let { workspaceId, profiles, onsaved }: { workspaceId: string; profiles: NetworkProfile[]; onsaved: (profile: NetworkProfile) => void } = $props();
  let connections = $state.raw<Connection[]>([]);
  let error = $state('');
  let connectionsLoading = $state(true);
  let connectionsError = $state<string | null>(null);
  let attempt = $state(0);
  let busy = $state(false);
  let editing = $state.raw<NetworkProfile | null>(null);
  let name = $state('');
  let sshId = $state('');
  let nextEpId = 1;
  let endpoints = $state<NetworkEndpoint[]>([emptyEndpoint()]);
  let endpointIds = $state<number[]>([nextEpId++]);
  let archived = $state(false);
  let endpointNames = $state<HTMLInputElement[]>([]);
  async function addEndpoint() {
    if (busy || endpoints.length >= 8) return;
    endpoints = [...endpoints, emptyEndpoint()];
    endpointIds = [...endpointIds, nextEpId++];
    await tick();
    endpointNames[endpoints.length - 1]?.focus();
  }
  async function removeEndpoint(index: number) {
    if (busy || endpoints.length === 1) return;
    endpoints = endpoints.filter((_, i) => i !== index);
    endpointIds = endpointIds.filter((_, i) => i !== index);
    await tick();
    endpointNames[Math.min(index, endpoints.length - 1)]?.focus();
  }
  let alive = true;
  $effect(() => () => { alive = false; });
  function emptyEndpoint(): NetworkEndpoint { return { name: '', remote_host: '', remote_port: 5432, host_env: '', port_env: '' }; }
  $effect(() => {
    const scope = workspaceId;
    void attempt;
    let current = true;
    connections = [];
    connectionsLoading = true;
    connectionsError = null;
    void api.get<Connection[]>(`/workspaces/${encodeURIComponent(scope)}/connections`).then((rows) => {
      if (current) connections = rows.filter((c) => c.kind === 'ssh');
    }).catch((e) => { if (current) connectionsError = loadErrorText(e); })
      .finally(() => { if (current) connectionsLoading = false; });
    return () => { current = false; };
  });
  let baseline = $state('');
  function snapshotForm(): string {
    return JSON.stringify({
      name: name.trim(),
      sshId,
      archived,
      endpoints: endpoints.map((e) => ({
        name: e.name.trim(),
        remote_host: e.remote_host.trim(),
        remote_port: Number(e.remote_port),
        local_port: e.local_port ?? null,
        host_env: e.host_env?.trim() || '',
        port_env: e.port_env?.trim() || '',
      })),
    });
  }
  const isDirty = $derived(baseline !== '' && snapshotForm() !== baseline);
  $effect(() => {
    if (baseline === '') baseline = snapshotForm();
  });
  function applyEdit(profile: NetworkProfile | null) {
    editing = profile; name = profile?.name ?? ''; sshId = profile?.ssh_connection_id ?? '';
    endpoints = profile?.endpoints.map((e) => ({...e})) ?? [emptyEndpoint()];
    endpointIds = endpoints.map(() => nextEpId++);
    archived = profile?.archived ?? false; error = '';
    baseline = snapshotForm();
  }
  async function edit(profile: NetworkProfile | null) {
    if (busy) return;
    if (isDirty) {
      const ok = await confirmer.ask('Discard unsaved edits to this network profile?', {
        title: 'Discard unsaved changes?',
        confirmLabel: 'Discard',
        danger: true,
      });
      if (!ok || !alive || busy) return;
    }
    applyEdit(profile);
  }
  async function reloadSaved() {
    const target = editing;
    if (!target || busy) return;
    if (isDirty) {
      const ok = await confirmer.ask('Reload the saved profile and discard your unsaved edits?', {
        title: 'Discard unsaved changes?',
        confirmLabel: 'Reload',
        danger: true,
      });
      if (!ok || !alive || busy || editing?.id !== target.id) return;
    }
    busy = true; error = '';
    try {
      const profile = await api.get<NetworkProfile>(`/network-profiles/${encodeURIComponent(target.id)}`);
      if (alive && editing?.id === target.id) applyEdit(profile);
    } catch (e) { if (alive && editing?.id === target.id) error = `Couldn’t reload the saved profile. ${loadErrorText(e)}`; }
    finally { if (alive) busy = false; }
  }
  const fixedPorts = $derived(endpoints.flatMap(e => e.local_port == null ? [] : [e.local_port]));
  const portConflict = $derived(new Set(fixedPorts).size !== fixedPorts.length);
  const invalidPort = $derived(fixedPorts.some(p => !Number.isInteger(p) || p < 1024 || p > 65535));
  const invalidEndpoints = $derived(portConflict || invalidPort || endpoints.some((e) => !e.name.trim() || !e.remote_host.trim() || !Number.isInteger(e.remote_port) || e.remote_port < 1 || e.remote_port > 65535));
  async function save() {
    if (busy || invalidEndpoints || !name.trim() || !sshId) return;
    const targetEditing = editing;
    const targetWs = workspaceId;
    busy = true; error = '';
    const payload: NetworkProfileInput = { name: name.trim(), ssh_connection_id: sshId, archived,
      endpoints: endpoints.map((e) => ({...e, name: e.name.trim(), remote_host: e.remote_host.trim(), remote_port: Number(e.remote_port), host_env: e.host_env?.trim() || null, port_env: e.port_env?.trim() || null})) };
    try {
      const saved = targetEditing
        ? await api.put<NetworkProfile>(`/network-profiles/${encodeURIComponent(targetEditing.id)}`, {...payload, version: targetEditing.version})
        : await api.post<NetworkProfile>(`/workspaces/${encodeURIComponent(targetWs)}/network-profiles`, payload);
      if (alive && workspaceId === targetWs && editing?.id === targetEditing?.id) { applyEdit(saved); onsaved(saved); }
    } catch (e) { if (alive) error = loadErrorText(e); }
    finally { if (alive) busy = false; }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (error) announce(error, { assertive: true }); });
</script>
<div class="manager">
  <p>Forward explicit TCP endpoints through an existing SSH connection. Programs must use the localhost addresses or mapped environment variables.</p>
  <div class="profiles">
    {#each profiles as profile (profile.id)}<button class="btn small" type="button" disabled={busy} onclick={() => void edit(profile)} aria-pressed={editing?.id === profile.id} aria-label={`Edit ${profile.name}`}>{profile.name}{profile.archived ? ' (archived)' : ''}</button>{/each}
    <button class="btn small" type="button" disabled={busy} onclick={() => void edit(null)}>New network profile</button>
  </div>
  <label>Network profile name<input dir="auto" aria-label="Network profile name" bind:value={name} disabled={busy} maxlength="120" /></label>
  <label>SSH connection<select aria-label="SSH connection" bind:value={sshId} disabled={busy || connectionsLoading || !!connectionsError}>
    <option value="">Choose SSH connection</option>
    {#each connections as connection (connection.id)}<option value={connection.id}>{connection.name}</option>{/each}
  </select></label>
  <LoadState what="SSH connections" loading={connectionsLoading} error={connectionsError} empty={connections.length === 0} variant="compact" onretry={() => attempt++} />
  {#if !connectionsLoading && !connectionsError && !connections.length}<p>Create an SSH connection in Connections before saving a network profile.</p>{/if}
  {#each endpoints as endpoint, i (endpointIds[i])}
    <fieldset disabled={busy}><legend>Endpoint {i + 1}</legend>
      <div class="endpoint-fields">
      <label>Name<input dir="ltr" aria-label={`Endpoint ${i + 1} name`} bind:this={endpointNames[i]} bind:value={endpoint.name} placeholder="DB" /></label>
      <label>Remote host<input dir="ltr" aria-label={`Endpoint ${i + 1} remote host`} bind:value={endpoint.remote_host} placeholder="db.internal" /></label>
      <label>Remote port<input aria-label={`Endpoint ${i + 1} remote port`} type="number" min="1" max="65535" bind:value={endpoint.remote_port} /></label>
      {#if auth.isRoot}
        <label>Local port (optional)<input aria-label={`Endpoint ${i + 1} local port`} type="number" min="1024" max="65535" placeholder="Temporary" bind:value={endpoint.local_port} /></label>
      {/if}
      <label>Host environment (optional)<input dir="ltr" aria-label={`Endpoint ${i + 1} host environment`} bind:value={endpoint.host_env} placeholder="PGHOST or APP_HOST" /></label>
      <label>Port environment (optional)<input dir="ltr" aria-label={`Endpoint ${i + 1} port environment`} bind:value={endpoint.port_env} placeholder="PGPORT or APP_PORT" /></label>
      </div>
      {#if auth.isRoot && endpoint.local_port != null}
        <LocalPortCheck {workspaceId} port={endpoint.local_port} temporary={() => endpoint.local_port = undefined} />
      {/if}
      <button class="btn small remove-endpoint" type="button" disabled={endpoints.length === 1} title={endpoints.length === 1 ? 'A profile needs at least one endpoint' : undefined} onclick={() => void removeEndpoint(i)}>Remove endpoint {i + 1}</button>
    </fieldset>
  {/each}
  <button class="btn small" type="button" disabled={busy || endpoints.length >= 8} title={endpoints.length >= 8 ? 'Up to 8 endpoints per profile' : undefined} onclick={() => void addEndpoint()}>Add endpoint</button>
  {#if portConflict}<p class="error">Two endpoints request the same local port. Give each a different port or leave it blank.</p>{/if}
  {#if invalidPort}<p class="error">Choose a whole number from 1024 through 65535.</p>{/if}
  <p>Blank local ports get a temporary loopback address on each launch. The SSH host resolves remote names.</p>
  <p>Otto also sets OTTO_TUNNEL_&lt;NAME&gt;_HOST and _PORT. TLS server names and topology discovery may need application configuration.</p>
  {#if editing}<label class="archive"><input type="checkbox" bind:checked={archived} disabled={busy} />Archived (unavailable for new launches)</label>{/if}
  {#if error}<p class="error">{error}</p>{/if}
  <div class="profiles"><button class="btn small primary" type="button" disabled={busy || connectionsLoading || !!connectionsError || !name.trim() || !sshId || invalidEndpoints} onclick={save}>{busy ? 'Saving…' : 'Save network profile'}</button>
  {#if editing}<button class="btn small" type="button" disabled={busy} onclick={() => void reloadSaved()}>Refresh saved profile</button>{/if}
  <button class="btn small" type="button" disabled={busy} onclick={() => void edit(null)}>Cancel edits</button></div>
</div>
<style>
  /* The containing sheet/panel owns scrolling: nesting a 60vh viewport here
     hid the save action and trapped touch scrolling inside the form. */
  .manager { display: grid; gap: 12px; min-width: 0; padding: 12px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  label { display: grid; gap: 4px; font-size: var(--fs-s); min-width: 0; }
  fieldset { display: grid; gap: 8px; min-width: 0; margin: 0; padding: 12px; border: 1px solid var(--border); border-radius: var(--radius-s); }
  legend { padding-inline: 4px; font-size: var(--fs-s); font-weight: 600; }
  .endpoint-fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(160px, 100%), 1fr)); gap: 8px 12px; min-width: 0; }
  input, select { min-width: 0; width: 100%; box-sizing: border-box; padding: 6px 8px; color: var(--text); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-s); }
  .profiles { display: flex; flex-wrap: wrap; gap: 8px; }
  .profiles button { max-width: 100%; white-space: normal; overflow-wrap: anywhere; }
  .remove-endpoint { justify-self: start; }
  .archive { display: flex; align-items: center; }
  .archive input { width: auto; }
  p { font-size: var(--fs-s); color: var(--text-dim); margin: 0; overflow-wrap: anywhere; }
  .error { color: var(--danger); }
  @media (max-width: 640px) {
    input, select, button { min-height: 36px; }
  }
</style>
