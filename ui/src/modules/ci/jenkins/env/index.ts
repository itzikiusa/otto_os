// The Environments tab's hook into the build page (builder jshell's
// buildTabs.ts): one line there —
//   { id: 'environments', label: 'Environments', load: () => import('./env/EnvironmentsTab.svelte'), show: hasEnvironments },
// A job with no linked repository has no tab. `LinkEditor` links a job that
// has none yet (the console's job ⋯ menu: "Link deploy repository…").
import { envStore } from './envStore.svelte';

export const hasEnvironments = (controller: string, job: string): boolean => envStore.hasLink(controller, job);
/** Links or presets were saved in another window. */
export const reloadEnvConfig = (controller: string): Promise<unknown> => envStore.loadConfig(controller, true);
export const loadLinkEditor = () => import('./LinkEditor.svelte');
