// What the CI page loads only when it needs it (bundle budget page:ci): every
// provider's connection list, connections dialog and console, and the Add
// connection kind chooser — behind ONE dynamic import of providers.ts, so the
// page chunk carries one preload entry instead of one per provider part.
import { confirmer } from '../../lib/confirm.svelte';

export const chunks = {
  jenkins: {
    list: () => import('../../lib/api/jenkins').then((m) => m.jenkinsApi.listControllers()),
    dialog: () => import('./jenkins/ControllersModal.svelte'),
    console: () => import('./jenkins/JenkinsConsole.svelte'),
  },
  argocd: {
    list: () => import('../../lib/api/argocd').then((m) => m.argocdApi.listConnections()),
    dialog: () => import('./argocd/ArgoConnectionsModal.svelte'),
    console: () => import('./argocd/ArgoConsole.svelte'),
  },
  github: {
    // GhaConnection has no environment tag: the shell reads none (its production is per environment, prod_pattern).
    list: () => import('../../lib/api/gha').then((m) => m.ghaApi.listConnections()).then((l) => l.map((c) => ({ ...c, environment: null }))),
    dialog: () => import('./github/GhaConnectionsModal.svelte'),
    console: () => import('./github/GhaConsole.svelte'),
  },
};

/** Add connection: which kind (then that provider's form opens). */
export async function chooseKind<T extends { id: string; label: string }>(providers: readonly T[]): Promise<T | undefined> {
  const { value } = await confirmer.choose('Which kind of connection?', {
    title: 'Add connection',
    options: providers.map((p) => ({ label: p.label, value: p.id, kind: 'normal' as const })),
  });
  return providers.find((p) => p.id === value);
}
