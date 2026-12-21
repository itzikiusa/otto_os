<script lang="ts">
  import { untrack, onDestroy } from 'svelte';
  import type { Connection, SshTunnelConfig } from '../../lib/api/types';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import type { ListItem } from './connectionRows';
  import { environmentLabel } from './connectionEndpoints';
  import { loadErrorText } from '../../lib/loadError';
  import { sameBastion, linkedRequests, warmApiTunnel } from './routeImpact';

  let { profile, items, onclose, check }: {
    profile: Connection; items: ListItem[]; onclose: () => void;
    check: (item: ListItem) => Promise<void>;
  } = $props();

  const revision = untrack(() => connectionList.captureRevision(profile));
  const current = $derived(revision());
  const targets = untrack(() => items.filter(i => i.kind !== 'ssh' && i.kind !== 'custom' &&
    sameBastion(profile, i.cluster?.ssh ?? i.conn?.params.ssh as SshTunnelConfig)));
  let stopped = false;
  let busy = $state(false);
  let results = $state.raw<Record<string, string>>({});
  let links = $state('Checking saved request references…');
  let hasLinks = $state(false);
  let checkingLinks = $state(true);
  let apiResult = $state('');
  onDestroy(() => { stopped = true; });

  $effect(() => {
    const scope = ws.currentId;
    if (!scope) return;
    const controller = new AbortController();
    void linkedRequests(scope, profile.id, controller.signal).then(names => {
      if (controller.signal.aborted) return;
      hasLinks = names.length > 0;
      links = hasLinks ? 'API tunnel across visible workspaces · ' + names.join(', ') : 'No linked API requests across visible workspaces.';
    }).catch(() => { if (!controller.signal.aborted) links = 'Couldn’t check linked API requests.'; })
      .finally(() => { if (!controller.signal.aborted) checkingLinks = false; });
    return () => controller.abort();
  });
  async function run() {
    if (!current || busy || checkingLinks) return;
    busy = true;
    results = {};
    try {
      if (hasLinks && ws.currentId) {
        apiResult = 'Checking the shared API tunnel…';
        try {
          apiResult = await warmApiTunnel(ws.currentId, profile);
        } catch (error) {
          apiResult = loadErrorText(error);
        }
      }
      // Serial by design so the first successful forward warms the shared
      // SSH master before any other client attempts to lease it.
      for (const item of targets) {
        if (stopped || !revision()) return;
        const before = connectionList.checks[item.id];
        results = { ...results, [item.id]: 'Testing…' };
        await check(item);
        if (stopped || !revision()) return;
        const after = connectionList.checks[item.id];
        results = { ...results, [item.id]: !after || before === after ? 'Skipped · profile changed or busy'
          : after.ok ? 'Reachable' : after.message || 'Check failed' };
      }
    } finally { busy = false; }
  }
</script>
<Modal title="Recheck routes through {profile.name}" {onclose} width={560}>
  <p>Only matching SSH hosts, ports, users, keys and jump chains are included. Reopen the shared API tunnel for linked requests and test database and Kafka routes without replaying requests, queries or messages.</p>
  <p>{links}</p>
  <p role="status">{current ? apiResult : ''}</p>
  {#if !current}
    <p>The SSH profile changed. Reopen the route list.</p>
  {:else}
    {#each targets as item (item.id)}
      <div class="target">
        <strong>{item.name}</strong> · {environmentLabel(item)} · <code dir="ltr">{item.destination}</code>
        <div>{results[item.id] ?? 'Waiting'}</div>
      </div>
    {:else}<p>No matching databases or Kafka clusters.</p>{/each}
  {/if}
  <span role="status" class="sr-only">{busy ? 'Checking routes' : Object.keys(results).length ? 'Checks finished' : ''}</span>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>{busy ? 'Stop after this check' : 'Close'}</button>
    <button class="btn primary" disabled={!current || busy || checkingLinks || (!targets.length && !hasLinks)} onclick={run}>Test routes</button>
  {/snippet}
</Modal>
<style>
  .target { padding-block: var(--sp-3); border-block-start: 1px solid var(--separator); }
  p, .target { font-size: var(--fs-s); overflow-wrap: anywhere; }
  .target div { margin-block-start: var(--sp-1); color: var(--text-dim); }
</style>
