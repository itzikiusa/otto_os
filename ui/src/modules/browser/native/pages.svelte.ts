// The native web views this window holds: what each page reports, which one is
// on screen, and which idle ones may sleep. Module state, not a component's:
// the Browser page and the right panel both mount a `BrowserView` (the panel
// afresh on every panel-tab switch), and a page must keep its scroll, form and
// app state through that. Contract: docs/contracts/desktop.md.
import { nativeBrowser, nativeBrowserAvailable, type PageChord, type PageDownload, type PageEvent, type PageSecurity, type Rect } from '../../../lib/nativeBrowser';
import { browser, type OpenTab } from '../../../lib/stores/browser.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { withoutLogin } from '../../../lib/webAddress';
import { sameLiveUrl } from '../liveWebviews';
import { visits } from '../visits';
import { pageState, type NativePage } from './pageState.svelte';
import type { PageProblem } from './pageWords';
import { nextZoom, siteMemory } from './siteMemory';

/** Hidden this long, an idle tab is unloaded; it comes back where it was. */
export const SLEEP_AFTER_MS = 10 * 60_000;
/** More loaded pages than this: the longest hidden ones sleep earlier… */
export const MAX_LOADED = 6;
/** …but never one the person just left. */
const RECENT_MS = 30_000;
const CHECK_MS = 60_000;

/** What the view on screen does for its page. */
export interface PageHost {
  chord?(chord: PageChord): void;
  /** The page finished loading: its document is new. */
  loaded?(): void;
  /** Local pages only: open another file or address beside this one. */
  openFile?(path: string): void;
  closed?(): void;
}

/** What the window knows about a page and no view needs to draw. */
interface Held {
  ws: string;
  kind: 'web' | 'file';
  private: boolean;
  /** The page opened this tab itself: loading an address would cut its opener. */
  adopted: boolean;
  /** Where the web view is, or is going. '' = it has no web view. */
  target: string;
  /** Hidden since (ms), or null while on screen. */
  hiddenAt: number | null;
  /** The address this page's zoom was set for. */
  zoomedFor: string;
}

const blank = (url: string, title = ''): NativePage => ({
  url: '', title, loading: !!url, progress: 0, back: false, forward: false, security: 'none',
  zoom: 1, problem: null, changed: false, missing: false, asleep: false,
});

class NativePages {
  private pages = pageState.pages;
  private held = new Map<string, Held>();
  private hosts = new Map<string, PageHost>();
  private stop: (() => void) | null = null;
  /** Settles once this window hears its pages. */
  private listening: Promise<void> | null = null;
  private timer: Poller | null = null;

  get downloads(): PageDownload[] { return pageState.downloads; }
  set downloads(list: PageDownload[]) { pageState.downloads = list; }

  get(id: string | null | undefined): NativePage | undefined {
    return pageState.get(id);
  }

  /** Listen once for every view of this window. */
  private listen(): Promise<void> {
    if (this.listening || !nativeBrowserAvailable) return this.listening ?? Promise.resolve();
    this.listening = nativeBrowser.onPage((id, event) => this.on(id, event)).then((stop) => { this.stop = stop; });
    // Hidden windows too: that is when most pages are idle.
    this.timer = pollWhileVisible(() => this.rest(), { ms: CHECK_MS, hidden: CHECK_MS, immediate: false });
    return this.listening;
  }

  /** Tests, and nothing else: forget everything. */
  reset(): void {
    this.stop?.();
    this.timer?.stop();
    this.stop = this.timer = null;
    this.listening = null;
    this.pages.clear();
    this.held.clear();
    this.hosts.clear();
    this.downloads = [];
  }

  private patch(id: string, next: Partial<NativePage>): void {
    const page = this.pages.get(id);
    if (page) this.pages.set(id, { ...page, ...next });
  }

  /** The view that shows `id`, or holds its file tab. Returns the release. */
  host(id: string, host: PageHost): () => void {
    this.hosts.set(id, host);
    return () => { if (this.hosts.get(id) === host) this.hosts.delete(id); };
  }

