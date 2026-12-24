<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';

  import { database, type SshTab } from '../../lib/stores/database.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { hostOf } from '../../lib/database/connectionTarget';
  import { KIND_LABEL, type KindWithLabel } from '../../lib/database/kindLabel';
  import type { Connection, BrokerCluster } from '../../lib/api/types';

  let { labels, openConns, sshConn, openCluster, connMenu, clusterMenu, sshMenu, onlibrary }: {
    labels: Map<string, string>;
    openConns: Connection[];
    sshConn: (id: string) => Connection | null;
    openCluster: (cl: BrokerCluster) => void;
    connMenu: (e: MouseEvent, c: Connection) => void;
    clusterMenu: (e: MouseEvent, cl: BrokerCluster) => void;
    sshMenu: (e: MouseEvent, s: SshTab) => void;
    onlibrary: () => void;
  } = $props();

  // A phone gets one complete target and a picker, never fragments of
  // surrounding tabs with their close buttons still live.
  const targets = $derived([
    ...openConns.map(c => ({
      id: c.id, name: labels.get(c.id) ?? c.name, engine: KIND_LABEL[c.kind], env: c.environment, host: hostOf(c),
      active: !database.activePane && c.id === database.selectedConnId,
      select: () => void database.openConnection(c.id), menu: (e: MouseEvent) => connMenu(e, c),
    })),
    ...brokers.openClusters.map(c => ({
      id: c.id, name: labels.get(c.id) ?? c.name, engine: 'Kafka', env: c.environment, host: c.bootstrap_servers,
      active: database.activePane?.kind === 'kafka' && database.activePane.id === c.id, select: () => openCluster(c), menu: (e: MouseEvent) => clusterMenu(e, c),
    })),
    ...database.sshTabs.map(s => {
      const c = sshConn(s.connId);
      return {
        id: s.connId, name: labels.get(s.connId) ?? s.name, engine: KIND_LABEL[s.kind as KindWithLabel] ?? s.kind, env: c?.environment, host: c ? hostOf(c) : '',
        active: database.activePane?.kind === 'ssh' && database.activePane.id === s.connId, select: () => database.focusSsh(s.connId), menu: (e: MouseEvent) => sshMenu(e, s),
      };
    }),
  ]);
  const current = $derived(targets.find(t => t.active));
  let open = $state(false);
  const drafts = $derived(open ? workbenchOpenState.draftIds() : null);
  const engineEnv = (t: typeof targets[number]) => [t.engine, t.env === 'prod' ? 'Production' : t.env].filter(Boolean).join(' · ');
</script>

<div class="target-bar">
  <button class="library" aria-label="All connections" onclick={onlibrary}>Connections</button>
  {#if current}
    <div role="tablist" aria-label="Open connections" class="picker"><!-- ui-guards: allow — single active connection tab opens the full list in a dialog -->
      <button role="tab" aria-selected="true" aria-haspopup="dialog" aria-label="{current.name} · Switch connections" onclick={() => open = true}>
        <span class="target">
          <strong class="ellipsis">{current.name}</strong>
          <span class="meta" class:prod={current.env === 'prod'}>{engineEnv(current)}</span>
        </span>
        <Icon name="chevronDown" size={14} />
      </button>
    </div>
    <button class="more" aria-haspopup="menu" aria-label="More actions for {current.name}" title="More actions for {current.name}" onclick={current.menu}><Icon name="more" size={16} /></button>
  {:else if targets.length}
    <button class="btn small" aria-haspopup="dialog" onclick={() => open = true}>Choose connection</button>
  {/if}
</div>

{#if open && targets.length}
  <Modal title="Open connections" width={440} onclose={() => open = false}>
    <div class="choices">
      {#each targets as t}
        <button class:active={t.active} aria-current={t.active ? 'true' : undefined} onclick={() => { open = false; if (!t.active) t.select(); }}>
          <strong>{t.name}</strong>
          <span class="meta" class:prod={t.env === 'prod'}>{engineEnv(t)}{t.active ? ' · Current' : ''}{drafts?.has(t.id) ? ' · Draft' : ''}</span>
          {#if t.host}<span class="meta">{t.host}</span>{/if}
        </button>
      {/each}
    </div>
  </Modal>
{/if}

<style>
  .target-bar { display: flex; align-items: center; flex: none; border-block-end: 1px solid var(--border); }
  button {
    font: inherit; color: inherit; background: none; border: 0; text-align: start;
    min-height: 44px; min-width: 44px; cursor: pointer;
  }
  button:hover { background: var(--hover); }
  button.active { background: var(--sel-fill); box-shadow: var(--sel-edge); font-weight: 600; }
  .library { padding-inline: var(--sp-2); color: var(--accent-text); font-size: var(--fs-s); }
  .more { display: grid; place-items: center; }
  .picker { flex: 1; min-width: 0; }
  .picker button { display: flex; gap: var(--sp-1); align-items: center; padding-inline: var(--sp-2); width: 100%; }
  .target, .choices button { display: flex; flex-direction: column; overflow-wrap: anywhere; }
  .target { flex: 1; min-width: 0; }
  .meta { font-size: var(--fs-s); color: var(--text-dim); }
  .meta.prod { color: var(--danger); }
  .choices button { width: 100%; padding: var(--sp-2); border-radius: var(--radius-s); }
</style>
