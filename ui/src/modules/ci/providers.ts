// CI providers (docs/features/ci.md): the tools the CI page can show. The
// page shell (CiPage.svelte) is provider-neutral — title, the connection
// switcher, Add connection, the empty state — and renders the selected
// connection's provider console. Each entry brings its connections, its
// Add / Edit dialog and its console; the dialog and the console load as their
// own chunks. Two providers: Jenkins and Argo CD (DESIGN §8).
import type { Component } from 'svelte';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { Environment } from '../../lib/api/types';

/** What the shell reads of a provider's connection (a Jenkins controller, …);
 *  the provider's own console and dialog get the whole object back. */
export interface CiConnection {
  id: string;
  name: string;
  environment: Environment;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Lazy = () => Promise<{ default: Component<any> }>;

export interface CiProvider {
  id: string;
  /** Person-facing name: the switcher's hint, the Add form's Provider field. */
  label: string;
  icon: IconName;
  /** Its connections (the shell lists them all; a failure fails the page). */
  list: () => Promise<CiConnection[]>;
  /** The connections dialog: props { connections, startAdding, onchange, onclose }. */
  dialog: Lazy;
  /** The console: props { connections, selected, onselect, onmanage } and the
   *  `switcher` snippet it renders in its header. */
  console: Lazy;
}

export const ciProviders: readonly CiProvider[] = [
  {
    id: 'jenkins',
    label: 'Jenkins',
    icon: 'pipeline',
    list: () => import('../../lib/api/jenkins').then((m) => m.jenkinsApi.listControllers()),
    dialog: () => import('./jenkins/ControllersModal.svelte'),
    console: () => import('./jenkins/JenkinsConsole.svelte'),
  },
  {
    id: 'argocd',
    label: 'Argo CD',
    icon: 'helm',
    list: () => import('../../lib/api/argocd').then((m) => m.argocdApi.listConnections()),
    dialog: () => import('./argocd/ArgoConnectionsModal.svelte'),
    console: () => import('./argocd/ArgoConsole.svelte'),
  },
];

/** One connection of one provider, as the shell lists it. */
export interface CiEntry {
  provider: CiProvider;
  connection: CiConnection;
}

/** The selected entry: the remembered id when it still exists, else the first. */
export function pickEntry(entries: readonly CiEntry[], remembered: string | null): CiEntry | null {
  return entries.find((e) => e.connection.id === remembered) ?? entries[0] ?? null;
}