  // ── Showing ─────────────────────────────────────────────────────────────

  /** Put web tab `tab` on screen at `rect`, loading it only when it does not
   *  show that address already. */
  async show(tab: OpenTab, rect: Rect): Promise<void> {
    const heard = this.listen();
    let held = this.held.get(tab.id);
    if (!held) {
      held = { ws: tab.workspace_id, kind: 'web', private: !!tab.private, adopted: false, target: '', hiddenAt: null, zoomedFor: '' };
      this.held.set(tab.id, held);
      this.pages.set(tab.id, { ...blank(tab.url, tab.title), icon: held.private ? undefined : siteMemory.icon(tab.url) });
    }
    held.hiddenAt = null;
    const url = tab.url;
    try {
      await heard; // a fast page's first events must not be missed
      if (this.held.get(tab.id) !== held) return;
      // With the `user:password@` it was typed with, this once.
      const full = browser.logins.take(tab.id, url);
      if (held.target && sameLiveUrl(held.target, url) && full === url) {
        try {
          await nativeBrowser.attach(tab.id, rect);
          return;
        } catch { /* its web view is gone: open it again below */ }
      } else if (held.target && held.adopted) {
        held.target = url;
        this.patch(tab.id, { problem: null, loading: true });
        await nativeBrowser.navigate(tab.id, full);
        await nativeBrowser.attach(tab.id, rect);
        return;
      }
      // A new web view is empty: the address it showed before is not on screen.
      const fresh = !held.target;
      held.target = url;
      held.adopted = false;
      this.patch(tab.id, { problem: null, loading: true, asleep: false, ...(fresh && { url: '', from: undefined }) });
      await nativeBrowser.openTab(tab.id, full, rect, { private: held.private });
    } catch (e) {
      if (this.held.get(tab.id) !== held) return;
      this.fail(tab.id, url, e);
    }
  }

  /** Put local page `id` on screen. Returns why it may read only itself. */
  async showFile(id: string, path: string, rect: Rect, neighbours: boolean): Promise<{ path: string; alone: 'wide' | 'downloaded' | 'shared' | null } | null> {
    const heard = this.listen();
    let held = this.held.get(id);
    if (!held) {
      held = { ws: '', kind: 'file', private: false, adopted: false, target: path, hiddenAt: null, zoomedFor: '' };
      this.held.set(id, held);
      this.pages.set(id, blank(path));
    }
    held.hiddenAt = null;
    try {
      await heard;
      if (this.held.get(id) !== held) return null;
      const at = await nativeBrowser.openFile(id, path, rect, neighbours);
      if (this.pages.get(id)?.problem?.reason === 'file') this.patch(id, { problem: null });
      return at;
    } catch (e) {
      if (this.held.get(id) === held) this.fail(id, path, e, 'file');
      return null;
    }
  }

  private fail(id: string, url: string, e: unknown, reason: 'other' | 'file' = 'other'): void {
    const held = this.held.get(id);
    if (held) held.target = '';
    const detail = typeof e === 'string' ? e : e instanceof Error ? e.message : '';
    let host = '';
    try { host = new URL(url).host; } catch { /* a path */ }
    this.patch(id, { loading: false, problem: { reason, url, host, detail, proceed: false } });
  }

  /** Off screen, still loaded. */
  hide(id: string): void {
    const held = this.held.get(id);
    if (held && held.hiddenAt === null) held.hiddenAt = Date.now();
    void nativeBrowser.hide(id);
  }

  close(id: string): void {
    if (!this.held.delete(id)) return;
    this.pages.delete(id);
    this.hosts.delete(id);
    visits.forget(id);
    void nativeBrowser.close(id);
  }

