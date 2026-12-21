<script lang="ts">
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { TestConnectionResp, SshTunnelConfig } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import type { ListItem } from './connectionRows';

  let { item }: { item: ListItem } = $props();
  const tunnel = $derived((item.conn?.params.ssh as SshTunnelConfig | undefined) ?? item.cluster?.ssh);
  const params = $derived(item.kind === 'ssh' ? item.conn?.params
    : tunnel && { ...tunnel, port: tunnel.port ?? 22 });
  let stage = $state('ssh');
  const target = $derived(JSON.stringify([ws.currentId, item.id, params, stage]));
  let busy = $state(false);
  let message = $state('');
  let report = $state.raw<TestConnectionResp['inspection']>();
  let revision = $state('');
  const stages = [['dns', 'DNS'], ['transport', 'Transport'], ['identity', 'Host identity'], ['authentication', 'Authentication']] as const;
  async function inspect() {
    if (!params || busy || !auth.isRoot) return;
    revision = target;
    busy = true;
    message = '';
    report = undefined;
    try {
      const result = await api.post<TestConnectionResp>('/connections/unsaved/test?inspect=' + stage, {
        workspace_id: ws.currentId, kind: 'ssh', params,
      });
      if (revision !== target) return;
      report = result.inspection;
      message = report ? result.message : 'SSH inspection is unavailable. Check the daemon version.';
    } catch (error) {
      message = loadErrorText(error);
    } finally { busy = false; }
  }
</script>

{#if params?.host && auth.isRoot}
  <details>
    <summary>Check SSH identity and access</summary>
    <p>Check <code dir="ltr">{String(params.host)}</code> via its configured route.
      {#if stage === 'ssh'}Sign in and run <code>exit</code>. Unknown or changed destination keys stop the check.
      {:else if stage === 'ssh_dns'}Only direct routes use local DNS. A proxy resolves its own destinations.
      {:else}Use an SSH handshake without offering destination credentials. Jump hosts may require authentication.{/if}
    </p>
    <select class="input" aria-label="SSH check" bind:value={stage} disabled={busy}>
      <option value="ssh">Authentication and all checks</option>
      <option value="ssh_dns">DNS</option>
      <option value="ssh_transport">Transport</option>
      <option value="ssh_identity">Host identity</option>
    </select>
    <button type="button" class="btn small" disabled={busy} onclick={inspect}>{busy ? 'Checking…' : 'Inspect SSH'}</button>
    <p role="status">{revision === target ? message : ''}</p>
    {#if revision === target && report}
      {#each report.hops ?? [] as hop, i}
        <p>SSH hop {i + 1} · <code dir="ltr">{hop}</code></p>
      {/each}
      <p>SSH destination · <code dir="ltr">{report.endpoint}</code></p>
      {#each stages as [key, label] (key)}
        <div class:failed={report[key] === 'Failed'}>{label} · {report[key]}</div>
      {/each}
      {#if stage === 'ssh' || stage === 'ssh_identity'}
        <p>Saved in default known_hosts</p>
        {#each report.saved as fingerprint}
          <code dir="ltr">{fingerprint}</code>
        {:else}
          No saved fingerprint found
        {/each}
        <p>Observed</p>
        <code dir="ltr">{report.observed ?? 'Unavailable'}</code>
        {#if report.observed && report.saved.length}
          {#if report.saved.includes(report.observed)}
            <p>The observed key matches a saved fingerprint.</p>
          {:else}
            <p class="failed">The observed key differs. Verify the new fingerprint independently before changing known_hosts.</p>
          {/if}
        {/if}
      {/if}
    {/if}
  </details>
{/if}

<style>
  details { padding-block: var(--sp-4); font-size: var(--fs-s); overflow-wrap: anywhere; border-block-end: 1px solid var(--separator); }
  select { max-inline-size: 100%; inline-size: auto; margin-block-end: var(--sp-2); }
  summary { cursor: pointer; }
  details > code { display: block; }
  code { font-family: var(--font-mono); }
  p { margin-block: var(--sp-3); color: var(--text-dim); }
  .failed { color: var(--danger); }
  @media (max-width: 1024px) { button, select { min-block-size: 44px; } }
</style>
