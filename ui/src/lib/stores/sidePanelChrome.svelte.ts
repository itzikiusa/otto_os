// What the page header's Side panel toggle (HeaderChrome, on every page) shares with
// the shell. Kept out of the rightPanel store so the entry chunk doesn't pull it in.
import { untrack } from 'svelte';

export type SidePanelAttention = { tone: 'error' | 'working' | 'warn' | 'subtle'; text: string };

class SidePanelChrome {
  /** A drawer can replace a drawer in one tick. Release only our own claim. */
  private counts = $state({ trail: 0, panel: 0 });
  get docked(): boolean { return this.counts.panel > 0; }
  get headerToggles(): number { return this.counts.trail; }
  /** The tabs' live badges, registered by the shell (shell/sidePanelBadges). */
  badges = $state.raw<{ readonly attention: SidePanelAttention | null } | null>(null);
  claim(part: 'panel' | 'trail'): () => void {
    untrack(() => this.counts[part]++);
    return () => untrack(() => this.counts[part]--);
  }
}

export const sidePanelChrome = new SidePanelChrome();
