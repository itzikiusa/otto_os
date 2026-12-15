import type { ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';

export const browserView = {
  pageId: 'browser',
  actions: [
    { id: 'mark', label: 'Mark' },
    { id: 'notes', label: 'Notes' },
    { id: 'reload', label: 'Reload' },
  ],
  defaultActions: ['mark', 'notes', 'reload'],
  views: [{ id: 'reader', label: 'Reader' }, { id: 'live', label: 'Live' }],
  fallbackView: 'live',
} satisfies ViewCustomization;

export function opensNewTabLive(embedded: boolean, liveCapable: boolean, automaticLive: boolean): boolean {
  if (embedded) return automaticLive;
  return liveCapable && pagePrefs.defaultView(browserView.pageId, automaticLive ? 'live' : 'reader') === 'live';
}
