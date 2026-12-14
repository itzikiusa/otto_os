<script lang="ts">
  // Compact macOS-native strip of open / connected workbench sessions shown at
  // the top of the Connections home screen for 1-click jump and tab cleanup.
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { KIND_LABEL, type KindWithLabel } from '../../lib/database/kindLabel';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { rowMenu } from '../../lib/rowMenu';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { Id } from '../../lib/api/types';
  import type { WorkbenchTabKind } from '../../lib/database/workbenchTabs';

  export interface OpenSessionItem {
    kind: WorkbenchTabKind;
    id: Id;
    name: string;
    engineKind: string;
    status: 'connected' | 'connecting' | 'error' | 'idle' | 'ended';
    statusTitle?: string;
    prod?: boolean;
    current?: boolean;
    draft?: boolean;
  }

  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { workbenchOpenState } from '../../lib/stores/workbenchOpenState.svelte';
  import { orderedWorkbenchTabs, workbenchTabCloseMenuItems, type WorkbenchTabRef } from '../../lib/database/workbenchTabs';
  import { router } from '../../lib/router.svelte';

  let { labels, selectRow }: { labels: Map<string, string>; selectRow: (id: string) => void } = $props();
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
      out.push({ kind: 'db', id: c.id, current: currentId === c.id, draft: drafts.has(c.id), name: labels.get(c.id) ?? c.name, engineKind: c.kind, status, statusTitle, prod: c.environment === 'prod' });
    }
    for (const cl of brokers.openClusters) {
      const chk = connectionList.checks[cl.id];
      const status = chk ? (chk.ok ? 'connected' : 'error') : 'idle';
      const statusTitle = chk
        ? (chk.ok ? 'Connected' : (chk.message || 'Can’t connect'))
        : 'Open tab';
      out.push({ kind: 'kafka', id: cl.id, current: currentId === cl.id, name: labels.get(cl.id) ?? cl.name, engineKind: 'kafka', status, statusTitle, prod: cl.environment === 'prod' });
    }
    for (const t of workbenchOpenState.sshTabs) {
      const ended = workbenchOpenState.sshLiveness.get(t.sessionId) === 'exited';
      const sc = connById.get(t.connId);
      out.push({ kind: 'ssh', id: t.connId, current: currentId === t.connId, name: labels.get(t.connId) ?? t.name, engineKind: t.kind, status: ended ? 'ended' : 'connected', statusTitle: ended ? 'Session ended' : 'Connected', prod: sc?.environment === 'prod' });
    }
    return out;
  });

  async function closeDbHome(id: string): Promise<void> {
    if (!workbenchOpenState.dbStoreLoaded) {
      workbenchOpenState.removePersistedDbId(id);
      return;
    }
    const { closeDbWithGuard } = await import('../../lib/database/conn-close');
    await closeDbWithGuard(id);
  }

  async function closeKafkaHome(id: string): Promise<void> {
    brokers.close(id);
    if (!workbenchOpenState.dbStoreLoaded) return;
    const { database } = await import('../../lib/stores/database.svelte');
    if (database.activePane?.kind === 'kafka' && database.activePane.id === id) {
      database.activePane = brokers.selectedId ? { kind: 'kafka', id: brokers.selectedId } : null;
    }
  }

  async function closeSshHome(id: string): Promise<void> {
    const { sshTabs } = await import('../../lib/stores/sshTabs.svelte');
    await sshTabs.close(id);
  }

  function onopen(s: OpenSessionItem): void {
    selectRow(s.id);
    connectionList.stampOpened(s.id);
    if (s.kind === 'kafka') brokers.select(s.id);
    if (workbenchOpenState.dbStoreLoaded && (s.kind === 'kafka' || s.kind === 'ssh')) {
      void import('../../lib/stores/database.svelte').then(({ database }) => {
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
</script>

{#if sessions.length > 0}
  <section class="open-strip" aria-label="Open sessions" data-testid="conn-open-sessions">
    <div class="open-strip-head">
      <span class="open-strip-label">Open sessions</span>
      <span class="num">{sessions.length}</span>
      <button
        type="button"
        class="icon-btn open-strip-btn"
        onclick={stripMenu}
        aria-haspopup="menu"
        aria-label="Manage open sessions"
        title="Manage open sessions"
        data-testid="open-sessions-more"
      >
        Manage
      </button>
    </div>
    <div class="open-strip-list">
      {#each sessions as s (`${s.kind}:${s.id}`)}
        <div
          use:rowMenu
          class="open-tab"
          class:is-connected={s.status === 'connected'}
          role="presentation"
          onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
          onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); onclose(s); } }}
          oncontextmenu={(e) => { e.preventDefault(); onmenu(e, s); }}
          data-testid="open-session-tab"
        >
          <button
            type="button"
            class="open-tab-main"
            aria-current={s.current ? 'true' : undefined}
            onclick={() => onopen(s)}
            title={s.statusTitle ? `${s.name} — ${s.statusTitle}` : s.name}
          >
            <span class="open-tab-glyph"><Icon name={engineGlyph(s.engineKind)} size={12} /></span>
            <span class="session-info">
              <span class="open-tab-name">{s.name}</span>
              <span class="session-meta">{KIND_LABEL[s.engineKind as KindWithLabel] ?? s.engineKind}{s.current ? ' · Current' : ''}{s.draft ? ' · Draft' : ''}</span>
            </span>
            {#if s.prod}
              <EnvBadge env="prod" />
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
      {/each}
    </div>
  </section>
{/if}

<style>
  .open-strip {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    min-inline-size: 0;
    max-inline-size: 100%;
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .open-strip-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .open-strip-head .open-strip-btn { margin-inline-start: auto; inline-size: auto; padding-inline: var(--sp-2); font-size: var(--fs-s); color: var(--accent-text); }
  .session-info { display: grid; gap: 2px; min-inline-size: 0; text-align: start; overflow-wrap: anywhere; }
  .session-meta { color: var(--text-dim); font-size: var(--fs-xs); }
  .open-tab-main[aria-current] .session-meta { color: var(--accent-text); font-weight: 600; }
  .open-strip-list {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .open-tab {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    min-block-size: 28px;
    max-inline-size: 100%;
    padding-block: 0;
    padding-inline: var(--sp-3) var(--sp-1);
    border: 1px solid transparent;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    transition: background var(--dur-fast) var(--ease-out), border-color var(--dur-fast) var(--ease-out);
  }
  .open-tab:hover {
    background: var(--hover);
  }
  .open-tab-main {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
    border: 0;
    padding-block: 4px;
    background: transparent;
    color: inherit;
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 500;
    cursor: pointer;
  }
  .open-tab-glyph {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .open-tab.is-connected .open-tab-glyph {
    color: var(--success);
  }
  .open-tab-name {
    min-inline-size: 0;
    max-inline-size: 220px;
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .open-tab-main, .open-strip-btn { min-block-size: 44px; min-inline-size: 44px; }
    /* The buttons already fill their 44px targets. The global touch area
       extends past the row and adds scrollbars over the session subtitle. */
    .open-tab .open-strip-btn::after { content: none; }
    .open-tab-main { flex: 1; }
    .open-tab { inline-size: 100%; gap: 0; padding-inline: var(--sp-2) 0; }
    .open-strip { padding: 0 0 var(--sp-3); gap: 0; }
    .open-strip-list { max-block-size: min(30dvh, 240px); overflow-y: auto; }
  }
</style>
