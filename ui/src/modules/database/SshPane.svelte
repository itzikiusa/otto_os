<script lang="ts">
  // The Connections hub's SSH / custom-CLI terminal pane.
  //
  // ONE Terminal for every SSH tab, with `keepAlive` — the Agents pattern
  // (SessionView): switching tabs hands the new session id to the same
  // Terminal, which PARKS the old session's xterm + socket (termPark.ts:
  // LRU- and byte-bounded, TTL'd) and adopts the new one's. Leaving for a DB
  // tab, Structure or another module parks it too. It used to sit in a
  // `{#key sessionId}` without keepAlive, so every switch disposed it and
  // replayed 4,000 lines on return — losing the selection (what ⌘C copies),
  // the scroll position and the find state.
  //
  // When the session has ended, SshExitPanel says why and offers Reconnect
  // (the ONE restart control: the Terminal's own "Restart session" overlay
  // button is not enabled here) and "Diagnose with an agent…".
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { PRIMARY_SCROLLBACK } from '../../lib/components/termFlow';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import type { Connection, SessionStatus, TestConnectionResp } from '../../lib/api/types';
  import type { SshTab } from '../../lib/stores/database/model';
  import SshExitPanel from './SshExitPanel.svelte';
  import DiagnoseButton from './DiagnoseButton.svelte';
  import { probeOf } from './diagnose-prompt';
  import { sshTabs } from './ssh-tabs.svelte';
  import { sshCloseQuestion } from './ssh-tab-rules';
  import { confirmer } from '../../lib/confirm.svelte';

  interface Props {
    tab: SshTab;
    conn: Connection | null;
    onreconnect: () => void;
    onedit?: (c: Connection) => void;
    onsftp?: () => void;
  }
  let { tab, conn, onreconnect, onedit, onsftp }: Props = $props();

  const TerminalLazy = lazyComponent(() => import('../../lib/components/Terminal.svelte'));

  const sessionId = $derived(tab.sessionId);
  const liveness = $derived(sshTabs.liveness(sessionId));
  const exited = $derived(liveness === 'exited');
  const canSftp = $derived(
    !!conn && conn.kind === 'ssh' && resourceAccess.can('connection', conn.id, 'sftp_read', 'connections', 'view'),
  );
  const userHost = $derived.by(() => {
    const p = (conn?.params ?? {}) as Record<string, unknown>;
    const host = p.host ? String(p.host) : '';
    const user = p.user ? String(p.user) : '';
    const port = p.port != null && String(p.port) !== '' && String(p.port) !== '22' ? `:${p.port}` : '';
    if (!host) return tab.name;
    return `${user ? `${user}@` : ''}${host}${port}`;
  });
  // Bound to the session it reports for, so a frame can never be filed
  // under the tab the pane switched to.
  const onstatus = $derived.by(() => {
    const id = sessionId;
    return (s: SessionStatus) => { if (id === sessionId) sshTabs.report(id, s); };
  });
  // Reconnect replaces the session: on a live one, ask like closing the tab does.
  async function reconnect(): Promise<void> {
    const original = sessionId;
    const q = sshCloseQuestion(tab, liveness);
    if (q && !(await confirmer.ask(q, { title: 'Reconnect?', confirmLabel: 'Reconnect', danger: true }))) return;
    if (sessionId === original) onreconnect();
  }
</script>

<div class="ssh-pane">
  <div class="ssh-bar" data-testid="ssh-utility-bar">
    <span class="ssh-dot" class:is-live={!exited} class:is-exited={exited} aria-hidden="true"></span>
    {#if conn && (conn.environment !== 'dev' || conn.read_only)}
      <EnvBadge env={conn.environment} readOnly={conn.read_only} />
    {/if}
    <span class="ssh-target mono ellipsis" title={userHost}>{userHost}</span>
    <span class="ssh-status-word">{exited ? 'Ended' : 'Connected'}</span>
    <span class="ssh-grow"></span>
    {#if canSftp && conn && onsftp}
      <button type="button" class="btn small ghost" onclick={onsftp} title="Browse remote files (SFTP)">
        <Icon name="folder" size={12} /> SFTP
      </button>
    {/if}
    <button type="button" class="btn small ghost" onclick={() => void reconnect()} title="Reconnect session">
      <Icon name="refresh" size={12} /> Reconnect
    </button>
  </div>
  <div class="term-pane">
    <LazyMount
      lazy={TerminalLazy}
      what="the terminal"
      props={{ sessionId, scrollback: PRIMARY_SCROLLBACK, keepAlive: true, onrestart: onreconnect, onstatus }}
    />
  </div>
  {#if exited}
    <SshExitPanel {conn} name={tab.name} kind={tab.kind} {onreconnect} {onedit} extra={conn ? diagnose : undefined} />
  {/if}
</div>

{#snippet diagnose({ result }: { result: TestConnectionResp | null })}
  {#if conn && conn.kind === 'ssh' && (!result || !result.ok)}
    <DiagnoseButton {conn} probe={result ? probeOf(result) : null} />
  {/if}
{/snippet}

<style>
  .ssh-pane {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .ssh-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    block-size: 28px;
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    flex-shrink: 0;
    min-width: 0;
  }
  .ssh-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    flex-shrink: 0;
    background: var(--status-idle);
  }
  .ssh-dot.is-live {
    background: var(--status-working);
  }
  .ssh-dot.is-exited {
    background: var(--status-exited);
  }
  .ssh-target {
    color: var(--text);
    min-width: 0;
  }
  .ssh-status-word {
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .ssh-grow {
    flex: 1;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* The terminal fills the workbench body below the tab strip. */
  .term-pane {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    overflow: hidden;
  }
  .term-pane :global(> *) {
    flex: 1;
    min-height: 0;
    min-width: 0;
  }
</style>
