<script lang="ts">
  import { onMount, untrack } from 'svelte';
  // Boot flow: GET /meta → onboarding wizard | login | main shell.
  import Toasts from './lib/components/Toasts.svelte';
  import { toasts } from './lib/toast.svelte';
  import Announcer from './lib/components/Announcer.svelte';
  import { announce, announceShown } from './lib/announce.svelte';
  // The tray / bar pages are their own chunks (below); the stores they share
  // with the main window stay in this boot chunk, so moving their UI out
  // shrinks first paint without reshuffling what the shell loads.
  import './lib/stores/workspace.svelte';
  import './lib/topicSocket';
  import './lib/status';
  import './lib/live';
  import './lib/components/Icon.svelte';
  import './lib/components/StatusDot.svelte';
  import './lib/components/Badge.svelte';
  import { daemonOrigin, getToken } from './lib/api/client';
  import { auth } from './lib/stores/auth.svelte';
  import { appLive } from './lib/live';
  import { router } from './lib/router.svelte';
  import { ui } from './lib/stores/ui.svelte';
  import { isEmbedded, isTauri } from './lib/desktop';
  import type * as DaemonStateMod from './modules/desktop/daemonState';
  import { loadPage, preloadRoute } from './shell/pages.svelte';

  ui.applyTheme();

  // The shell (the whole app: ~every module + store) and the boot screens load
  // as their own chunks, on demand. The desktop's hidden, always-alive `bar`
  // and `tray` webviews render only BarHost / TrayPage, so they no longer parse
  // and compile the entire app — and start its global timers — at launch.
  // One promise per chunk, so re-renders never re-import.
  let shellChunk: Promise<typeof import('./shell/App.svelte')> | null = null;
  let onboardingChunk: Promise<typeof import('./modules/settings/Onboarding.svelte')> | null = null;
  let loginChunk: Promise<typeof import('./modules/settings/Login.svelte')> | null = null;
  let Remote = $state.raw<typeof import('./modules/settings/RemoteComputers.svelte').default | null>(null);
  async function openRemote(): Promise<void> {
    try {
      Remote = (await import('./modules/settings/RemoteComputers.svelte')).default;
    } catch {
      toasts.error('Couldn’t load remote computers', 'Check your connection and try again.');
    }
  }
  let roomChunk: Promise<typeof import('./modules/rooms/RoomGuest.svelte')> | null = null;
  let hostRoomChunk: Promise<typeof import('./modules/rooms/RoomHost.svelte')> | null = null;
  let shareChunk: Promise<[
    typeof import('./modules/share/SharePage.svelte'),
    typeof import('./lib/components/ContextMenu.svelte'),
    typeof import('./lib/components/ConfirmDialog.svelte'),
  ]> | null = null;
  let pairChunk: Promise<typeof import('./modules/phone/PairPage.svelte')> | null = null;
  let ideGuestChunk: Promise<[
     ReturnType<typeof loadPage> extends Promise<infer P> ? P : never,
    typeof import('./lib/components/ContextMenu.svelte'),
    typeof import('./lib/components/ConfirmDialog.svelte'),
  ]> | null = null;
  let barChunk: Promise<typeof import('./modules/desktop/BarHost.svelte')> | null = null;
  let trayChunk: Promise<typeof import('./modules/desktop/TrayPage.svelte')> | null = null;
  let clipChunk: Promise<typeof import('./modules/clipboard/ClipboardPanel.svelte')> | null = null;
  // Mount the shell as soon as its chunk resolves while the initial route chunk
  // loads in parallel — don't block shell mount on `preloadRoute`.
  // `untrack`: the template's `{#await shell()}` must not depend on the route
  // — a sidebar switch re-running it is how the shell used to remount.
  const shell = () =>
    (shellChunk ??= (() => {
      void preloadRoute(untrack(() => router.parts)).catch(() => {});
      return import('./shell/App.svelte');
    })());
  const onboarding = () => (onboardingChunk ??= import('./modules/settings/Onboarding.svelte'));
  const login = () => (loginChunk ??= import('./modules/settings/Login.svelte'));
  const room = () => (roomChunk ??= import('./modules/rooms/RoomGuest.svelte'));
  const hostRoom = () => (hostRoomChunk ??= import('./modules/rooms/RoomHost.svelte'));
  const share = () =>
    (shareChunk ??= Promise.all([
      import('./modules/share/SharePage.svelte'),
      import('./lib/components/ContextMenu.svelte'),
      import('./lib/components/ConfirmDialog.svelte'),
    ]));
  const pair = () => (pairChunk ??= import('./modules/phone/PairPage.svelte'));
  const ideGuest = () =>
    (ideGuestChunk ??= Promise.all([
      loadPage('ide'),
      import('./lib/components/ContextMenu.svelte'),
      import('./lib/components/ConfirmDialog.svelte'),
    ]));
  const barHost = () => (barChunk ??= import('./modules/desktop/BarHost.svelte'));
  const trayPage = () => (trayChunk ??= import('./modules/desktop/TrayPage.svelte'));
  const clipPanel = () => (clipChunk ??= import('./modules/clipboard/ClipboardPanel.svelte'));

  // Capability-token IDE guest link (`#/ide?collab=<roomId>&token=<inviteToken>`):
  // invited teammates have no owner account, so bypass login/onboarding and
  // keep guest mode active even after IdePage strips the token query via replaceState.
  function hasIdeCollabInviteHash(): boolean {
    if (typeof window === 'undefined') return false;
    const h = window.location.hash;
    if (!h.startsWith('#/ide?')) return false;
    const q = new URLSearchParams(h.slice('#/ide?'.length));
    return Boolean(q.get('collab') && q.get('token'));
  }
  const initialIdeGuest = !getToken() && hasIdeCollabInviteHash();
  let ideCollabGuest = $state(initialIdeGuest);

  // The main window fetches the shell chunk while /meta is still in flight.
  if (!['bar', 'tray', 'clipboard', 's', 'room', 'room-host', 'pair'].includes(router.module) && !initialIdeGuest) {
    void shell().catch(() => {});
  }

  // Boot once per entry into an authenticated route, not per navigation:
  // reading `router.module` inside the effect re-ran boot() on every sidebar
  // switch, which reset the phase to 'loading' and remounted the whole shell.
  // The phone pairing page (`#/pair`) is pre-auth too: it signs the phone in
  // itself and reloads into the normal boot once approved. The clipboard
  // history panel never talks to the daemon at all (its privacy boundary).
  const needsAuth = $derived(!['room', 'pair', 'clipboard'].includes(router.module) && !ideCollabGuest);
  $effect(() => {
    if (needsAuth) untrack(() => void auth.boot());
  });

  // Device telemetry is administrator opt-in. Capture no guest/member activity.
  $effect(() => {
    if (auth.phase !== 'ready' || !auth.isRoot) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    const module = untrack(() => router.module);
    void import('./lib/telemetryBoot').then(({ bootTelemetry }) => {
      if (!disposed) stop = bootTelemetry(module);
    });
    // The sidebar's "used lately" list (one read per load; lib/sidebarMore.ts).
    void import('./lib/stores/navUsage.svelte').then(({ navUsage }) => navUsage.load());
    return () => { disposed = true; stop?.(); };
  });

  // First launch installs + starts the daemon in the background; retry with
  // smooth adaptive backoff so startup attaches within ~100–400 ms across the
  // entire 0–5 s boot/migration window even without Tauri supervisor events.
  const OFFLINE_RETRY_MS = [100, 150, 200, 300, 400, 500, 750, 1000, 1500, 2000] as const;
  $effect(() => {
    if (router.module === 'room' || auth.phase !== 'offline') return;
    let stopped = false;
    let attempt = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const schedule = () => {
      if (stopped) return;
      const delay = OFFLINE_RETRY_MS[Math.min(attempt, OFFLINE_RETRY_MS.length - 1)];
      attempt++;
      timer = setTimeout(() => {
        timer = null;
        if (stopped) return;
        void auth.boot(true).finally(() => {
          if (!stopped && auth.phase === 'offline') schedule();
        });
      }, delay);
    };
    schedule();
    return () => {
      stopped = true;
      if (timer !== null) clearTimeout(timer);
    };
  });

  // The first ~15 s offline is a normal first launch ("starting…"); past that
  // the daemon is probably not coming up on its own, so say so and point at
  // the log instead of promising a start forever.
  const OFFLINE_GIVE_UP_MS = 15_000;
  let offlineLong = $state(false);
  $effect(() => {
    if (auth.phase !== 'offline') {
      offlineLong = false;
      return;
    }
    // The boot lines below are inserted with their text, which VoiceOver
    // doesn't read: speak each edge through the announcer instead.
    announce('Starting the Otto daemon…');
    const t = setTimeout(() => {
      offlineLong = true;
      announce('Otto can’t reach the daemon on 127.0.0.1:7700. Check the daemon log, then retry.', { assertive: true });
    }, OFFLINE_GIVE_UP_MS);
    return () => clearTimeout(t);
  });
  // A failed `/auth/capabilities` read is retried with backoff inside the
  // store; a (re)connected events socket — the daemon answers again, maybe a
  // restarted one — retries at once (error-handling-1-05).
  $effect(() => appLive.onConnection((up) => {
    if (up) auth.noteConnected();
  }));

  // The desktop supervisor's diagnosis (error-handling-5-01): the shell
  // publishes `otto://daemon-state` while it installs/starts ottod. Keep the
  // last report so the offline screen says WHY (a wedged daemon, a refused
  // bootstrap) and offers the recovery the shell can do. A window opened
  // after the boot event asks for the status (which carries the last
  // diagnosis); on a first run with nothing installed it starts the daemon
  // (single-flight in the shell).
  let daemonMod = $state<typeof DaemonStateMod | null>(null);
  let daemonModChunk: Promise<typeof DaemonStateMod> | null = null;
  const loadDaemonState = () =>
    (daemonModChunk ??= import('./modules/desktop/daemonState').then((m) => ((daemonMod = m), m)));
  let daemonReport = $state<DaemonStateMod.DaemonReport | null>(null);
  const daemonDetail = $derived(daemonMod ? daemonMod.offlineDetail(daemonReport) : null);
  onMount(() => {
    const syncIdeGuest = () => {
      if (!getToken() && hasIdeCollabInviteHash()) ideCollabGuest = true;
      else if (!router.module.startsWith('ide')) ideCollabGuest = false;
    };
    window.addEventListener('hashchange', syncIdeGuest);
    if (!isTauri || ['bar', 'tray', 'clipboard', 's', 'room'].includes(untrack(() => router.module)) || untrack(() => ideCollabGuest)) {
      return () => window.removeEventListener('hashchange', syncIdeGuest);
    }
    let disposed = false;
    let stop: () => void = () => {};
    const handleDaemonReport = (report: DaemonStateMod.DaemonReport, overwrite: boolean) => {
      if (overwrite || !daemonReport) daemonReport = report;
      if (report.healthy) {
        if (auth.phase === 'offline' || auth.phase === 'loading') void auth.boot(true, true);
        else if (auth.phase === 'ready') window.dispatchEvent(new Event('otto:daemon-ready'));
      }
    };
    void loadDaemonState()
      .then((m) => {
        if (disposed) return;
        void m.daemonSupervisor
          .onState((report) => handleDaemonReport(report, true))
          .then((fn) => (disposed ? fn() : (stop = fn)))
          .catch(() => {});
        void m.daemonSupervisor
          .status()
          .then(async (report) => {
            if (!report || disposed) return;
            handleDaemonReport(report, false);
            if (!report.healthy && !report.installed) await m.daemonSupervisor.start();
          })
          .catch(() => {});
      })
      .catch(() => {});
    return () => {
      window.removeEventListener('hashchange', syncIdeGuest);
      disposed = true;
      stop();
    };
  });

  // Restart replaces a live but wedged daemon (`launchctl kickstart -k`; a
  // reinstall when the job isn't loaded) — the case quitting and reopening
  // Otto never fixes. Reinstall is offered after a failed install. Either one
  // then re-probes at once; the 2 s poll keeps running while offline.
  let daemonAction = $state<'restart' | 'reinstall' | null>(null);
  let daemonActionError = $state('');
  async function runDaemonAction(kind: 'restart' | 'reinstall'): Promise<void> {
    if (daemonAction) return;
    daemonAction = kind;
    daemonActionError = '';
    try {
      const m = await loadDaemonState();
      if (kind === 'restart') await m.daemonSupervisor.restart();
      else await m.daemonSupervisor.reinstall();
      // The old diagnosis no longer applies; a new one arrives as an event.
      daemonReport = null;
      await auth.boot(true);
    } catch (e) {
      const detail = daemonMod ? daemonMod.supervisorErrorText(e) : String(e);
      daemonActionError = `${kind === 'restart' ? 'Restart' : 'Reinstall'} failed: ${detail}`;
    } finally {
      daemonAction = null;
    }
  }

  // "Retry now" is inert while its own attempt is in flight (the 2 s poll
  // already dedupes inside auth.boot, but the button gave no feedback).
  let retrying = $state(false);
  async function retryNow(): Promise<void> {
    if (retrying) return;
    retrying = true;
    try {
      await auth.boot(true);
    } finally {
      retrying = false;
    }
  }
