import { prepareDeepLink } from '../../lib/deepLinkOpen';
import { initialThreadId } from './threadNav.svelte';
import { revealThread } from './threadReveal';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { untrack } from 'svelte';
import { router } from '../../lib/router.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { threadInboxScope } from './historyBrowseState.svelte';
import { readInboxView, rememberInbox } from './threadInboxState';
import { threadsChrome } from './threadsChrome.svelte';
import { threads } from './threadsStore.svelte';

/** Run before pane reconciliation or sidebar effects. An explicit deep link
 *  still wins. Merely changing the workspace leaves the old route behind. */
export function useThreadInbox(): void {
  const scope = $derived(ws.currentId || ws.listSettled ? threadInboxScope(ws.currentId) : null);
  $effect.pre(() => {
    const key = scope;
    if (!key) return;
    untrack(() => {
      const prefs = threads.inbox;
      if (!prefs?.owner) return;
      const { onlyNeedsYou, ...view } = readInboxView(prefs.views?.[key]);
      threadsChrome.onlyNeedsYou = onlyNeedsYou;
      threads.projectFilters = view.projectFilters;
      if (prefs.owner === key) return;
      const prev = threads.focusedSessionId;
      Object.assign(threads, view);
      threads.newDraftMode = false;
      threadsChrome.threadReveal = null;
      threadsChrome.zoomedPaneId = null;
      if (prev && router.module === 'threads' && router.parts[1] === prev) {
        router.replace(view.focusedSessionId ? `threads/${view.focusedSessionId}` : 'threads');
      }
    });
  });

  // Reuse the store's debounced write and pagehide flush. Take a snapshot
  // before the workspace changes, never during teardown with the next id.
  $effect.pre(() => {
    const key = scope;
    if (!key) return;
    const view = {
      paneIds: [...threads.paneIds],
      focusedSessionId: threads.focusedSessionId,
      layoutMode: threads.layoutMode,
      sidebarSearch: threads.sidebarSearch,
      projectFilters: [...threads.projectFilters],
      onlyNeedsYou: threadsChrome.onlyNeedsYou,
      historyExpanded: threads.historyExpanded,
      workingExpanded: threads.workingExpanded,
      foldedFamilies: threads.foldedFamilies,
    };
    untrack(() => {
      threads.inbox = rememberInbox(threads.inbox, key, view);
      threads.save();
    });
  });
}

export function useThreadRoute(liveIds: () => string[], viewingArchive: () => boolean, showDraft: () => void): void {
  // Route sync: `#/threads`, `#/threads/<sessionId>` and `#/threads/new`
  // (the composer — the New session sheet's "Start a thread" link).
  let lastRoutedId: string | null = null;
  $effect(() => {
    // A kept-alive page can be revisited on exactly the same id after a
    // deletion on Agents. Validate that new visit again.
    if (router.module !== 'threads') {
      lastRoutedId = null;
      return;
    }
    const routeSessionId = router.parts[1] ?? null;
    if (routeSessionId === 'new') {
      lastRoutedId = null;
      showDraft();
      untrack(() => {
        threads.startNewThread({ workspaceId: ws.currentId });
        router.replace('threads');
      });
    } else if (routeSessionId && routeSessionId !== lastRoutedId) {
      lastRoutedId = routeSessionId;
      untrack(() => {
        // Resolve the thread's workspace first: a link from another workspace
        // (a phone QR) switches there instead of opening nothing. A remembered
        // route (the sidebar's resume point, the last route at launch) to a
        // thread deleted since goes quietly to the list.
        const forget = router.remembered ? () => {
          if (router.parts[1] !== routeSessionId) return;
          router.replace('threads');
          // The list then opens on the latest thread, as an arrival on #/threads does.
          const liveThreadIds = liveIds();
          if (threads.paneIds.length === 0 && liveThreadIds.length > 0) threads.selectThread(initialThreadId(liveThreadIds) ?? liveThreadIds[0], { syncRoute: false });
        } : undefined;
        if (forget && runtimeThreads.removed(routeSessionId)) return forget();
        void (async () => {
          // An older thread can fall outside the newest page. Keep the
          // exact row fetched by the deep link instead of reloading the list.
          if (threads.focusedSessionId === routeSessionId && (viewingArchive() || ws.archivedSessions.some(row => row.id === routeSessionId))) return;
          const found = runtimeThreads.get(routeSessionId) ? 'thread'
            : await prepareDeepLink(ws, routeSessionId, 'thread', forget, (id) => runtimeThreads.loadOne(id));
          if (!found || router.module !== 'threads' || router.parts[1] !== routeSessionId) return;
          const id = found === 'thread'
            ? runtimeThreads.get(routeSessionId)?.id
            : (await ws.ensureSession(routeSessionId))?.id;
          if (id && lastRoutedId === routeSessionId && router.module === 'threads' && router.parts[1] === routeSessionId &&
              (found === 'thread' || !!ws.getSession(id)) && threads.focusedSessionId !== id) {
            revealThread(id);
            threads.selectThread(id, { syncRoute: false });
          }
        })();
      });
    } else if (!routeSessionId) {
      lastRoutedId = null;
    }
  });
}
