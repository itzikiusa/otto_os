// CI providers (docs/features/ci.md): the tools the CI page can show. The
// page shell (CiPage.svelte) is provider-neutral — title, the connection
// switcher, Add connection, the empty state — and renders the selected
// connection's provider console. Each entry brings its connections, its
// Add / Edit dialog and its console; the dialog and the console load as their
// own chunks (all behind one import of providerChunks.ts). Two providers:
// Jenkins, Argo CD (DESIGN §8) and GitHub Actions.
import type { Component } from 'svelte';
import type { chunks } from './providerChunks';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { Environment } from '../../lib/api/types';

/** What the shell reads of a provider's connection (a Jenkins controller, …);
 *  the provider's own console and dialog get the whole object back. */
export interface CiConnection {
  id: string;
  name: string;
  /** null: the provider tags no environment (GitHub Actions: production is per deployment environment). */
  environment: Environment | null;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Lazy = () => Promise<{ default: Component<any> }>;

export interface CiProvider {
  id: string;
  /** Person-facing name: the switcher's hint, the Add form's Provider field. */
  label: string;
  icon: IconName;
  /** Each provider owns its connection list and can fail independently. */
  list: () => Promise<CiConnection[]>;
  /** The connections dialog: props { connections, startAdding, editId, onchange, onclose }. */
  dialog: Lazy;
  /** The console: props { connections, selected, onselect, onmanage } and the
   *  `switcher` snippet it renders in its header. */
  console: Lazy;
}

const load = () => import('./providerChunks');
const parts = (id: keyof typeof chunks) => ({
  list: () => load().then((m): Promise<CiConnection[]> => m.chunks[id].list()),
  dialog: () => load().then((m): ReturnType<Lazy> => m.chunks[id].dialog()),
  console: () => load().then((m): ReturnType<Lazy> => m.chunks[id].console()),
});

export const ciProviders: readonly CiProvider[] = [
  { id: 'jenkins', label: 'Jenkins', icon: 'pipeline', ...parts('jenkins') },
  { id: 'argocd', label: 'Argo CD', icon: 'helm', ...parts('argocd') },
  { id: 'github', label: 'GitHub Actions', icon: 'play', ...parts('github') },
];

export const listConnections = () => load().then((m) => m.listConnections(ciProviders));

/** Add connection asks which provider first (Jenkins, Argo CD or GitHub Actions). */
export const chooseProvider = (): Promise<CiProvider | undefined> => load().then((m) => m.chooseKind(ciProviders));

/** Without a provider, choose among editable saved connections first. */
export type CiDialog = { provider?: CiProvider; editId?: string; adding?: boolean };

/** One connection of one provider, as the shell lists it. */
export interface CiEntry {
  provider: CiProvider;
  connection: CiConnection;
  label?: string;
}

/** First visit opens the default. A missing remembered ID requires a new choice. */
export function pickEntry(entries: readonly CiEntry[], remembered: string | null): CiEntry | null {
  return (remembered ? entries.find((e) => e.connection.id === remembered) : entries[0]) ?? null;
}
