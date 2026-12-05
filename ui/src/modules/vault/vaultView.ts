import type { ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';

export const vaultView = {
  pageId: 'vault',
  actions: [
    { id: 'new-note', label: 'New note' },
    { id: 'daily-note', label: 'Daily note' },
    { id: 'right-panel', label: 'Note details' },
  ],
  defaultActions: ['new-note', 'right-panel'],
  views: [
    { id: 'note', label: 'Note' },
    { id: 'graph', label: 'Graph' },
    { id: 'search', label: 'Search' },
  ],
  fallbackView: 'note',
} satisfies ViewCustomization;
