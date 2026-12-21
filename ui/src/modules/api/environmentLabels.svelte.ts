import type { MenuItem } from '../../lib/contextmenu.svelte';
import { apiClient } from '../../lib/stores/apiClient.svelte';
import { connectionLabels } from '../../lib/connectionLabels';

// Reuse the API client's workspace resolution, including archived homes.
// Scope text is for display only. Production checks use the original name.
const labels = $derived.by(() => {
  const origins = apiClient.home.origins(apiClient.environments);
  return connectionLabels(apiClient.environments, row => origins.get(row.id));
});
export function environmentLabel(row: { id: string; name: string }) {
  return labels.get(row.id) ?? row.name;
}

export function environmentChoices(): MenuItem[] {
  const canEdit = apiClient.home.canEdit;
  return apiClient.environments.map((env) => ({
    label: environmentLabel(env),
    icon: env.is_active ? 'check' : 'dot',
    disabled: !canEdit,
    action: () => void apiClient.activateEnvironment(env.id),
  }));
}
