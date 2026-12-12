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
