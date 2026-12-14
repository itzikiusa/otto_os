<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { ConnCheck } from '../../lib/stores/connectionList.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { badgeTone } from '../../lib/status';
  import { KIND_LABEL, type ListItem, type RowWord } from './connectionRows';

  let { item, label, status, environment, onopen, check, ontest, pin, pinned }: {
    item: ListItem;
    label: string;
    pinned: boolean;
    pin: { title: string; label: string; action(): void; disabled: boolean };
    status: RowWord | null;
    environment: string;
    onopen: () => void;
    check?: ConnCheck;
    ontest?: () => void;
  } = $props();

  const tone = $derived(badgeTone(status ? status.tone || 'neutral' : 'info'));
</script>

<section class="connection-overview" aria-label="Connection details">
  <header>
    <div class="identity">
      <h2 dir="auto">{label}</h2>
      {#if status?.word || !status}<Badge {tone} dot label={status?.word ?? 'Testing…'} title={status?.tip} />{/if}
    </div>
    <button type="button" class="btn small ghost" class:pinned aria-label="{pinned ? 'Unpin' : 'Pin'} {label}"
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
    {#if item.host}<code dir="ltr">{item.host}</code>{/if}
    {#if environment}<EnvBadge env={item.environment} label={environment} readOnly={item.readOnly} />{/if}
  </div>
  <dl>
    {#if item.database}<div><dt>Database</dt><dd dir="auto">{item.database}</dd></div>{/if}
    {#if status?.latency}<div><dt>Latency</dt><dd><code>{status.latency}</code></dd></div>{/if}
    <div><dt>Last opened</dt><dd>{item.lastOpened ? rel(item.lastOpened) : 'Never'}</dd></div>
    {#if check}
      <div><dt>Last check</dt><dd>{new Date(check.at).toLocaleString()}</dd></div>
      {#if check.latencyMs != null && !status?.latency}<div><dt>Latency</dt><dd>{check.latencyMs} ms</dd></div>{/if}
      {#if !check.ok}<div><dt>Reason</dt><dd>{check.message || 'Test couldn’t complete'}</dd></div>{/if}
    {/if}
  </dl>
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
  header, .identity, .context {
    display: flex;
    align-items: center;
    gap: 6px 8px;
  }
  header { flex-wrap: wrap; align-items: flex-start; }
  .identity { flex: 1 1 160px; }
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
  dt { color: var(--text-dim); }
  dd { margin: 0; overflow-wrap: anywhere; }
</style>