  /** Close the pages of tabs that are no longer open in workspace `ws`. Other
   *  workspaces keep theirs: the person comes back to them. */
  sweep(ws: string, open: ReadonlySet<string>): void {
    for (const [id, held] of [...this.held]) {
      if (held.kind === 'web' && held.ws === ws && !open.has(id)) this.close(id);
    }
  }

  /** Is this page loaded (not asleep, not failed before it started)? */
  loaded(id: string): boolean {
    return !!this.held.get(id)?.target;
  }

  // ── Actions ─────────────────────────────────────────────────────────────

  async back(id: string): Promise<void> {
    const page = this.pages.get(id);
    // A page that did not load is not in the history: "back" is the page
    // still behind the message.
    if (page?.problem && page.url) {
      this.settle(id, page.url);
      return;
    }
    await this.act(id, 'back');
  }

  /** Leave the message and show the page that is still loaded at `url`. */
  private settle(id: string, url: string): void {
    const held = this.held.get(id);
    if (held) held.target = url;
    this.patch(id, { problem: null, loading: false });
    if (held?.kind === 'web') browser.trackLiveNav(id, url, this.pages.get(id)?.title);
  }

  /** The tab is asked for another address than the one that failed: the message
   *  goes, and the view shows the new one. */
  moveOn(id: string, asked: string): void {
    const page = this.pages.get(id);
    if (page?.problem && !sameLiveUrl(page.problem.url || page.url, asked)) this.patch(id, { problem: null });
  }

  /** Load the page on screen again, signing in with what `full` carries. */
  async signIn(id: string, full: string): Promise<void> {
    this.patch(id, { problem: null, loading: true });
    try { await nativeBrowser.navigate(id, full); }
    catch (e) { this.fail(id, withoutLogin(full), e); }
  }

  /** Load the page again, or the address that failed. */
  async reload(id: string, fresh = false): Promise<void> {
    const page = this.pages.get(id);
    const problem = page?.problem;
    this.patch(id, { problem: null, changed: false, loading: true });
    if (problem && problem.reason !== 'crashed' && problem.url && this.held.get(id)?.kind === 'web') {
      if (this.loaded(id)) await nativeBrowser.navigate(id, problem.url);
      return; // not loaded: the view shows it again, which opens it
    }
    await this.act(id, fresh ? 'reload-fresh' : 'reload');
  }

  /** Past a certificate error, after the person said so. */
  async proceed(id: string, asked: PageProblem): Promise<void> {
    const problem = this.pages.get(id)?.problem;
    // The page failed at another address while the person was reading.
    if (!problem || problem.url !== asked.url || problem.reason !== asked.reason) return;
    this.patch(id, { problem: null, loading: true });
    const went = await this.act<boolean>(id, 'proceed', problem.url);
    if (!went && this.pages.get(id)?.problem === null) this.patch(id, { problem, loading: false });
  }

  async find(id: string, text: string, backwards = false): Promise<boolean> {
    return !!(await this.act<{ found: boolean }>(id, 'find', { text, backwards }))?.found;
  }

  async zoom(id: string, factor: number): Promise<void> {
    const page = this.pages.get(id);
    const held = this.held.get(id);
    if (!page || !held) return;
    this.patch(id, { zoom: factor });
    if (held.kind === 'web' && !held.private) siteMemory.setZoom(page.url || held.target, factor);
    await this.act(id, 'zoom', factor);
  }

  /** Run a page action. A failure is told once, in words, and answers undefined. */
  async act<T = unknown>(id: string, action: string, value: unknown = null, failed = 'Couldn’t do that on this page'): Promise<T | undefined> {
    try {
      return await nativeBrowser.act<T>(id, action, value);
    } catch (e) {
      if (this.held.has(id)) toasts.warn(failed, typeof e === 'string' ? e : e instanceof Error ? e.message : undefined);
      return undefined;
    }
  }

  // ── Sleeping ────────────────────────────────────────────────────────────

