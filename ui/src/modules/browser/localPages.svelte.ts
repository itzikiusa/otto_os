// What the person decided about the local pages they have open. Held per tab
// AND exact path, never in a component: a component outlives the file it
// shows, and a yes to one page is not a yes to the next one in its place.
import { SvelteMap } from 'svelte/reactivity';

export interface LocalPageSay {
  /** The page may load the files beside it. */
  folder: boolean;
  /** The notice about its folder was put away. */
  told: boolean;
  /** The notice about module scripts was put away. */
  toldModules: boolean;
}
const NOTHING: LocalPageSay = { folder: false, told: false, toldModules: false };

class LocalPages {
  private said = new SvelteMap<string, { path: string; say: LocalPageSay }>();

  get(tab: string, path: string): LocalPageSay {
    const held = this.said.get(tab);
    return held?.path === path ? held.say : NOTHING;
  }
  /** Another path in the same tab starts from nothing. */
  set(tab: string, path: string, more: Partial<LocalPageSay>): void {
    this.said.set(tab, { path, say: { ...this.get(tab, path), ...more } });
  }
  /** The tab closed: opened again, the page asks again. */
  forget(tab: string): void { this.said.delete(tab); }
}

export const localPages = new LocalPages();
