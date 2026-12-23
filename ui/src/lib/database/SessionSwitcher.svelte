<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { connectionRoute } from './connectionTarget';
  import Icon from '../components/Icon.svelte';
  import Badge from '../components/Badge.svelte';
  import EnvBadge from '../components/EnvBadge.svelte';
  import { KIND_LABEL, type KindWithLabel } from './kindLabel';
  import { engineGlyph } from './engineGlyph';
  import { rowMenu } from '../rowMenu';
  import { ctxMenu } from '../contextmenu.svelte';
  import type { Id } from '../api/types';
  import type { WorkbenchTabKind } from './workbenchTabs';

  export interface OpenSessionItem {
    kind: WorkbenchTabKind;
    id: Id;
    name: string;
    engineKind: string;
    status: 'connected' | 'connecting' | 'error' | 'idle' | 'ended';
    statusTitle?: string;
    env?: string;
    current?: boolean;
    draft?: boolean;
  }

  import { connectionList } from '../stores/connectionList.svelte';
  import { brokers } from '../stores/brokers.svelte';
  import { workbenchOpenState } from '../stores/workbenchOpenState.svelte';
  import { orderedWorkbenchTabs, workbenchTabCloseMenuItems, type WorkbenchTabRef } from './workbenchTabs';
  import { router } from '../router.svelte';

  let { labels, selectRow, activate }: { activate?: (id: string) => void; labels: Map<string, string>; selectRow: (id: string) => void } = $props();
  const connById = $derived(new Map(connectionList.rows.map((c) => [c.id, c])));

  const sessions = $derived.by((): OpenSessionItem[] => {
    const out: OpenSessionItem[] = [];
    const currentId = workbenchOpenState.focusedId();
    const drafts = workbenchOpenState.draftIds();
    for (const id of workbenchOpenState.openConnIds) {
      const c = connById.get(id);
      if (!c) continue;
      const st = workbenchOpenState.connStatus.get(id);
      const status = st?.phase === 'ready' ? 'connected' : st?.phase === 'connecting' ? 'connecting' : st?.phase === 'error' ? 'error' : 'idle';
      const statusTitle = st?.phase === 'error' ? (st.error || 'Can’t connect') : st?.phase === 'ready' ? 'Connected' : st?.phase === 'connecting' ? 'Connecting…' : 'Open tab';
      out.push({ kind: 'db', id: c.id, current: currentId === c.id, draft: drafts.has(c.id), name: labels.get(c.id) ?? c.name, engineKind: c.kind, status, statusTitle, env: c.environment });
    }
    for (const cl of brokers.openClusters) {
      const chk = connectionList.checks[cl.id];
      const status = chk ? (chk.ok ? 'connected' : 'error') : 'idle';
      const statusTitle = chk
        ? (chk.ok ? 'Connected' : (chk.message || 'Can’t connect'))
        : 'Open tab';
      out.push({ kind: 'kafka', id: cl.id, current: currentId === cl.id, name: labels.get(cl.id) ?? cl.name, engineKind: 'kafka', status, statusTitle, env: cl.environment });
    }
    for (const t of workbenchOpenState.sshTabs) {
      const ended = workbenchOpenState.sshStatus(t.sessionId) === 'exited';
      const sc = connById.get(t.connId);
      out.push({ kind: 'ssh', id: t.connId, current: currentId === t.connId, name: labels.get(t.connId) ?? t.name, engineKind: t.kind, status: ended ? 'ended' : 'connected', statusTitle: ended ? 'Session ended' : 'Connected', env: sc?.environment });
    }
    return out;
  });

  async function closeDbHome(id: string): Promise<void> {
    if (!workbenchOpenState.dbStoreLoaded) {
      workbenchOpenState.removePersistedDbId(id);
      return;
    }
    const { closeDbWithGuard } = await import('./conn-close');
    await closeDbWithGuard(id);
  }

  async function closeKafkaHome(id: string): Promise<void> {
    brokers.close(id);
    if (!workbenchOpenState.dbStoreLoaded) return;
    const { database } = await import('../stores/database.svelte');
    if (database.activePane?.kind === 'kafka' && database.activePane.id === id) {
      database.activePane = brokers.selectedId ? { kind: 'kafka', id: brokers.selectedId } : null;
    }
  }

  async function closeSshHome(id: string): Promise<void> {
    const { sshTabs } = await import('../stores/sshTabs.svelte');
    await sshTabs.close(id);
  }

  function onopen(s: OpenSessionItem): void {
    selectRow(s.id);
    if (activate) { activate(s.id); return; }
    connectionList.stampOpened(s.id);
    if (s.kind === 'kafka') brokers.select(s.id);
    if (workbenchOpenState.dbStoreLoaded && (s.kind === 'kafka' || s.kind === 'ssh')) {
      void import('../stores/database.svelte').then(({ database }) => {
        if (s.kind === 'kafka') database.focusKafka(s.id);
        else database.focusSsh(s.id);
      });
    }
    router.go(`database/${s.id}`);
  }

  function onclose(s: OpenSessionItem): void {
    if (s.kind === 'db') void closeDbHome(s.id);
    else if (s.kind === 'kafka') void closeKafkaHome(s.id);
    else void closeSshHome(s.id);
  }

  function onmenu(e: MouseEvent, s: OpenSessionItem): void {
    const all = orderedWorkbenchTabs(
      sessions.filter((x) => x.kind === 'db').map((x) => x.id),
      sessions.filter((x) => x.kind === 'kafka').map((x) => x.id),
      sessions.filter((x) => x.kind === 'ssh').map((x) => x.id),
    );
    const target: WorkbenchTabRef = { kind: s.kind, id: s.id };
    ctxMenu.show(e, [
      { label: s.name, disabled: true },
      { label: 'Open', icon: engineGlyph(s.engineKind), action: () => onopen(s) },
      { separator: true },
      ...workbenchTabCloseMenuItems(all, target, {
        selectedDbId: workbenchOpenState.selectedConnId,
        closeDb: (id) => void closeDbHome(id),
        closeKafka: (id) => void closeKafkaHome(id),
        closeSsh: closeSshHome,
      }, { includeRight: false }).filter(item => !item.disabled && item.label !== 'Close all'),
    ]);
  }

  const endedCount = $derived(sessions.filter((s) => s.status === 'ended').length);

  function stripMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      {
        label: endedCount > 0 ? `Close ended (${endedCount})` : 'Close ended',
        icon: 'x',
        disabled: endedCount === 0,
        action: () => {
          for (const s of sessions) if (s.status === 'ended') onclose(s);
        },
      },
      {
        label: `Close all (${sessions.length})`,
        icon: 'trash',
        danger: true,
        action: () => {
          for (const s of [...sessions]) onclose(s);
        },
      },
    ]);
  }
  let query = $state('');
  let input = $state<HTMLInputElement>();
  onMount(() => input?.focus({ preventScroll: true }));
  function destination(s: OpenSessionItem) {
    const conn = connById.get(s.id);
    return conn ? connectionRoute(conn).destination : brokers.openClusters.find(c => c.id === s.id)?.bootstrap_servers.split(',')[0];
  }
  // A compact workbench label may contain only the name and ID, while
  // library labels also include the destination. Keep either ID visible.
  function identity(s: OpenSessionItem, name: string) {
    if (s.name === name) return '';
    const tag = s.name.split(' · ').at(-1);
    return tag === s.id || tag === s.id.slice(-6) ? ' #' + tag : '';
  }
  const filtered = $derived(sessions.filter(s => {
    const env = s.env;
    const fields = [s.name, destination(s), s.engineKind, KIND_LABEL[s.engineKind as KindWithLabel], env,
      env === 'prod' && 'production', s.current && 'current', s.draft && 'draft'].filter(Boolean).join(' ').toLowerCase();
    return query.trim().toLowerCase().split(/\s+/).every(term => fields.includes(term));
  }));
  let activeId = $state('');
  const selected = $derived(filtered.find(s => s.id === activeId) ?? filtered[0]);
  function selectSession(e: KeyboardEvent) {
    if (e.isComposing || !selected) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      onopen(selected);
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const n = filtered.length;
      const next = filtered[(filtered.indexOf(selected) + n + (e.key === 'ArrowDown' ? 1 : -1)) % n];
      activeId = next.id;
      void tick().then(() => document.getElementById('session-' + next.id)?.scrollIntoView({ block: 'nearest' }));
    }
  }
