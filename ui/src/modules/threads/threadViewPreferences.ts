import type { ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
import { threadsChrome } from './threadsChrome.svelte';

export const threadView = {
  pageId: 'threads',
  actions: [
    { id: 'new-thread', label: 'New thread' },
    { id: 'needs-you', label: 'Only what needs you' },
    { id: 'select-mode', label: 'Select threads' },
  ],
  // Select is in the filter menu; a person who pins it gets its button back.
  defaultActions: ['new-thread', 'needs-you'],
  views: [
    { id: 'inbox', label: 'All Inbox' },
    { id: 'needs', label: 'Only Needs You' },
    { id: 'grouped', label: 'Group by Project' },
  ],
  fallbackView: 'inbox',
} satisfies ViewCustomization;

export function isThreadActionPinned(id: string): boolean {
  return pagePrefs.pinnedActions(threadView.pageId, threadView.defaultActions).includes(id);
}

export function applyThreadDefaultView(): (() => void) | undefined {
  const view = pagePrefs.defaultView(threadView.pageId, '');
  // Respect the existing Group by project preference until a default is picked.
  if (!threadView.views.some(({ id }) => id === view)) return;
  threadsChrome.projectGroupingOverride = view === 'grouped';
  threadsChrome.setStatusFilter(view === 'needs' ? 'needs' : null);
  return () => {
    threadsChrome.projectGroupingOverride = null;
    threadsChrome.setStatusFilter(null);
  };
}