  /** Unload pages nobody looked at for a while. The shell refuses one that is
   *  playing, downloading, holding typed text, in a call or linked to another
   *  page; it stays loaded and is asked again later. */
  async rest(now = Date.now()): Promise<void> {
    const idle = [...this.held]
      .filter(([, h]) => h.kind === 'web' && !h.private && h.target && h.hiddenAt !== null)
      .sort((a, b) => a[1].hiddenAt! - b[1].hiddenAt!);
    let extra = [...this.held.values()].filter((h) => h.target).length - MAX_LOADED;
    for (const [id, held] of idle) {
      const hidden = now - (held.hiddenAt ?? now);
      if (hidden < SLEEP_AFTER_MS && !(extra > 0 && hidden >= RECENT_MS)) continue;
      const answer = await nativeBrowser.act<{ suspended: boolean; url?: string }>(id, 'suspend').catch(() => null);
      if (!answer?.suspended || this.held.get(id) !== held) continue;
      extra--;
      held.target = '';
      held.adopted = false;
      // Restored only for the address it slept at.
      if (answer.url) browser.trackLiveNav(id, answer.url);
      this.patch(id, { asleep: true, loading: false });
    }
  }

  // ── What pages report ───────────────────────────────────────────────────

  on(id: string, event: PageEvent): void {
    // The older side panel's tabs report here too; it handles them itself.
    const held = this.held.get(id);
    const page = this.pages.get(id);
    if (event.kind === 'download') { if (held) this.download(event); return; }
    if (!held || !page) return;
    const host = this.hosts.get(id);
    switch (event.kind) {
      case 'state': this.state(id, held, page, event); break;
      case 'committed': this.committed(id, held, event.url); break;
      case 'stayed': this.stayed(id, held, page, event.url); break;
      case 'icon':
        this.patch(id, { icon: event.icon });
        if (held.kind === 'web' && !held.private) siteMemory.setIcon(event.url || page.url, event.icon);
        break;
      case 'error':
        if (held.kind === 'web' && event.url) {
          held.target = event.url;
          browser.trackLiveNav(id, event.url);
        }
        this.patch(id, { loading: false, problem: { reason: event.reason, url: event.url, host: event.host, detail: event.detail, proceed: event.proceed } });
        break;
      case 'open':
        void this.openBeside(held, event.url, !!event.background);
        break;
      case 'adopted': this.adopt(held, event); break;
      case 'open-file': host?.openFile?.(event.path); break;
      case 'outside':
        toasts.warn('Otto kept this page in its folder', `It asked for ${event.path}, which is outside it. Open that file yourself to see it.`);
        break;
      case 'closed':
        if (held.kind === 'file') host?.closed?.();
        else void browser.closeTab(id).catch(() => undefined);
        break;
      case 'changed': this.patch(id, { changed: true }); break;
      case 'missing': this.patch(id, { missing: true }); break;
      case 'blocked':
        if (event.scheme === 'popup') toasts.warn('Otto blocked a pop-up', 'This page already has several windows open.');
        else toasts.warn('Otto did not open this link', `“${event.scheme}:” links belong to another app. Open the page in your default browser to use it.`);
        break;
      case 'chord': this.chord(id, event.chord, host); break;
    }
  }

  private state(id: string, held: Held, page: NativePage, e: Extract<PageEvent, { kind: 'state' }>): void {
    const done = page.loading && !e.loading;
    this.patch(id, {
      url: e.url || page.url, from: e.from, title: e.title, loading: e.loading && !page.problem, progress: e.progress,
      back: e.back, forward: e.forward, security: e.security,
      ...(done && { changed: false, missing: false }),
    });
    // While another address loads, `url` is still the page being left; and a
    // message about a failed address must not turn back into the old one.
    if (!e.loading && !page.problem && e.url) this.at(id, held, e.url, e.title);
    if (done && !page.problem) this.hosts.get(id)?.loaded?.();
  }