</script>

{#if sessions.length > 0}
  <section class="open-strip" aria-label="Open sessions">
    <div class="open-strip-head">
      <input type="search" dir="auto" data-autofocus bind:this={input} bind:value={query} aria-label="Search open sessions"
        role="combobox" aria-haspopup="grid" aria-expanded="true" aria-controls="session-results"
        aria-activedescendant={selected ? 'session-' + selected.id : undefined}
        placeholder="Name, host or draft" oninput={() => activeId = ''} onkeydown={selectSession} />
      <span class="num" role="status">{filtered.length}</span>
      <button
        type="button"
        class="btn ghost"
        onclick={stripMenu}
        aria-haspopup="menu"
        aria-label="Manage open sessions"
        title="Manage open sessions"
        data-testid="open-sessions-more"
      >
        Manage
      </button>
    </div>
    <div class="open-strip-list" role="grid" id="session-results" aria-label="Matching sessions">
      {#each filtered as s (`${s.kind}:${s.id}`)}
        {@const host = destination(s)}
        {@const name = connById.get(s.id)?.name ?? s.name}
        <div
          use:rowMenu
          class="open-tab"
          class:is-connected={s.status === 'connected'}
          role="row" tabindex="-1" id="session-{s.id}" aria-selected={selected === s}
          aria-label={[s.name, s.env, s.statusTitle, s.current && 'Current', s.draft && 'Draft'].filter(Boolean).join(', ')}
          onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
          onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); onclose(s); } }}
          oncontextmenu={(e) => { e.preventDefault(); onmenu(e, s); }}
          data-testid="open-session-tab"
        >
          <div class="session-cell" role="gridcell">
          <button
            type="button"
            class="open-tab-main"
            aria-current={s.current ? 'true' : undefined}
            onclick={() => onopen(s)}
            title={s.statusTitle ? `${s.name} — ${s.statusTitle}` : s.name}
          >
            <span class="open-tab-glyph"><Icon name={engineGlyph(s.engineKind)} size={12} /></span>
            <span class="session-info">
              <span class="open-tab-name">{name}{identity(s, name)}</span>
              <span class="session-meta">{KIND_LABEL[s.engineKind as KindWithLabel] ?? s.engineKind}{s.current ? ' · Current' : ''}{s.draft ? ' · Draft' : ''}{s.status === 'connected' ? ' · Connected' : ''}{host ? ' · ' + host : ''}</span>
            </span>
            {#if s.env}
              <EnvBadge env={s.env} />
            {/if}
            {#if s.status === 'connecting'}
              <Badge tone="info" label="Connecting…" live />
            {:else if s.status === 'error'}
              <Badge tone="bad" label="Can’t connect" />
            {:else if s.status === 'ended'}
              <Badge label="Ended" />
            {/if}
          </button>
          <button
            type="button"
            class="icon-btn open-strip-btn"
            onclick={(e) => onmenu(e, s)}
            aria-haspopup="menu"
            aria-label="More actions for {s.name}"
            title="More actions for {s.name}"
          >
            <Icon name="more" size={12} />
          </button>
          <button
            type="button"
            class="icon-btn open-strip-btn"
            onclick={(e) => { e.stopPropagation(); onclose(s); }}
            aria-label="Close {s.name}"
            title="Close {s.name}"
          >
            <Icon name="x" size={12} />
          </button>
          </div>
        </div>
      {/each}
    </div>
    {#if !filtered.length}<p>No matching sessions</p>{/if}
  </section>
{/if}

<style>
  .open-strip { margin: var(--sp-4); }
  .open-strip-head, .session-cell, .open-tab-main { display: flex; align-items: center; gap: var(--sp-3); }
  .open-strip-head { margin-block-end: var(--sp-4); }
  .open-strip-head input { padding-inline: var(--sp-4); border-radius: var(--radius-m); background: var(--surface); border: 1px solid var(--border); min-block-size: 34px; flex: 1; min-inline-size: 0; }
  .open-strip-list { max-block-size: 56dvh; padding-inline: var(--sp-4); overflow-y: auto; }
  .open-tab { border-block-end: 1px solid var(--separator); }
  .open-tab:hover, .open-tab:focus-within { background: var(--hover); }
  .open-tab[aria-selected=true] { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .open-tab-main { flex: 1; flex-wrap: wrap; min-inline-size: 0; background: none; border: none; font: inherit; color: var(--text); text-align: start; padding: var(--sp-4); cursor: pointer; }
  .open-tab-main[aria-current], .is-connected .open-tab-glyph { color: var(--accent-text); }
  .session-info { display: grid; flex: 1 1 100px; min-inline-size: 0; overflow-wrap: anywhere; gap: var(--sp-1); }
  .open-tab-name { font-weight: 550; }
  .session-meta, .num { font-size: var(--fs-s); color: var(--text-dim); }
  .open-strip-btn { min-inline-size: 32px; min-block-size: 32px; }
  @media (max-width: 1024px), (pointer: coarse) {
    .open-strip { margin: 0; }
    .session-cell { gap: 0; min-inline-size: 0; }
    .open-strip input, .open-strip button { min-inline-size: 44px; min-block-size: 44px; }
    .open-tab-main { padding-inline: var(--sp-2); }
    .open-tab-main :global(.env-badge) { font-size: var(--fs-xs); }
    .open-tab-glyph { display: none; }
  }
</style>
