import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
import type { K8sResourceKind } from '../../lib/api/types';
import { isKind } from './k8s-util';

export const clusterViewPrefs = {
  pageId: 'kubernetes',
  actions: [
    { id: 'refresh', label: 'Refresh' },
    { id: 'autorefresh', label: 'Auto-refresh' },
    { id: 'k9s', label: 'Open k9s' },
    { id: 'monitor', label: 'Monitor' },
  ],
  defaultActions: ['refresh', 'autorefresh', 'k9s'],
  views: [
    { id: 'deployments', label: 'Deployments' },
    { id: 'rollouts', label: 'Rollouts' },
    { id: 'pods', label: 'Pods' },
    { id: 'services', label: 'Services' },
    { id: 'events', label: 'Events' },
  ],
  fallbackView: 'pods',
} as const satisfies ViewCustomization;

export function arrivalKind(explicit: string): K8sResourceKind {
  if (isKind(explicit)) return explicit;
  const { pageId, fallbackView, views } = clusterViewPrefs;
  const preferred = pagePrefs.defaultView(pageId, fallbackView, views);
  return isKind(preferred) ? preferred : fallbackView;
}