</script>

{#if router.module === 'room'}
  {#await room()}{@render chunkWait()}{:then m}{#key router.parts[1]}<m.default roomId={router.parts[1] ?? ''} />{/key}{:catch}{@render chunkError()}{/await}
{:else if router.module === 's'}
  <!-- Guest share view: a scoped share-link recipient has no account, so this
       route must bypass the login/onboarding gate entirely and render the
       single-session SharePage using the token captured from the URL fragment. -->
  {#await share() then [m, menuMod, confirmMod]}<m.default sessionId={router.parts[1] ?? ''} /><menuMod.default /><confirmMod.default />{:catch}{@render chunkError()}{/await}
{:else if ideCollabGuest}
  {#await ideGuest()}{@render chunkWait()}{:then [IdeGuestPage, menuMod, confirmMod]}<IdeGuestPage /><menuMod.default /><confirmMod.default />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'pair'}
  <!-- Phone pairing (pre-auth): the one-time code from the QR is the only
       credential until the person on the Mac approves this phone. -->
  {#await pair()}{@render chunkWait()}{:then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'bar'}
  <!-- Desktop shell's assistant bar panel (`otto-bar`): a transparent
       chromeless window, so it never renders the boot screens or the Shell —
       the bar handles signed-out/offline states itself. -->
  {#await barHost() then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'tray'}
  <!-- Desktop shell's menu-bar popover (`otto-tray`); same rules as the bar. -->
  {#await trayPage() then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'clipboard'}
  <!-- Desktop shell's clipboard-history panel (`otto-clipboard`): no sign-in. -->
  {#await clipPanel() then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if auth.phase === 'loading' && isEmbedded}
  <!-- The side-by-side pane boots under its host's loading cover: no second
       "Otto" splash inside the pane. -->
  <div class="boot" aria-busy="true"></div>
{:else if auth.phase === 'loading'}
  <div class="boot">
    <div class="boot-mark">Otto</div>
    <div class="boot-sub" role="status">Connecting to the Otto daemon…</div>
  </div>
{:else if auth.phase === 'offline'}
  <div class="boot">
    <div class="boot-mark">Otto</div>
    {#if !isTauri}
      <div class="boot-sub">Can’t reach Otto at <bdi dir="ltr">{daemonOrigin()}</bdi>.</div>
      <div class="boot-hint">Check the connection to that computer. Otto keeps trying in the background.</div>
    {:else if offlineLong}
      <div class="boot-sub">Otto can’t reach the daemon at <bdi dir="ltr">{daemonOrigin()}</bdi>.</div>
      <div class="boot-hint">
        Check the daemon log at <span class="mono">~/Library/Logs/Otto/ottod.log.YYYY-MM-DD</span>, then retry. Otto keeps trying in the background.
      </div>
    {:else}
      <div class="boot-sub">
        Starting the Otto daemon — first launch can take a few seconds…
      </div>
    {/if}
    {#if daemonDetail}
      <div class="boot-hint mono">{daemonDetail}</div>
    {/if}
    {#if daemonActionError}
      <div class="boot-hint boot-error" use:announceShown={{ text: daemonActionError, assertive: true }}>{daemonActionError}</div>
    {/if}
    <div class="boot-actions">
      <button class="btn primary" onclick={retryNow} disabled={retrying}>{retrying ? 'Retrying…' : 'Retry now'}</button>
      <button class="btn" onclick={openRemote}>Connect to another Otto…</button>
      {#if isTauri}
        <button class="btn" onclick={() => void runDaemonAction('restart')} disabled={daemonAction !== null}>
          {daemonAction === 'restart' ? 'Restarting…' : 'Restart daemon'}
        </button>
        {#if daemonMod?.installFailed(daemonReport)}
          <button class="btn" onclick={() => void runDaemonAction('reinstall')} disabled={daemonAction !== null}>
            {daemonAction === 'reinstall' ? 'Reinstalling…' : 'Reinstall daemon'}
          </button>
        {/if}
      {/if}
    </div>
  </div>
{:else if auth.phase === 'onboarding'}
  {#await onboarding()}{@render chunkWait()}{:then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if auth.phase === 'login'}
  {#await login()}{@render chunkWait()}{:then m}<m.default onremote={openRemote} />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'room-host'}
  <!-- Local authenticated host windows own their room lifecycle independently
       of the workspace shell. Remote guests still use the unprivileged route. -->
  {#await hostRoom()}{@render chunkWait()}{:then m}{#key router.parts[1]}<m.default roomId={router.parts[1] ?? ''} />{/key}{:catch}{@render chunkError()}{/await}
{:else}
  <!-- The permissions-failure strip lives in the shell (shell/CapsBanner),
       in flow above the status bar — never over the toolbar. -->
  {#await shell()}{@render chunkWait()}{:then m}<m.default />{:catch}{@render chunkError()}{/await}
{/if}

{#snippet chunkWait()}
  <div class="boot" aria-busy="true"></div>
{/snippet}

{#snippet chunkError()}
  <div class="boot">
    <div class="boot-mark">Otto</div>
    <div class="boot-sub" use:announceShown={{ text: 'Otto couldn’t finish loading.', assertive: true }}>Otto couldn’t finish loading.</div>
    <button class="btn primary" onclick={() => location.reload()}>Reload</button>
  </div>
{/snippet}

{#if Remote}
  <Remote onclose={() => (Remote = null)} />
{/if}

<Toasts />
<Announcer />

<style>
  .boot {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    background: var(--bg);
  }
  .boot-mark {
    font-size: var(--fs-hero);
    font-weight: 600;
    letter-spacing: -0.01em;
    color: var(--text);
  }
  .boot-sub {
    font-size: var(--fs-m);
    color: var(--text-dim);
    max-inline-size: 100%;
    padding-inline: 16px;
    text-align: center;
    overflow-wrap: anywhere;
  }
  .boot-hint {
    max-width: 420px;
    padding-inline: 24px;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .boot-error {
    color: var(--danger);
  }
  .boot-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
  }
</style>
