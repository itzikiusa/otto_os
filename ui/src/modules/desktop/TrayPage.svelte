<script lang="ts">
  import { formatTime } from '../../lib/intlCache';
  // Menu-bar popover (`#/tray`, the desktop shell's `otto-tray` panel, 360×520
  // over native popover vibrancy). Built lazily on first click: it reads the
  // existing endpoints — sessions, pending MCP approvals, notifications — only
  // while shown, and disconnects its socket/pollers whenever hidden. The
  // menu-bar glyph and tooltip themselves are driven from the primary app
  // window (`lib/trayStatus.ts`). Rows open the full Otto window at the right
  // route.
  import { onMount } from 'svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  // StatusDot + sessionState directly, not LiveWorkingDot: the tray is in the
  // entry bundle and LiveWorkingDot's default reads the main window's events
  // client, which would drag the whole events/store graph into every window.
  import StatusDot from '../../lib/components/StatusDot.svelte';
  // Badge is a leaf (type-only import of lib/status): safe in the tray bundle.
  import Badge from '../../lib/components/Badge.svelte';
  import { sessionState } from '../../lib/status';
  import { trayNotices } from '../../lib/trayStatus';
  import { notificationPreviews } from '../../lib/stores/notificationPreviews.svelte';
  import { api, isAbortError } from '../../lib/api/client';
  import { daemonReads } from '../../lib/daemonReads';
  import type { Poller } from '../../lib/poll';
  import { liveQuery, EVENT_COMPLETE_SAFETY_MS, type LiveSource } from '../../lib/live';
  import { TopicSocket } from '../../lib/topicSocket';
  import type { McpApproval, Notice, Session, WorkspaceWithRole } from '../../lib/api/types';
  import { auth } from '../../lib/stores/auth.svelte';
  import { hiddenFromAgents, isForeground, SCRATCH_WORKSPACE_ID, visibleOnThisDevice } from '../../lib/stores/workspace.svelte';
  import {
    bar,
    isDesktopApp,
    onDesktopEvent,
    openInOtto,
    shortcuts,
    tray,
    useGlassWindow,
  } from '../../lib/desktop';
  import {
    daemonSupervisor,
    offlineDetail,
    supervisorErrorText,
    type DaemonReport,
  } from './daemonState';
  import DesktopReliabilityPanel from './DesktopReliabilityPanel.svelte';

  const POLL_MS = 20_000;
  const TODAY_MAX = 6;
  // Hold off liveQuery's disconnect catch-up across a quick socket reconnect
  // (TopicSocket retries at 1 s) and coalesce back-to-back resync signals
  // (onopen + subscribe_ack / rapid drops) into one resync per list.
  const DISCONNECT_GRACE_MS = 2_500;
  const RESYNC_COALESCE_MS = 200;

  interface TrayLiveAdapter {
    source: LiveSource;
    dispose(): void;
  }

  function createTrayLiveSource(
    base: LiveSource,
    opts?: { disconnectGraceMs?: number; resyncCoalesceMs?: number },
  ): TrayLiveAdapter {
    const disconnectGraceMs = opts?.disconnectGraceMs ?? 2_500;
    const resyncCoalesceMs = opts?.resyncCoalesceMs ?? 200;
    let exposedUp = base.connected();
    let disposed = false;
    let disconnectTimer: ReturnType<typeof setTimeout> | undefined;
    let resyncTimer: ReturnType<typeof setTimeout> | undefined;
    const connFns = new Set<(up: boolean) => void>();
    const resyncFns = new Set<() => void>();

    const clearDisconnect = (): void => {
      if (disconnectTimer !== undefined) {
        clearTimeout(disconnectTimer);
        disconnectTimer = undefined;
      }
    };
    const clearResync = (): void => {
      if (resyncTimer !== undefined) {
        clearTimeout(resyncTimer);
        resyncTimer = undefined;
      }
    };
    const emitConn = (up: boolean): void => {
      if (up === exposedUp) return;
      exposedUp = up;
      for (const fn of connFns) fn(up);
    };
    const scheduleResync = (): void => {
      if (disposed || !base.connected()) return;
      clearResync();
      resyncTimer = setTimeout(() => {
        resyncTimer = undefined;
        if (disposed || !base.connected()) return;
        for (const fn of resyncFns) fn();
      }, resyncCoalesceMs);
    };

    const offConn = base.onConnection((up) => {
      if (disposed) return;
      if (up) {
        clearDisconnect();
        emitConn(true);
      } else {
        clearResync();
        if (!exposedUp || disconnectTimer !== undefined) return;
        disconnectTimer = setTimeout(() => {
          disconnectTimer = undefined;
          if (!disposed && !base.connected()) emitConn(false);
        }, disconnectGraceMs);
      }
    });
    const offResync = base.onResync(() => {
      scheduleResync();
    });

    return {
      source: {
        on: (types, fn) => base.on(types, fn),
        onResync: (fn) => {
          resyncFns.add(fn);
          return () => resyncFns.delete(fn);
        },
        onConnection: (fn) => {
          connFns.add(fn);
          return () => connFns.delete(fn);
        },
        connected: () => exposedUp,
      },
      dispose() {
        if (disposed) return;
        disposed = true;
        clearDisconnect();
        clearResync();
        offConn();
        offResync();
        connFns.clear();
        resyncFns.clear();
      },
    };
  }

  // The supervisor's diagnosis + Restart, mirrored from the offline screen
  // (error-handling-5-01): a wedged daemon is recoverable from the menu bar.
  let daemonReport = $state.raw<DaemonReport | null>(null);
  let showReliability = $state(false);
  let activeSock: TopicSocket | null = null;
  $effect(() => {
    if (showReliability && sockUp) {
      activeSock?.requestDiagnosticsSnapshot();
    }
  });
  const daemonDetail = $derived(offlineDetail(daemonReport));
  let restarting = $state(false);
  let restartError = $state('');
  async function restartDaemon(): Promise<void> {
    if (restarting) return;
    restarting = true;
    restartError = '';
    try {
      await daemonSupervisor.restart();
      daemonReport = null;
      await auth.boot(true);
    } catch (e) {
      restartError = `Restart failed: ${supervisorErrorText(e)}`;
    } finally {
      restarting = false;
    }
  }

  interface RunningRow {
    session: Session;
    workspace: string;
  }
  interface NeedsRow {
    id: string;
    title: string;
    detail: string;
    icon: 'shield' | 'terminal' | 'threads' | 'warning';
    route: string;
  }

  // Event-fed (TRANSPORT_PLAN stage 2): the tray opens its OWN topic-filtered
  // `/ws/events` socket (lib/topicSocket.ts) and re-reads a list only when an
  // event says it changed — each list on its own, so a session flipping
  // working↔idle costs one small query, not four. While the socket is up a
  // 5-min safety net replaces the old 20 s × 4-request poll (which ran while
  // hidden too); while it is down the old 20 s cadence comes back.
  const TOPICS = [
    'session_status',
    'session_created',
    'session_removed',
    'notification',
    'notifications_changed',
    'mcp_approval_changed',
  ] as const;

  /** The tray's own events socket is up (drives the stale-aware live dots). */
  let sockUp = $state(false);
  /** The "working" dot goes stale (Reconnecting…) while the tray socket is down. */
  const workingDot = $derived(sessionState(null, 'working', false, { stale: !sockUp }));
  let workspaces: WorkspaceWithRole[] | null = $state(null);
  let working: Session[] | null = $state(null);
  let approvals: McpApproval[] | null = $state(null);
  let notices: Notice[] | null = $state(null);
  let errors: Record<string, string> = $state.raw({});
  let askChord = $state('');

  const loaded = $derived(workspaces !== null && working !== null && approvals !== null && notices !== null);
  const loadError = $derived(Object.values(errors)[0] ?? null);

  /** Preserve the notification's actual route (`threads/<id>`, workflow run,
   *  etc.) instead of rewriting every waiting thread ID to `agents/<id>`. */
  function noticeRouteOf(n: Notice): string | undefined {
    if (n.action?.type === 'open_route' && n.action.route) return n.action.route;
    if (n.action?.type === 'open_session' && n.action.session_id) return `agents/${n.action.session_id}`;
    const key = n.source_key ?? '';
    if (key.startsWith('session:')) {
      const sid = key.split(':')[1];
      if (sid) return `agents/${sid}`;
    }
    return undefined;
  }

  function isToday(iso: string): boolean {
    const d = new Date(iso);
    const now = new Date();
    return (
      d.getFullYear() === now.getFullYear() &&
      d.getMonth() === now.getMonth() &&
      d.getDate() === now.getDate()
    );
  }

  function timeOf(iso: string): string {
    return formatTime(iso, { hour: '2-digit', minute: '2-digit' });
  }

  /** `Alt+Space` → `⌥Space` (menu-bar glyph style). */
  function prettyChord(accel: string): string {
    const map: Record<string, string> = {
      cmd: '⌘', command: '⌘', super: '⌘', ctrl: '⌃', control: '⌃',
      alt: '⌥', option: '⌥', shift: '⇧',
    };
    return accel
      .split('+')
      .map((p) => map[p.trim().toLowerCase()] ?? p.trim())
      .join('');
  }

  const running: RunningRow[] = $derived.by(() => {
    if (!working) return [];
    const names = new Map((workspaces ?? []).map((w) => [w.id, w.name]));
    names.set(SCRATCH_WORKSPACE_ID, 'No workspace');
    return working
      .filter(visibleOnThisDevice)
      .filter((s) => !s.archived && s.status === 'working' && isForeground(s) && !hiddenFromAgents(s))
      .map((s) => ({ session: s, workspace: names.get(s.workspace_id) ?? '' }));
  });

  const list = $derived(trayNotices<Notice>(notices ?? []));
  function preview(title: string, category: string, index: number, total: number) {
    if (!notificationPreviews.hidden) return title;
    return total > 1 ? `${index + 1}. ${category}` : category;
  }
  const needs: NeedsRow[] = $derived.by(() => {
    const waiting: Notice[] = [];
    const alerts: Notice[] = [];
    for (let i = 0; i < list.length; i++) {
      const n = list[i];
      if (n.read) continue;
      if (n.kind === 'session' && (n.source_key ?? '').endsWith(':waiting')) {
        waiting.push(n);
      } else if (n.severity !== 'info') {
        alerts.push(n);
      }
    }
    return [
      ...Array.from(new Map((approvals ?? []).map(a => [a.id, a])).values(), (a) => ({
        id: `approval:${a.id}`,
        title: a.title,
        detail: a.server_name ? `Approval · ${a.server_name}` : 'Approval',
        icon: 'shield' as const,
        route: `mcp/home/${encodeURIComponent(a.id)}`,
      })),
      ...waiting.map((n) => {
        const route = noticeRouteOf(n) ?? 'agents';
        return {
          id: `notice:${n.id}`,
          title: n.title,
          detail: 'Waiting for your input',
          icon: route.startsWith('threads/') ? ('threads' as const) : ('terminal' as const),
          route,
        };
      }),
      ...alerts.map((n) => {
        const route = noticeRouteOf(n) ?? 'settings/notifications';
        return {
          id: `notice:${n.id}`,
          title: n.title,
          detail: n.body,
          icon: 'warning' as const,
          route,
        };
      }),
    ];
  });

  const today: Notice[] = $derived.by(() => {
    const needIds = new Set(needs.map((r) => r.id));
    return list
      .filter((n) => isToday(n.created_at) && !needIds.has(`notice:${n.id}`))
      .slice(0, TODAY_MAX);
  });

  // A fast dismissal can hide the window while this lazy chunk loads.
  // The native hide event already passed, so consult initial visibility.
  let shown = $state(!document.hidden);

  /** One list: fetch on the background lane, keep the last good value on
   *  failure (the error shows with Retry). */
  function part<T>(key: string, path: string, set: (v: T) => void) {
    return async (signal: AbortSignal): Promise<boolean> => {
      if (auth.phase !== 'ready') return true;
      try {
        const value = await api.bg.get<T>(path, signal);
        if (signal.aborted) return true;
        set(value);
        if (key in errors) {
          const rest = { ...errors };
          delete rest[key];
          errors = rest;
        }
        return true;
      } catch (e) {
        if (signal.aborted || isAbortError(e)) return true;
        errors = { ...errors, [key]: loadErrorText(e) };
        return false;
      }
    };
  }

  let pollers: Poller[] = [];
  const refreshAll = (): void => {
    for (const p of pollers) p.now();
  };

  function open(route?: string): void {
    void openInOtto(route).catch(() => {});
  }

  function ask(): void {
    void tray.hidePopover().then(() => bar.show()).catch(() => {});
  }

  function onKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') void tray.hidePopover().catch(() => {});
  }

  // Live only while signed in AND visible; hiding disconnects the socket and
  // stops all pollers so the hidden popover stays completely idle.
  $effect(() => {
    if (auth.phase !== 'ready' || !auth.me?.id || !shown) return;
    // Arm the bounded warming window when the tray opens so initial parallel
    // reads silently ride out transient daemon startup / alt-loopback races.
    daemonReads.warming();
    const sock = new TopicSocket(TOPICS);
    activeSock = sock;
    sock.start();
    // The tray has its own socket — its dots go stale when THAT one drops.
    sockUp = sock.registry.connected();
    const offConn = sock.registry.onConnection((c) => (sockUp = c));
    const traySource = createTrayLiveSource(sock.registry, {
      disconnectGraceMs: DISCONNECT_GRACE_MS,
      resyncCoalesceMs: RESYNC_COALESCE_MS,
    });
    const q = (on: readonly string[], run: (s: AbortSignal) => Promise<boolean>, safetyMs?: number) =>
      liveQuery({ run, on, fallbackMs: POLL_MS, hidden: 'pause', safetyMs }, traySource.source);
    const ps = [
      q([], part<WorkspaceWithRole[]>('workspaces', '/workspaces', (v) => (workspaces = v))),
      q(
        ['session_status', 'session_created', 'session_removed'],
        part<Session[]>('working', '/sessions?archived=false&status=working', (v) => (working = v)),
      ),
      // Every approval write emits the event: no 5-minute re-read while the
      // socket is up.
      q(['mcp_approval_changed'], part<McpApproval[]>('approvals', '/mcp/approvals?status=pending', (v) => (approvals = v)), EVENT_COMPLETE_SAFETY_MS),
      q(['notification', 'notifications_changed'], part<Notice[]>('notices', '/notifications', (v) => (notices = v))),
    ];
    pollers = ps;
    return () => {
      for (const p of ps) p.stop();
      offConn();
      traySource.dispose();
      sock.stop();
      if (activeSock === sock) activeSock = null;
      // A decision may have been taken elsewhere, or a different user
      // may open the tray next. Revalidate before rendering any old rows.
      working = workspaces = notices = approvals = null;
      errors = {};
      sockUp = false;
      if (pollers === ps) pollers = [];
    };
  });

  onMount(() => {
    useGlassWindow();
    void shortcuts
      .list()
      .then((all) => {
        const a = all.find((s) => s.id === 'assistant');
        askChord = a?.accel ? prettyChord(a.accel) : '';
      })
      .catch(() => {});
    let disposed = false;
    let unlistenShown: (() => void) | null = null;
    let unlistenHidden: (() => void) | null = null;
    let unlistenDaemon: (() => void) | null = null;
    const onShown = (): void => {
      // The native window can reappear without a visibility or storage event.
      notificationPreviews.refresh();
      // Native show and visibility can both arrive during the same wake.
      // Keep manual Retry and real invalidations on their trailing-read path.
      if (shown) for (const p of pollers) p.now({ ifIdle: true });
      else shown = true;
    };
    const onHidden = (): void => {
      shown = false;
    };
    const onVis = (): void => {
      if (document.visibilityState === 'hidden') shown = false;
      else if (document.visibilityState === 'visible' && !shown) shown = true;
    };
    document.addEventListener('visibilitychange', onVis);
    void onDesktopEvent('otto://tray-shown', onShown).then((fn) => (disposed ? fn() : (unlistenShown = fn)));
    if (isDesktopApp) {
      void import('#desktop/webviewWindow')
        .then(({ getCurrentWebviewWindow }) => getCurrentWebviewWindow().listen('otto://tray-hidden', onHidden))
        .then((fn) => (disposed ? fn() : (unlistenHidden = fn)))
        .catch(() => {});
    }
    void daemonSupervisor
      .onState((report) => (daemonReport = report))
      .then((fn) => (disposed ? fn() : (unlistenDaemon = fn)))
      .catch(() => {});
    void daemonSupervisor
      .status()
      .then((report) => {
        if (!disposed) daemonReport ??= report;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      document.removeEventListener('visibilitychange', onVis);
      unlistenShown?.();
      unlistenHidden?.();
      unlistenDaemon?.();
    };
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="tray" role="dialog" aria-label="Otto">
  <header class="head">
    <span class="brand"><img src="/otto-mark-64.png" width="16" height="16" alt="" /> Otto</span>
    {#if running.length > 0}
      <Badge><StatusDot state={workingDot} size={6} /> {running.length} running</Badge>
    {/if}
  </header>

  <button class="ask" onclick={ask}>
    <Icon name="sparkle" size={13} />
    <span class="ask-label">Ask Otto…</span>
    {#if askChord}<kbd>{askChord}</kbd>{/if}
  </button>

  <div class="body">
    {#if showReliability}
      <div class="tray-reliability">
        <DesktopReliabilityPanel
          {daemonReport}
          onNavigate={(route) => open(route)}
        />
      </div>
    {:else}
    {#if loadError}
      <LoadState
        what="your work"
        variant="compact"
        error={loadError}
        empty={!loaded}
        onretry={refreshAll}
      />
    {/if}
    {#if auth.phase === 'loading' || (auth.phase === 'ready' && !loaded && !loadError)}
      <!-- Clearing the tray on hide is not a new load. Don't animate a hidden webview. -->
      {#if shown}<Skeleton rows={3} height={32} label="your work" />{/if}
    {:else if auth.phase === 'offline'}
      <LoadState
        what="the Otto daemon"
        errorTitle="The Otto daemon isn’t running yet"
        error={restartError || daemonDetail || 'Check that Otto is running, or restart the daemon.'}
        empty
        variant="compact"
        onretry={() => void auth.boot()}
      >
        {#snippet errorActions()}
          <button class="btn small" onclick={() => void restartDaemon()} disabled={restarting}>
            {restarting ? 'Restarting…' : 'Restart daemon'}
          </button>
        {/snippet}
      </LoadState>
    {:else if auth.phase !== 'ready'}
      <div class="state">
        <p>Sign in to Otto to see your work here.</p>
        <button class="btn small primary" onclick={() => open()}>Open Otto</button>
      </div>
    {:else if loaded}
      <section aria-labelledby="tray-needs">
        <h2 id="tray-needs">Needs you{needs.length ? ` · ${needs.length}` : ''}</h2>
        {#each needs as row, i (row.id)}
          {@const label = preview(row.title, row.icon === 'shield' ? 'Approval request' : row.icon === 'warning' ? 'Alert' : 'Waiting for input', i, needs.length)}
          <button class="tray-row" onclick={() => open(row.route)} title={label}>
            <span class="row-icon needs"><Icon name={row.icon} size={13} /></span>
            <span class="row-text">
              <span class="row-title">{label}</span>
              {#if row.detail && !notificationPreviews.hidden}<span class="row-sub">{row.detail}</span>{/if}
            </span>
          </button>
        {:else}
          <p class="none">Nothing needs you.</p>
        {/each}
      </section>

      <section aria-labelledby="tray-running">
        <h2 id="tray-running">Running{running.length ? ` · ${running.length}` : ''}</h2>
        {#each running as r, i (r.session.id)}
          {@const label = preview(r.session.title, 'Running session', i, running.length)}
          <button class="tray-row" onclick={() => open(`agents/${r.session.id}`)} title={label}>
            <span class="row-icon"><StatusDot state={workingDot} size={7} /></span>
            <span class="row-text">
              <span class="row-title">{label}</span>
              {#if r.workspace && !notificationPreviews.hidden}<span class="row-sub">{r.workspace}</span>{/if}
            </span>
          </button>
        {:else}
          <p class="none">No agents are working.</p>
        {/each}
      </section>

      <section aria-labelledby="tray-today">
        <h2 id="tray-today">Today</h2>
        {#each today as n, i (n.id)}
          {@const route = noticeRouteOf(n)}
          {@const label = preview(n.title, 'Notification', i, today.length)}
          <button class="tray-row" onclick={() => open(route)} title={label}>
            <span class="row-icon"><Icon name="bell" size={13} /></span>
            <span class="row-text">
              <span class="row-title">{label}</span>
              <span class="row-sub">{timeOf(n.created_at)}</span>
            </span>
          </button>
        {:else}
          <p class="none">Nothing yet today.</p>
        {/each}
      </section>
    {/if}
    {/if}
  </div>

  <footer class="foot">
    <button class="btn small primary" onclick={() => open()}>
      <Icon name="external" size={12} /> Open Otto
    </button>
    <div class="foot-end">
      <button
        class="btn small ghost"
        type="button"
        aria-pressed={showReliability}
        onclick={() => (showReliability = !showReliability)}
      >
        {showReliability ? 'Activity' : 'Health'}
      </button>
      <button class="btn small ghost" onclick={() => open('settings/appearance')}>
        <Icon name="gear" size={12} /> Settings
      </button>
    </div>
  </footer>
</div>

<style>
  /* Chrome over the native popover vibrancy: the sidebar glass tint
     (foundations §7), which turns opaque under reduced transparency (the
     system setting or Settings → Appearance) — tokens.css. */
  .tray {
    height: 100vh;
    display: flex;
    flex-direction: column;
    background: var(--glass-tint-native);
    color: var(--text);
    font-size: var(--fs-m);
    border-radius: var(--radius-l);
    overflow: hidden;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-block: 12px 8px;
    padding-inline: 14px;
  }
  .brand {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
    color: var(--text);
  }
  .ask {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-inline: 10px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .ask:hover {
    border-color: var(--border-strong);
    color: var(--text);
  }
  .ask-label {
    flex: 1;
  }
  kbd {
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding-block: 6px;
    padding-inline: 6px;
  }
  section + section {
    margin-block-start: 6px;
  }
  h2 {
    margin: 0;
    padding-block: 8px 4px;
    padding-inline: 8px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .tray-row {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    width: 100%;
    padding-block: 6px;
    padding-inline: 8px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .tray-row:hover {
    background: var(--hover);
  }
  .tray-row:focus-visible,
  .ask:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .row-icon {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 18px;
    color: var(--text-dim);
  }
  .row-icon.needs {
    color: var(--warning);
  }
  .row-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .row-title,
  .row-sub {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .none {
    margin: 0;
    padding-block: 2px 6px;
    padding-inline: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .state {
    margin: 0;
    padding: 16px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
    color: var(--text-dim);
  }
  .state p {
    margin: 0;
  }
  .foot {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    padding-block: 10px;
    padding-inline: 12px;
    border-block-start: 1px solid var(--separator);
  }
  .foot-end {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .tray-reliability {
    padding-block: 4px;
    padding-inline: 4px;
  }
</style>
