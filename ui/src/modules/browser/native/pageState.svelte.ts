// What each native page of this window reports, for the tab strip and the
// address bar. The part that drives the web views (pages.svelte.ts) loads with
// the first page shown. Until then this window holds no page, so there is
// nothing to act on: `driver` is null.
import { SvelteMap } from 'svelte/reactivity';
import type { PageDownload, PageSecurity } from '../../../lib/nativeBrowser';
import type { nativePages } from './pages.svelte';
import type { PageProblem } from './pageWords';

export interface NativePage {
  /** The page on screen. Not the one still loading. */
  url: string;
  /** Who opened this page, while it has no address of its own. */
  from?: string;
  title: string;
  loading: boolean;
  progress: number;
  back: boolean;
  forward: boolean;
  security: PageSecurity;
  zoom: number;
  icon?: string;
  problem: PageProblem | null;
  /** Local pages: the file changed while the person typed in the page. */
  changed: boolean;
  /** Local pages: the file is gone for now. */
  missing: boolean;
  /** Unloaded to save memory; the next visit restores it. */
  asleep: boolean;
}

class PageState {
  readonly pages = new SvelteMap<string, NativePage>();
  /** This window's downloads, newest first. */
  downloads: PageDownload[] = $state.raw([]);
  /** Set by pages.svelte.ts as it loads. */
  driver: typeof nativePages | null = null;

  get(id: string | null | undefined): NativePage | undefined {
    return id ? this.pages.get(id) : undefined;
  }
}

export const pageState = new PageState();
