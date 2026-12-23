// The shell's one-shot global installers (architecture-2-05), installed once
// from App.svelte's onMount instead of as loose `$effect`s in the app root —
// where one stray reactive read used to re-run boot code (c14b1d5e). Returns
// one teardown for all of them (sign-out unmounts the shell).

import { badgeWriter, desktopBadgeSink } from '../lib/dockBadge';
import { desktopTrayStatusSink, trayStatusCounts, trayStatusWriter } from '../lib/trayStatus';
import { isEmbedded } from '../lib/desktop';
import { isDesktopApp, ui } from '../lib/stores/ui.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { notifications } from '../lib/stores/notifications.svelte';
import { availableModules } from '../lib/sidebar';
import { untrack } from 'svelte';
import { router } from '../lib/router.svelte';
import { lsGet, lsSet } from '../lib/storage';
import { LIGHT_HOME, lightMode } from '../lib/lightMode.svelte';
import { preloadRoute } from './pages.svelte';
import { checkOpenTabs } from './openTabsCheck';
import { LS_WS_RECENT, noteRecent, parseRecent } from './workspaceSwitch';
import { ws } from '../lib/stores/workspace.svelte';
import { triage } from './triage.svelte';
import { installPaletteSources, type PaletteDeps } from './paletteSources.svelte';
import { keyContext } from '../lib/keys';
import { selectAllInScope } from '../lib/selectall';
import { installFieldHistoryGuard } from '../lib/fieldHistory';
import { liveQuery } from '../lib/live';
import { agentRunsWorking } from '../lib/stores/agentRunsWorking.svelte';
import { runtimeWorking } from '../lib/stores/runtimeWorking.svelte';
import { workingNow } from '../lib/workingNow';
import { reloadAgentRuns, reloadThreadWork } from '../lib/stores/workResync';
import { registerBrowserView } from '../lib/browserPort';
import { registerSqlResults } from '../lib/sqlResultsPort';
import {
  registerIdeRuntimeBridge,
  registerPtyConversationView,
  registerRuntimeMentionMenu,
  registerRuntimeThreadView,
} from '../lib/runtimeThreadPort';

// ⌘A as a key press in a reading surface (a conversation's transcript): the
// browser-tab twin of the desktop Edit ▸ Select All route (lib/menu.ts).
keyContext.selectAll = selectAllInScope;
// Hosts that embed the Browser view (Threads' inspector) load it through the port.
registerBrowserView(() => import('../modules/browser/BrowserView.svelte'));
// Hosts that embed one Threads conversation (Personal Agents, IDE Agent dock).
registerRuntimeThreadView(() => import('../modules/threads/runtime/EmbeddedRuntimeThread.svelte'));
registerPtyConversationView(() => import('../modules/agents/conversation/ConversationView.svelte'));
registerRuntimeMentionMenu(() => import('../modules/threads/runtime/RuntimeMentionMenu.svelte'));
registerIdeRuntimeBridge(async () => (await import('../modules/threads/runtime/ideRuntimeBridge.svelte')).ideRuntimeBridge);
// Hosts that run SQL outside the DB Explorer (the IDE's .sql files): its grid and pre-run confirm.
registerSqlResults(
  () => import('../modules/database/ResultsGrid.svelte'),
  async () => (await import('../modules/database/destructive-gate')).confirmRun,
);

/** After the shell starts: past the first page's own requests on a slow start too. */
const FACTORY_BADGE_DELAY_MS = 6_000;

