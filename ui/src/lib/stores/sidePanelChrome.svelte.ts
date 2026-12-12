// What the page header's Side panel toggle (HeaderChrome, on every page) shares with
// the shell. Kept out of the rightPanel store so the entry chunk doesn't pull it in.
import { untrack } from 'svelte';

export type SidePanelAttention = { tone: 'error' | 'working' | 'warn' | 'subtle'; text: string };

class SidePanelChrome {
  /** Page headers currently hosting the toggle; the status bar keeps its own only while none does. */
  headerToggles = $state(0);
  /** The inline panel hosts the same toggle at the outer edge once mounted. */
  docked = $state(false);
  /** The tabs' live badges, registered by the shell (shell/sidePanelBadges). */
  badges = $state.raw<{ readonly attention: SidePanelAttention | null } | null>(null);
  claimHeaderToggle(): () => void {
    untrack(() => this.headerToggles++);
    return () => untrack(() => this.headerToggles--);
  }
}

export const sidePanelChrome = new SidePanelChrome();
