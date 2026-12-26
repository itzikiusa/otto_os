// History: which addresses the person opened, sent to the daemon once the page
// settled. Private tabs and local files are never passed in here; the daemon
// also drops addresses that carry a sign-in code (docs/contracts/api.md).
import { recordVisit } from '../../lib/api/browser';
import { withoutLogin } from '../../lib/webAddress';

export interface Visit { url: string; title?: string; retitle?: boolean }
type Send = (ws: string, visit: Visit) => Promise<unknown>;

interface Entry {
  ws: string;
  url: string;
  title: string;
  /** The title the daemon has; null: the visit itself was not sent yet. */
  sent: string | null;
  /** Pages that count in their title ("(3) Inbox") must not write forever. */
  retitles: number;
  timer: ReturnType<typeof setTimeout> | null;
}

const MAX_RETITLES = 2;
const withoutHash = (url: string): string => (/#[!/]/.test(url) ? url : url.replace(/#.*$/, ''));

export class Visits {
  private entries = new Map<string, Entry>();
  constructor(private send: Send, private wait = 1000) {}

  /** Tab `tab` shows `url` now. Repeats and later titles are welcome. */
  at(tab: string, ws: string, url: string, title = ''): void {
    if (!ws || !/^https?:\/\//i.test(url)) return;
    const name = title && title !== url ? title : '';
    url = withoutLogin(url);
    const entry = this.entries.get(tab);
    if (entry && entry.ws === ws && withoutHash(entry.url) === withoutHash(url)) {
      if (!name || name === entry.title) return;
      entry.title = name;
      if (entry.sent !== null && entry.retitles < MAX_RETITLES) this.later(entry);
      return;
    }
    // Left before it settled: it was still visited.
    if (entry) this.flush(entry);
    const next: Entry = { ws, url, title: name, sent: null, retitles: 0, timer: null };
    this.entries.set(tab, next);
    this.later(next);
  }

  forget(tab: string): void {
    const entry = this.entries.get(tab);
    if (entry) this.flush(entry);
    this.entries.delete(tab);
  }

  private later(entry: Entry): void {
    if (entry.timer) return;
    entry.timer = setTimeout(() => this.flush(entry), this.wait);
  }

  private flush(entry: Entry): void {
    if (entry.timer) clearTimeout(entry.timer);
    entry.timer = null;
    if (entry.sent === entry.title) return;
    const retitle = entry.sent !== null;
    if (retitle) entry.retitles++;
    entry.sent = entry.title;
    // History is a convenience: a failed write must not disturb browsing.
    void this.send(entry.ws, { url: entry.url, ...(entry.title && { title: entry.title }), ...(retitle && { retitle }) }).catch(() => undefined);
  }
}

export const visits = new Visits(recordVisit);
