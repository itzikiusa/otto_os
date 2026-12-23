// The IDE page follows what other windows and devices change (ws.md § `resource_changed`):
// run configurations and the project environment, SDK installs, IDE plugins, debug
// sessions. Every read here is quiet: no loading state, and a failed one keeps what is shown.
// Files, runs and the security report have their own (ideCleanTabWatch, ideServicesLive,
// IdeSecurityPage).

import { usePageActive } from '../../../lib/pageActive.svelte';
import { useResourceSync } from '../../../lib/resourceSync.svelte';
import { ide } from '../ideStore.svelte';

/** Call once from the IDE page. */
export function useIdeLive(): void {
  useResourceSync({
    kinds: ['ide_run_config'],
    // `fast` reads the saved ones only. Once this window has read everything (or shows the
    // environment), a new variable or SDK changes the effective environment too: read it all.
    refetch: () => {
      if (!ide.hasTarget) return;
      const full = ide.environmentsOpen || ide.envState.envFullLoaded;
      return ide.loadEnvironments(full ? { quiet: true } : { mode: 'fast', quiet: true });
    },
  });
  useResourceSync({
    kinds: ['ide_toolchain'],
    refetch: () => (ide.hasTarget && (ide.toolchainsOpen || ide.toolchains.length > 0)
      ? ide.loadToolchains({ includeCatalog: ide.toolchainsOpen, quiet: true })
      : undefined),
  });
  useResourceSync({
    kinds: ['ide_plugin'],
    refetch: () => (ide.pluginsOpen || ide.plugins.length > 0 || ide.pluginCatalog.length > 0 ? ide.loadPlugins(true) : undefined),
  });
}

/** Call from a panel that lists debug sessions; `visible`: is it on screen. */
export function useDebugSessionSync(visible: () => boolean): void {
  const isPageActive = usePageActive();
  useResourceSync({
    kinds: ['ide_debug_session'],
    ignoreOwn: true,
    active: () => isPageActive() && visible(),
    refetch: () => ide.debugHub.followOthers(),
  });
}