  private committed(id: string, held: Held, url: string): void {
    this.patch(id, { problem: null, missing: false, changed: false, url });
    if (held.kind !== 'web') return;
    this.at(id, held, url, '');
    const zoom = held.private ? 1 : siteMemory.zoom(url);
    if (held.zoomedFor === url) return;
    held.zoomedFor = url;
    if (zoom === (this.pages.get(id)?.zoom ?? 1)) return;
    this.patch(id, { zoom });
    void nativeBrowser.act(id, 'zoom', zoom).catch(() => undefined);
  }

  /** What was asked for brought no page. The tab is where it was. */
  private stayed(id: string, held: Held, page: NativePage, url: string): void {
    const here = url || page.url || 'about:blank';
    this.patch(id, { loading: false, url: here });
    if (held.kind !== 'web' || page.problem) return;
    held.target = here;
    browser.trackLiveNav(id, here, page.title || undefined);
  }

  /** The tab is at `url` now, by whatever way it got there. */
  private at(id: string, held: Held, url: string, title: string): void {
    if (held.kind !== 'web') return;
    held.target = url;
    browser.trackLiveNav(id, url, title || undefined);
    if (!held.private) visits.at(id, held.ws, url, title);
  }

  private async openBeside(held: Held, url: string, background: boolean): Promise<void> {
    try {
      if (held.private) browser.openPrivateTab(url, { background });
      else await browser.openLiveTab(url, { background });
    } catch (e) {
      toasts.warn('Couldn’t open the link in a new tab', e instanceof Error ? e.message : undefined);
    }
  }

  private adopt(held: Held, e: Extract<PageEvent, { kind: 'adopted' }>): void {
    // It asked for an address, but nothing is there yet: an empty page of its
    // opener, which may also write into it.
    const url = 'about:blank';
    const ws = held.ws || browser.workspaceId;
    this.held.set(e.tab, { ws, kind: 'web', private: !!e.private, adopted: true, target: url, hiddenAt: null, zoomedFor: '' });
    this.pages.set(e.tab, { ...blank(url), url, from: e.from });
    browser.adoptTab({ id: e.tab, workspace_id: ws, url, private: !!e.private });
  }

  private chord(id: string, chord: PageChord, host: PageHost | undefined): void {
    const zoom = this.pages.get(id)?.zoom ?? 1;
    switch (chord) {
      case 'zoom-in': case 'zoom-out': void this.zoom(id, nextZoom(zoom, chord === 'zoom-in' ? 1 : -1)); break;
      case 'zoom-reset': void this.zoom(id, 1); break;
      case 'reload': void this.reload(id); break;
      case 'back': void this.back(id); break;
      case 'forward': void this.act(id, 'forward'); break;
      default: host?.chord?.(chord);
    }
  }

  // ── Downloads ───────────────────────────────────────────────────────────

  private download(e: PageDownload & { kind: 'download' }): void {
    const { kind: _kind, ...next } = e;
    const before = this.downloads.find((d) => d.id === next.id);
    this.downloads = before ? this.downloads.map((d) => (d.id === next.id ? next : d)) : [next, ...this.downloads].slice(0, 50);
    if (before?.state === next.state) return;
    if (next.state === 'active' && !before) toasts.info('Downloading', next.name);
    if (next.state === 'done') {
      toasts.push('success', 'Downloaded', next.name, 8000, { action: { label: 'Show in Finder', run: () => this.reveal(next.id) } });
    }
    if (next.state === 'failed') toasts.error(`Couldn’t download ${next.name}`, next.detail || undefined);
  }

  async reveal(download: string): Promise<void> {
    try { await nativeBrowser.download(download, 'reveal'); }
    catch (e) { toasts.warn('Couldn’t show the file', typeof e === 'string' ? e : undefined); }
  }

  async cancel(download: string): Promise<void> {
    try { await nativeBrowser.download(download, 'cancel'); }
    catch { /* it ended first; its own event says how */ }
  }

  clearDownloads(): void {
    this.downloads = this.downloads.filter((d) => d.state === 'active');
  }
}

export const nativePages = new NativePages();
pageState.driver = nativePages;