export function installShell(deps: PaletteDeps): () => void {
  let disposed = false, stopWork: (() => void) | undefined, stopFactory: (() => void) | undefined, stopPlan: (() => void) | undefined, stopFacts: (() => void) | undefined;
  void import('../lib/stores/workAttention.svelte').then(({ workAttention }) => {
    if (!disposed) stopWork = workAttention.install();
  }, () => { /* keep raw notices available when offline */ });
  // The Factory badge's two reads and the sidebar's facts (plan limit, commits
  // to pull, open connections) wait until the first page has loaded.
  const factoryTimer = setTimeout(() => {
    void import('../lib/stores/factoryNeedsLive.svelte').then(({ installFactoryNeeds }) => {
      if (!disposed) stopFactory = installFactoryNeeds();
    }, () => { /* no badge until the next start */ });
    if (!isEmbedded) void import('../lib/stores/planLeftLive.svelte').then(({ installPlanLeft }) => {
      if (!disposed) stopPlan = installPlanLeft();
    }, () => { /* no number until the next start */ });
    if (!isEmbedded) void import('../lib/stores/sidebarFactsLive.svelte').then(({ installSidebarFacts }) => {
      if (!disposed) stopFacts = installSidebarFacts();
    }, () => { /* Git and Connections say it once opened */ });
  }, FACTORY_BADGE_DELAY_MS);
  const stopPalette = installPaletteSources(deps);
  const stopBadge = $effect.root(() => {
    // Dock badge = sessions waiting on you (A1). Once per window; the shell
    // command honours the main or oldest surviving workspace. Sign-out → 0.
    if (!isDesktopApp || isEmbedded) return;
    const badge = badgeWriter(desktopBadgeSink);
    $effect(() => badge.set(ws.needsYouCount));
    return () => badge.flush(0);
  });
  const stopThreads = $effect.root(() => {
    // The structured threads behind "N working" and "waiting on you", and the
    // personal agents' runs: one background read each, again after a
    // reconnect; the event routes keep them (lib/events/routes/shell.ts).
    $effect(() => {
      if (auth.phase !== 'ready' || !auth.me?.id) return;
      const q = liveQuery({ run: reloadThreadWork, on: [], fallbackMs: 60_000, hidden: 'pause' });
      return () => {
        q.stop();
        runtimeWorking.reset();
      };
    });
    $effect(() => {
      if (auth.phase !== 'ready' || !auth.me?.id || !auth.can('scheduled_tasks', 'view')) return;
      const q = liveQuery({ run: reloadAgentRuns, on: [], fallbackMs: 60_000, hidden: 'pause' });
      return () => {
        q.stop();
        agentRunsWorking.reset();
      };
    });
  });
  const stopTrayStatus = $effect.root(() => {
    // Menu-bar glyph & tooltip: driven from the primary app window so the
    // tray popover WebView stays unbuilt until first click. Unmount → (0, 0).
    if (!isDesktopApp || isEmbedded) return;
    const status = trayStatusWriter(desktopTrayStatusSink);
    $effect(() => {
      if (auth.phase !== 'ready') return;
      const counts = trayStatusCounts({
        running: workingNow().listed,
        notices: notifications.displayed,
        approvalsCount: triage.activeApprovals.length,
      });
      status.set(counts.running, counts.needsYou);
    });
    return () => status.flush(0, 0);
  });
  const stopKnown = $effect.root(() => {
    // A sidebar module counts as "known" only once this user can open it, so
    // one granted later is still placed and surfaced like a new one.
    $effect(() => {
      if (auth.phase !== 'ready' || !auth.me || auth.capabilitiesError) return;
      // Unscoped: the phone's light version must not make the other modules
      // look "new" (and re-surface ones the person hid) when it is switched off.
      const ids = availableModules((f) => auth.can(f, 'view'), [], { unscoped: true }).map((m) => m.id);
      untrack(() => ui.noteSidebarAvailable(ids));
    });
  });
  // The phone's light version lands on Threads (lib/lightMode.svelte.ts): the
  // bare route (opening the app, a home-screen launch) would be Agents.
  const stopLight = $effect.root(() => {
    $effect(() => {
      if (lightMode.active && router.parts.length === 0) untrack(() => router.replace(LIGHT_HOME));
    });
    // Switching changes the page the SAME route shows ("Open the full app" on
    // the gate): no navigation runs, so the router's prepare hook never loads
    // that page's chunk — load it here (a page already in is a no-op).
    $effect(() => {
      void lightMode.active;
      untrack(() => void preloadRoute(router.parts));
    });
  });
  // Per workspace: the modules' resume points (router) and the switcher's
  // recently used list (workspaceSwitch.ts).
  const stopRecent = $effect.root(() => {
    $effect(() => {
      if (!ws.listSettled) return;
      const id = ws.currentId;
      untrack(() => {
        router.setResumeScope(id);
        if (id) lsSet(LS_WS_RECENT, JSON.stringify(noteRecent(parseRecent(lsGet(LS_WS_RECENT)), id)));
      });
    });
  });
  // Tabs whose session is gone close when the window comes back (tabSweep.ts).
  const onReturn = (): void => {
    if (document.visibilityState === 'visible') checkOpenTabs();
  };
  window.addEventListener('focus', onReturn);
  document.addEventListener('visibilitychange', onReturn);
  const stopFieldHistory = installFieldHistoryGuard();
  return () => {
    stopFieldHistory();
    window.removeEventListener('focus', onReturn);
    document.removeEventListener('visibilitychange', onReturn);
    stopRecent();
    stopLight();
    stopKnown();
    stopTrayStatus();
    stopThreads();
    stopBadge();
    disposed = true;
    stopWork?.();
    clearTimeout(factoryTimer);
    stopFactory?.();
    stopPlan?.();
    stopFacts?.();
    stopPalette();
  };
}
