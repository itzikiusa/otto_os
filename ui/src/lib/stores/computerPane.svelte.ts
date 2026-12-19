import { newId } from '../id';
import type { SavedComputer } from '../remoteComputer';
import { isEmbedded, isPopout, isDesktopApp } from '../desktop';
import { auth } from './auth.svelte';
import { phoneDevice } from './phoneDevice.svelte';
import { router } from '../router.svelte';

export type ComputerMode = 'sessions' | 'threads';
export type ComputerSelection = SavedComputer & {
  mode: ComputerMode;
  owner: string;
  name: string;
  instance: string;
  route: string;
};

// Only the signed-in desktop host may attach a child. Its choice is
// ephemeral, and never replaces the local API, workspace or route.
class ComputerPane {
  active = $state.raw<ComputerSelection | null>(null);

  get available() {
    return isDesktopApp && !isEmbedded && !isPopout && !document.documentElement.dataset.ottoPane &&
      !phoneDevice.isPairedPhone && !!auth.me && !auth.isImpersonating;
  }

  local() { this.active = null; }

  // Guard the interval while the native host's chunk is loading too.
  watch(mode: ComputerMode) {
    const active = this.forMode(mode);
    if (active && (!this.available || active.owner !== auth.me?.id || active.route !== router.parts.join('/'))) this.local();
  }
  release(mode: ComputerMode) { if (this.forMode(mode)) this.local(); }

  open(mode: ComputerMode, target: SavedComputer, name: string) {
    if (!this.available || !auth.me || !target.fingerprint) return;
    if (mode === 'threads' ? router.module !== 'threads' : router.module && router.module !== 'agents') return;
    this.active = { ...target, mode, name, owner: auth.me.id, instance: newId(), route: router.parts.join('/') };
  }

  forMode(mode: ComputerMode) {
    return this.active?.mode === mode ? this.active : null;
  }
}
export const computerPane = new ComputerPane();
