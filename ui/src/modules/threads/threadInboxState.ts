import type { ThreadsLayoutMode } from './threadsStoreTypes';

/** One list controls the visible pane set. Don't give different splits
 *  incompatible filters, or globalize one workspace's selection. */
export interface ThreadInboxView {
  paneIds: string[];
  focusedSessionId: string | null;
  layoutMode: ThreadsLayoutMode;
  sidebarSearch: string;
  projectFilters: string[];
  onlyNeedsYou: boolean;
  historyExpanded: boolean;
  workingExpanded: boolean;
  foldedFamilies: Record<string, boolean>;
}

export type ThreadInboxPrefs = { owner: string; views: Record<string, ThreadInboxView> };

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((s): s is string => typeof s === 'string') : [];
}

/** Read old/partial prefs defensively. The previous flat prefs are inherited
 *  by the first workspace only, then retained in the usual saving path. */
export function readInboxView(value?: Partial<ThreadInboxView>): ThreadInboxView {
  const paneIds = [...new Set(strings(value?.paneIds))].slice(0, 4);
  const focused = value?.focusedSessionId;
  return {
    paneIds,
    focusedSessionId: focused && paneIds.includes(focused) ? focused : (paneIds[0] ?? null),
    layoutMode: value?.layoutMode === 'split' || value?.layoutMode === 'grid' ? value.layoutMode : 'single',
    sidebarSearch: typeof value?.sidebarSearch === 'string' ? value.sidebarSearch : '',
    projectFilters: strings(value?.projectFilters),
    onlyNeedsYou: value?.onlyNeedsYou === true,
    historyExpanded: value?.historyExpanded === true,
    workingExpanded: value?.workingExpanded !== false,
    foldedFamilies: Object.fromEntries(Object.entries(value?.foldedFamilies ?? {}).filter(([, v]) => typeof v === 'boolean')),
  };
}

export function rememberInbox(prefs: ThreadInboxPrefs | undefined, owner: string, view: ThreadInboxView): ThreadInboxPrefs {
  const views = Object.entries(prefs?.views ?? {}).filter(([key]) => key !== owner).slice(-15);
  views.push([owner, view]);
  return { owner, views: Object.fromEntries(views) };
}
