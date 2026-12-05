import type { ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
import { KIND_LABEL } from './connectionRows';

export const connectionView = {
  pageId: 'connections',
  actions: [
    { id: 'import', label: 'Import' },
    { id: 'export', label: 'Export' },
    { id: 'refresh', label: 'Refresh' },
  ],
  defaultActions: [],
  views: [
    { id: 'all', label: 'All kinds' },
    { id: 'ssh', label: 'SSH' },
    { id: 'database', label: 'Databases' },
    { id: 'broker', label: 'Brokers' },
  ],
  fallbackView: 'all',
} satisfies ViewCustomization;

export function filterLabel(kind: string): string {
  return connectionView.views.find(({ id }) => id === kind)?.label ?? KIND_LABEL[kind as keyof typeof KIND_LABEL] ?? kind;
}
