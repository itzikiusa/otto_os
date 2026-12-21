<script lang="ts">
  import { duplicatePeers } from './connectionPeers';
  import SshInspection from './SshInspection.svelte';
  import { describeRoutes } from './connectionRoutes';
  import { formatDateTime } from '../../lib/intlCache';
  import { onMount } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { ConnCheck } from '../../lib/stores/connectionList.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { badgeTone } from '../../lib/status';
  import { KIND_LABEL, type ListItem, type RowWord } from './connectionRows';

  let { item, items = [], onpeer, label, identity, status, environment, onopen, check, ontest, pin, pinned, folder, onedit, oncopy, onreveal }: {
    item: ListItem;
    items?: ListItem[];
    onpeer?: (item: ListItem) => void;
    label: string;
    identity?: string;
    pinned: boolean;
    pin: { title: string; label: string; action(): void; disabled: boolean };
    status: RowWord | null;
    environment: string;
    onopen: () => void;
    check?: ConnCheck;
    folder: string;
    onedit?: () => void;
    oncopy: () => void;
    onreveal: () => void;
    ontest?: () => void;
  } = $props();

  let first = $state<HTMLButtonElement>();
  onMount(() => {
    if (first?.closest('[role=dialog]')?.contains(document.activeElement)) first.focus({ preventScroll: true });
  });
  const peers = $derived(duplicatePeers(item, items));
  const tone = $derived(badgeTone(status ? status.tone || 'neutral' : 'info'));
</script>

<section class="connection-overview" aria-label="Connection details">
  <header>
    <div class="identity">
      <h2 dir="auto">{label}</h2>
      {#if status?.word || !status}<Badge {tone} dot label={status?.word ?? 'Testing…'} title={status?.tip} />{/if}
    </div>
    <button type="button" bind:this={first} data-autofocus class="btn small ghost" class:pinned aria-label="{pinned ? 'Unpin' : 'Pin'} {label}"
      title="{pin.label} · {pin.title}" disabled={pin.disabled} onclick={pin.action}>
      <Icon name="pin" size={14} />{pinned ? 'Unpin' : 'Pin'}
    </button>
    {#if ontest}
      <button class="btn small ghost" onclick={ontest} disabled={!status} aria-label="Test {label}">
        {!status ? 'Testing…' : check && !check.ok ? 'Test again' : 'Test'}
      </button>
    {/if}
    <button class="btn small" onclick={onopen} aria-label="Open {label} in workbench"><Icon name="external" size={13} /> Open</button>
  </header>
  <div class="context">
    <span>{KIND_LABEL[item.kind]}</span>

    {#if environment}<EnvBadge env={item.environment} label={environment} readOnly={item.readOnly} />{/if}
  </div>
  <dl>
    {#if identity && identity !== label}<div><dt>Profile ID</dt><dd><code>{item.id}</code></dd></div>{/if}
    {#if status?.reason && !status.historical && check?.message !== status.tip && (!check?.message || !status.tip.startsWith(check.message))}<div><dt>Session</dt><dd>{status.tip}</dd></div>{/if}
    {#if item.destination}<div><dt>Destination</dt><dd><code dir="ltr">{item.destination}</code></dd></div>{/if}
    {#if item.addresses && item.addresses.length > 1}
      <div><dt>All brokers</dt><dd><code dir="ltr">{item.addresses.join(', ')}</code></dd></div>
    {/if}
    {#if item.conn && item.kind !== 'ssh' && item.kind !== 'custom' && item.via}
      {@const routes = describeRoutes(item.conn.params)}
      {#each [{label:'DB Explorer', hops:routes.explorer}, {label:'Terminal', hops:routes.terminal}] as {label, hops}}
        <div><dt>{label}</dt><dd><code dir="ltr">{hops.length ? [...hops, item.destination].join(' → ') : 'Direct'}</code><br />Destination DNS · {hops.length ? 'Final SSH host' : 'This Mac'}</dd></div>
      {/each}
    {:else if item.via}
      <div><dt>Via SSH</dt><dd><code dir="ltr">{item.via}</code><br />Destination DNS · Final SSH host</dd></div>
    {/if}
    {#if folder}<div><dt>Folder</dt><dd dir="auto">{folder}</dd></div>{/if}
    {#if item.database}<div><dt>Database</dt><dd dir="auto">{item.database}</dd></div>{/if}
    {#if status?.latency}<div><dt>Latency</dt><dd><code>{status.latency}</code></dd></div>{/if}
    <div><dt>Last opened</dt><dd>{item.lastOpened ? rel(item.lastOpened) : 'Never'}</dd></div>
    {#if check}
      <div><dt>Last check</dt><dd>{formatDateTime(check.at)}</dd></div>
      {#if check.latencyMs != null && !status?.latency}<div><dt>Latency</dt><dd>{check.latencyMs} ms</dd></div>{/if}
      {#if !check.ok}<div><dt>Reason</dt><dd>{check.message || 'Test couldn’t complete'}</dd></div>{/if}
    {/if}
    {#if peers.length}
      <div><dt>Possible duplicates</dt><dd>
        {#each peers as peer (peer.id)}
          <button type="button" class="btn small ghost peer" onclick={() => onpeer?.(peer)}>{peer.name} · #{peer.id.slice(-6)}</button>
        {/each}
      </dd></div>
    {/if}
  </dl>
  <SshInspection {item} />
  <footer>
    {#if onedit}<button class="btn small" onclick={onedit}><Icon name="edit" size={14} />Edit</button>{/if}
    {#if item.destination}<button class="btn small ghost" onclick={oncopy}>Copy destination</button>{/if}
    {#if folder}<button class="btn small ghost" onclick={onreveal}>Show in folder</button>{/if}
  </footer>
</section>

<style>
  .connection-overview {
    align-self: start;
    position: sticky;
    inset-block-start: 0;
    inline-size: 100%;
    max-inline-size: 100%;
    min-inline-size: 0;
    overflow-x: hidden;
    padding: 16px 24px;
  }
  footer { display: flex; gap: var(--sp-3); flex-wrap: wrap; margin-block-start: var(--sp-4); }
  @media (max-width: 1024px) { button { min-block-size: 44px; } }
  header, .identity, .context {
    display: flex;
    align-items: center;
    gap: 6px 8px;
  }
  header { flex-wrap: wrap; align-items: flex-start; }
  .identity { flex: 1 1 100%; }
  @media (max-width: 640px) { .connection-overview { padding: 0; } }
  .identity, .context { min-inline-size: 0; flex-wrap: wrap; }
  h2 {
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
    font-size: var(--fs-xl);
    line-height: 1.3;
    font-weight: 600;
  }
  .context {
    padding-block: 6px 12px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  header :global(.btn) { flex: none; }
  .pinned { color: var(--accent-text); }
  @media (pointer: coarse) { header :global(.btn) { min-block-size: 44px; } }
  code {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
  dl {
    margin: 0;
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  dl div {
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr);
    gap: 12px;
    padding-block: 8px;
    border-block-end: 1px solid var(--separator);
  }
  .peer { white-space: normal; overflow-wrap: anywhere; max-inline-size: 100%; }
  dt { color: var(--text-dim); }
  dd { margin: 0; overflow-wrap: anywhere; }
</style>
