<script lang="ts">
  import { onMount, untrack } from 'svelte';
  // Boot flow: GET /meta → onboarding wizard | login | main shell.
  import Toasts from './lib/components/Toasts.svelte';
  import { toasts } from './lib/toast.svelte';
  import Announcer from './lib/components/Announcer.svelte';
  import { announceShown } from './lib/announce.svelte';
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
  import { isEmbedded, isDesktopApp, ottoPane } from './lib/desktop';
  import type * as DaemonStateMod from './modules/desktop/daemonState';
  import { loadPage, preloadRoute } from './shell/pages.svelte';
  import { daemonReads } from './lib/daemonReads';
  import { clearWorkspaceBootPrefetch, prefetchWorkspaceBoot } from './lib/stores/workspaceBootPrefetch';

  ui.applyTheme();

  // The shell (the whole app: ~every module + store) and the boot screens load
  // as their own chunks, on demand. The desktop's hidden, always-alive `bar`
  // and `tray` webviews render only BarHost / TrayPage, so they no longer parse
  // and compile the entire app — and start its global timers — at launch.
  // One promise per chunk, so re-renders never re-import.
  function once<T>(load: () => Promise<T>) {
    let pending: Promise<T> | undefined;
    return () => (pending ??= load().catch((e) => { pending = undefined; throw e; }));
  }
  let Remote = $state.raw<typeof import('./modules/settings/RemoteComputers.svelte').default | null>(null);
  async function openRemote(event: MouseEvent): Promise<void> {
    // WebKit does not focus a clicked button. Preserve the trigger through
    // a cold settings import so dismissing the sheet returns to it.
    (event.currentTarget as HTMLButtonElement).focus({ preventScroll: true });
    try {
      Remote = (await import('./modules/settings/RemoteComputers.svelte')).default;
    } catch {
      toasts.error('Couldn’t load remote computers', 'Check your connection and try again.');
    }
  }
  // Keep route changes out of the await block so the shell stays mounted.
  const shell = once(() => {
    void preloadRoute(untrack(() => router.parts)).catch(() => {});
    return import('./shell/App.svelte');
  });
  const onboarding = once(() => import('./modules/settings/Onboarding.svelte'));
  const login = once(() => import('./modules/settings/Login.svelte'));
  const room = once(() => import('./modules/rooms/RoomGuest.svelte'));
  const hostRoom = once(() => import('./modules/rooms/RoomHost.svelte'));
  const withGuestDialogs = <T,>(page: Promise<T>) => Promise.all([
    page,
    import('./lib/components/ContextMenu.svelte'),
    import('./lib/components/ConfirmDialog.svelte'),
  ]);
  const share = once(() => withGuestDialogs(import('./modules/share/SharePage.svelte')));
  const pair = once(() => import('./modules/phone/PairPage.svelte'));
  const ideGuest = once(() => withGuestDialogs(loadPage('ide')));
  const barHost = once(() => import('./modules/desktop/BarHost.svelte'));
  const trayPage = once(() => import('./modules/desktop/TrayPage.svelte'));
  const clipPanel = once(() => import('./modules/clipboard/ClipboardPanel.svelte'));

  // Capability-token IDE guest link (`#/ide?collab=<roomId>&token=<inviteToken>`):
  // invited teammates have no owner account, so bypass login/onboarding and
  // keep guest mode active even after IdePage strips the token query via replaceState.
  function hasIdeCollabInviteHash(): boolean {
    if (ottoPane || typeof window === 'undefined') return false;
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
  // A responding port can still belong to the daemon being replaced. Let
  // the local supervisor choose when to start the parallel HTTP batch.
  const supervised = isDesktopApp && !['bar', 'tray', 'clipboard', 's', 'room', 'pair'].includes(router.module) && !initialIdeGuest;
  let daemonReport = $state.raw<DaemonStateMod.DaemonReport | null>(null);
  let waitingForDaemon = $state(supervised);
  const starting = $derived(auth.phase === 'loading' || auth.phase === 'offline');
  let slowStart = $state(false);
  let stalledStart = $state(false);
  let supervisorFailure = $state(false);
  let refreshSupervisor: (() => Promise<void>) | undefined;
  // A supervised install can take up to 40 seconds. Keep the manual check
  // available on a long wait without suggesting a restart mid-update.
  const recovery = $derived(starting && (supervisorFailure || (waitingForDaemon ? stalledStart : slowStart && auth.phase === 'offline')));
  const progress = $derived(waitingForDaemon && daemonReport?.detail.startsWith('updating') ? 'Updating Otto…' : 'Opening your workspace…');
  $effect(() => {
    if (!starting) return;
    slowStart = false;
    stalledStart = false;
    const timer = setTimeout(() => slowStart = true, supervised ? 15_000 : 3_000);
    const stalled = supervised ? setTimeout(() => stalledStart = true, 45_000) : undefined;
    return () => { clearTimeout(timer); clearTimeout(stalled); };
  });

  function startBoot(retry = false) {
    if (auth.phase !== 'ready') {
      daemonReads.boot();
      const tok = getToken();
      // After a failed probe, resume discovery when auth succeeds. Repeating
      // four speculative reads per poll only adds load during an outage.
      if (!retry && tok && !['bar', 'tray', 's', 'room-host'].includes(router.module)) prefetchWorkspaceBoot(tok);
    }
    return auth.boot(retry);
  }
  $effect(() => {
    if (needsAuth && !waitingForDaemon) untrack(() => void startBoot());
  });
  // Arm the bounded startup-readiness warming window once the authenticated
  // shell mounts (or when standalone guest/desktop routes open) so fast UI
  // mounts never flash premature error banners while ottod / alt_loopback_base
  // finishes warming up.
  let armedReadyWarm = false;
  $effect.pre(() => {
    if (auth.phase === 'ready') {
      if (!armedReadyWarm) {
        armedReadyWarm = true;
        daemonReads.warming();
      }
    } else {
      armedReadyWarm = false;
    }
  });
  if (['bar', 'tray', 's', 'room', 'pair'].includes(router.module) || initialIdeGuest) {
    daemonReads.warming();
  }

  // Device telemetry is administrator opt-in. Capture no guest/member activity.
  $effect(() => {
    if (auth.phase !== 'ready' || !auth.isRoot) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    const module = untrack(() => router.module);
    // Auxiliary documents do not render a Navigator and can stay hidden
    // for hours. Their activity must not count as workspace navigation.
    if (isEmbedded || ottoPane || initialIdeGuest || ['tray', 'clipboard', 'bar', 'room-host', 'pair', 'room', 's'].includes(module)) return;
    void import('./lib/telemetryBoot').then(({ bootTelemetry }) => {
      if (!disposed) stop = bootTelemetry(module);
    });
    // Defer sidebar usage telemetry until after first paint / interactive boot.
    const navTimer = setTimeout(() => {
      if (!disposed) void import('./lib/stores/navUsage.svelte').then(({ navUsage }) => navUsage.load());
    }, 1200);
    return () => { disposed = true; clearTimeout(navTimer); stop?.(); };
  });

  // First launch installs + starts the daemon in the background; retry with
  // smooth adaptive backoff so startup attaches within ~100–400 ms across the
  // entire 0–5 s boot/migration window even without Rune supervisor events.
  const OFFLINE_RETRY_MS = [100, 150, 200, 300, 400, 500, 750, 1000, 1500, 2000] as const;
  $effect(() => {
    if (!needsAuth || auth.phase !== 'offline') return;
    clearWorkspaceBootPrefetch();
    if (waitingForDaemon) return;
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
        void startBoot(true).finally(() => {
          if (!stopped && auth.phase === 'offline') {
            clearWorkspaceBootPrefetch();
            schedule();
          }
        });
      }, delay);
    };
    schedule();
    return () => {
      stopped = true;
      if (timer !== null) clearTimeout(timer);
    };
  });

  // A failed `/auth/capabilities` read is retried with backoff inside the
  // store; a (re)connected events socket — the daemon answers again, maybe a
  // restarted one — retries at once (error-handling-1-05).
  let wasDisconnected = false;
  $effect(() => appLive.onConnection((up) => {
    if (!up || wasDisconnected) daemonReads.warming();
    wasDisconnected = !up;
    if (up) auth.noteConnected();
  }));

  // The desktop supervisor's diagnosis (error-handling-5-01): the shell
  // publishes `otto://daemon-state` while it installs/starts ottod. Keep the
  // last report so the offline screen says WHY (a wedged daemon, a refused
  // bootstrap) and offers the recovery the shell can do. A window opened
  // after the boot event asks for the status (which carries the last
  // diagnosis); on a first run with nothing installed it starts the daemon
  // (single-flight in the shell).
  onMount(() => {
    const syncIdeGuest = () => {
      if (!getToken() && hasIdeCollabInviteHash()) ideCollabGuest = true;
      else if (!router.module.startsWith('ide')) ideCollabGuest = false;
    };
    window.addEventListener('hashchange', syncIdeGuest);
    if (!supervised) {
      return () => window.removeEventListener('hashchange', syncIdeGuest);
    }
    let disposed = false;
    let stop: () => void = () => {};
    const withoutBridge = () => {
      if (!disposed) waitingForDaemon = false;
    };
    void import('./modules/desktop/daemonState').then(m => {
      if (disposed) return;
      const watch = m.watchDaemon(report => {
        const previous = daemonReport;
        daemonReport = report;
        supervisorFailure = m.installFailed(report) || (!report.healthy && /not answering after|^restart failed/i.test(report.detail));
        if (!report.healthy) {
          daemonReads.suspend();
          if (starting) {
            waitingForDaemon = true;
            auth.pauseColdBoot();
            clearWorkspaceBootPrefetch();
          }
          return;
        }
        if (previous?.healthy) return;
        daemonReads.resume();
        if (waitingForDaemon) waitingForDaemon = false;
        else if (starting) void auth.boot(true, true);
        else if (auth.phase === 'ready') window.dispatchEvent(new Event('otto:daemon-ready'));
      }, m.daemonSupervisor, withoutBridge);
      stop = watch;
      refreshSupervisor = watch.refresh;
    }).catch(withoutBridge);
    return () => {
      window.removeEventListener('hashchange', syncIdeGuest);
      disposed = true;
      stop();
    };
  });

  // "Retry now" is inert while its own attempt is in flight (the 2 s poll
  // already dedupes inside auth.boot, but the button gave no feedback).
  let retrying = $state(false);
  async function retryNow(): Promise<void> {
    if (retrying) return;
    retrying = true;
    try {
      if (waitingForDaemon) await refreshSupervisor?.();
      else await startBoot(true);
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
{:else if starting && !recovery && isEmbedded}
  {@render chunkWait()}
{:else if starting && !recovery}
  <div class="boot" data-testid="otto-starting">
    <img class="boot-logo" src="/otto-mark-64.png" width="52" height="52" alt="" />
    <div class="boot-mark">Otto</div>
    <div class="boot-sub boot-progress" use:announceShown={progress}>
      <span class="spinner" aria-hidden="true"></span>
      {progress}
    </div>
    {#if slowStart && waitingForDaemon}
      <button class="btn" onclick={retryNow} disabled={retrying}>{retrying ? 'Checking…' : 'Check again'}</button>
    {/if}
  </div>
{:else if recovery}
  <div class="boot">
    <div class="boot-mark">Otto</div>
    {#snippet retryButtons()}
      <button class="btn primary" onclick={retryNow} disabled={retrying}>{retrying ? 'Retrying…' : 'Retry now'}</button>
      {#if !ottoPane}<button class="btn" onclick={openRemote}>Connect to another Otto…</button>{/if}
    {/snippet}
    {#if isDesktopApp}
      {#await import('./modules/desktop/DaemonRecovery.svelte')}
        <div class="boot-sub" aria-busy="true">Connecting to the Otto daemon…</div>
      {:then recovery}
        <recovery.default {daemonReport} onretry={retryNow}>{@render retryButtons()}</recovery.default>
      {:catch}
        <div class="boot-sub" use:announceShown={{ text: 'Couldn’t load daemon controls.', assertive: true }}>Couldn’t load daemon controls.</div>
        <div class="boot-actions">{@render retryButtons()}</div>
      {/await}
    {:else}
      <div class="boot-sub" use:announceShown={{ text: `Can’t reach Otto at ${daemonOrigin()}.`, assertive: true }}>Can’t reach Otto at <bdi dir="ltr">{daemonOrigin()}</bdi>.</div>
      <div class="boot-hint">Check the connection to that computer. Otto keeps trying in the background.</div>
      <div class="boot-actions">{@render retryButtons()}</div>
    {/if}
  </div>
{:else if auth.phase === 'onboarding'}
  {#await onboarding()}{@render chunkWait()}{:then m}<m.default />{:catch}{@render chunkError()}{/await}
{:else if auth.phase === 'login'}
  {#await login()}{@render chunkWait()}{:then m}<m.default onremote={ottoPane ? undefined : openRemote} />{:catch}{@render chunkError()}{/await}
{:else if router.module === 'room-host'}
  <!-- Local authenticated host windows own their room lifecycle independently
       of the workspace shell. Remote guests still use the unprivileged route. -->
  {#await hostRoom()}{@render chunkWait()}{:then m}{#key router.parts[1]}<m.default roomId={router.parts[1] ?? ''} />{/key}{:catch}{@render chunkError()}{/await}
{:else}
  <!-- The permissions-failure strip lives in the shell (shell/CapsBanner),
       in flow above the status bar — never over the toolbar. -->
  {#await shell()}{@render chunkWait()}{:then m}
    <m.default restart={supervisorFailure ? 'failed' : daemonReport?.healthy === false ? 'pending' : undefined} onprobe={() => void refreshSupervisor?.()} />
  {:catch}{@render chunkError()}{/await}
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
  .boot-progress { display: flex; gap: var(--sp-3); align-items: center; }
  .boot-logo { border-radius: var(--radius-l); }
  .boot-mark {
    font-size: var(--fs-hero);
    font-weight: 600;
    letter-spacing: -0.01em;
    color: var(--text);
  }
  .boot-sub, .boot-hint {
    color: var(--text-dim);
    text-align: center;
    overflow-wrap: anywhere;
  }
  .boot-sub {
    font-size: var(--fs-m);
    max-inline-size: 100%;
    padding-inline: 16px;
  }
  .boot-hint {
    max-width: 420px;
    padding-inline: 24px;
    font-size: var(--fs-s);
  }
  .boot-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
  }
</style>
