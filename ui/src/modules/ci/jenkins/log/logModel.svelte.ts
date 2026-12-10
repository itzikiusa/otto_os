// One build's structured log, loaded in three lazy levels (design §4.5,
// §11): the outline (stages; re-read while Jenkins writes the console or the
// daemon still downloads it — each read parses only the new bytes), a
// stage's blocks in pages, a block's formatted body, and the log's lines in
// windows of WINDOW lines (only the windows the person scrolls to, at most
// MAX_WINDOWS kept). Search and filter run in the daemon and come back in
// pages. Nothing here holds the whole log.
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { pollWhileVisible, type Poller } from '../../../../lib/poll';
import { loadErrorText } from '../../../../lib/loadError';
import { isAbortError } from '../../../../lib/api/client';
import type { JenkinsLogBlock, JenkinsLogLine, JenkinsLogOutline, JenkinsLogSearch, JenkinsLogFilter } from '../../../../lib/api/types';
import { logApi, type LogApi, type LogFilterQuery } from './logApi';
import type { BodyRow, StagePage } from './logRows';
import { renderBody } from './renderers';
import { ensureHljsLanguage } from '../../../../lib/hl';

export const WINDOW = 500;
export const MAX_WINDOWS = 200;
const PAGE = 500;
const HIT_PAGE = 200;

export interface SearchState {
  q: string;
  matchCase: boolean;
  count: number;
  hits: JenkinsLogSearch['hits'];
  next?: number;
  complete: boolean;
  loading: boolean;
  error: string;
}

export interface FilterState {
  key: string;
  query: LogFilterQuery;
  total: number;
  hits: JenkinsLogFilter['hits'];
  blocks: Map<number, JenkinsLogBlock>;
  next?: number;
  complete: boolean;
  loading: boolean;
  error: string;
}

export const filterKey = (f: LogFilterQuery): string => JSON.stringify(f);

/** Bumped when a highlighter grammar arrives, so code rows highlight again. */
export const hl = $state({ v: 0 });
const asked = new Set<string>();
export function wantLang(lang: string): void {
  if (asked.has(lang)) return;
  asked.add(lang);
  void ensureHljsLanguage(lang)
    .catch(() => false)
    .then(() => hl.v++);
}

export class LogModel {
  outline = $state.raw<JenkinsLogOutline | null>(null);
  error = $state('');
  readonly pages = new SvelteMap<number, StagePage>();
  readonly bodies = new SvelteMap<number, BodyRow[]>();
  readonly bodyErrors = new SvelteMap<number, string>();
  /** Oversized blocks the person asked to format anyway. */
  readonly forced = new SvelteSet<number>();
  /** Bumped when a window of lines arrives. */
  linesVersion = $state(0);
  search = $state.raw<SearchState | null>(null);
  filter = $state.raw<FilterState | null>(null);
  readonly api: LogApi;
  private windows = new Map<number, JenkinsLogLine[]>();
  private busy = new Set<string>();
  private ac = new AbortController();
  private searchAc: AbortController | null = null;
  private filterAc: AbortController | null = null;
  private poller: Poller | null = null;

  constructor(
    readonly controller: string,
    readonly job: string,
    readonly number: number,
  ) {
    this.api = logApi(controller, job, number);
  }

  /** Read the outline; again every second (paused while hidden) until it is final. */
  start(): void {
    if (this.poller || this.ac.signal.aborted) return;
    this.poller = pollWhileVisible((signal) => this.tick(signal), { ms: 1000, jitter: 0, signal: this.ac.signal });
  }

  /** Retry after a failure now. */
  retry(): void {
    if (this.poller) this.poller.now();
    else this.start();
  }

  dispose(): void {
    this.poller?.stop();
    this.poller = null;
    this.ac.abort();
    this.searchAc?.abort();
    this.filterAc?.abort();
  }

  private async tick(signal: AbortSignal): Promise<boolean> {
    try {
      const prev = this.outline;
      const next = await this.api.outline(signal);
      if (signal.aborted) return true;
      this.outline = next;
      this.error = '';
      if (prev) this.patchTail(prev, next);
      if (next.complete) {
        this.poller?.stop();
        this.poller = null;
      }
      return true;
    } catch (e) {
      if (signal.aborted || isAbortError(e)) return true;
      this.error = loadErrorText(e);
      return false;
    }
  }

  /** A running build grew: re-read only what is open at the tail. */
  private patchTail(prev: JenkinsLogOutline, next: JenkinsLogOutline): void {
    if (next.lines !== prev.lines) {
      // A window read before the log grew past it may have been cut short.
      for (const [w, lines] of this.windows) if (lines.length < WINDOW) this.windows.delete(w);
      this.linesVersion++;
    }
    const before = new Map(prev.stages.map((s) => [s.id, s]));
    for (const s of next.stages) {
      const p = before.get(s.id);
      const page = this.pages.get(s.id);
      if (!page || page.next !== undefined) continue;
      if (p && p.blocks === s.blocks && p.lines[1] === s.lines[1] && p.status === s.status) continue;
      void this.needPage(s.id, Math.max(0, page.list.length - 1), true);
    }
    if (this.search && !this.search.complete) void this.runSearch(this.search.q, this.search.matchCase);
    if (this.filter && !this.filter.complete) void this.runFilter(this.filter.query);
  }

  /** Load a stage's blocks from `offset` (the "more" row in view, or a running stage's tail). */
  async needPage(stage: number, offset: number, refresh = false): Promise<void> {
    const key = `p${stage}:${offset}`;
    const have = this.pages.get(stage);
    if (this.busy.has(key) || (!refresh && have && (have.next === undefined || have.next > offset))) return;
    this.busy.add(key);
    try {
      const r = await this.api.blocks(stage, offset, PAGE, this.ac.signal);
      const old = this.pages.get(stage)?.list ?? [];
      const list = old.slice(0, offset).concat(r.blocks);
      this.pages.set(stage, { list, total: r.total, next: r.next_offset });
      // An open body whose block grew (a running step) is read again.
      for (const b of r.blocks) {
        const was = old[offset + r.blocks.indexOf(b)];
        if (was && was.id === b.id && was.lines[1] !== b.lines[1] && this.bodies.has(b.id)) void this.needBody(b.id, true);
      }
    } catch (e) {
      if (!isAbortError(e)) this.error = loadErrorText(e);
    } finally {
      this.busy.delete(key);
    }
  }

  /** Load and render a block's body (`again`: re-read one already shown). */
  async needBody(block: number, again = false): Promise<void> {
    const key = `b${block}`;
    if (this.busy.has(key) || (!again && this.bodies.has(block))) return;
    this.busy.add(key);
    this.bodyErrors.delete(block);
    try {
      const body = await this.api.block(block, this.forced.has(block), this.ac.signal);
      this.bodies.set(block, await renderBody(body));
    } catch (e) {
      if (!isAbortError(e)) this.bodyErrors.set(block, loadErrorText(e));
    } finally {
      this.busy.delete(key);
    }
  }

  /** "Format anyway" on a block over the formatting cap. */
  formatAnyway(block: number): void {
    this.forced.add(block);
    this.bodies.delete(block);
    void this.needBody(block);
  }

  /** A line's text when its window is loaded (reactive on `linesVersion`). */
  line(i: number): JenkinsLogLine | undefined {
    void this.linesVersion;
    return this.windows.get(Math.floor(i / WINDOW))?.[i % WINDOW];
  }

  /** Load the window holding line `i`. */
  async needLines(i: number): Promise<void> {
    const w = Math.floor(i / WINDOW);
    const key = `w${w}`;
    if (this.windows.has(w) || this.busy.has(key)) return;
    this.busy.add(key);
    try {
      const r = await this.api.lines(w * WINDOW, WINDOW, this.ac.signal);
      this.windows.set(w, r.lines);
      // Keep memory bounded: the windows read longest ago go first.
      while (this.windows.size > MAX_WINDOWS) this.windows.delete(this.windows.keys().next().value!);
      this.linesVersion++;
    } catch (e) {
      if (!isAbortError(e)) this.error = loadErrorText(e);
    } finally {
      this.busy.delete(key);
    }
  }

  /** Search the whole log in the daemon (empty text clears it). */
  async runSearch(q: string, matchCase: boolean): Promise<void> {
    this.searchAc?.abort();
    if (!q) {
      this.search = null;
      return;
    }
    const ac = new AbortController();
    this.searchAc = ac;
    const prev = this.search?.q === q && this.search.matchCase === matchCase ? this.search : null;
    this.search = { q, matchCase, count: prev?.count ?? 0, hits: prev?.hits ?? [], complete: false, loading: true, error: '' };
    try {
      const r = await this.api.search(q, matchCase, 0, HIT_PAGE, ac.signal);
      if (ac.signal.aborted) return;
      this.search = { q, matchCase, count: r.count, hits: r.hits, next: r.next_offset, complete: r.complete, loading: false, error: '' };
    } catch (e) {
      if (ac.signal.aborted || isAbortError(e)) return;
      this.search = { ...this.search!, loading: false, error: loadErrorText(e) };
    }
  }

  /** The `k`th hit (0-based), loading further pages as needed. */
  async hitAt(k: number): Promise<SearchState['hits'][number] | undefined> {
    let s = this.search;
    while (s && k >= s.hits.length && s.next !== undefined) {
      const r = await this.api.search(s.q, s.matchCase, s.next, HIT_PAGE, this.searchAc?.signal);
      if (this.search !== s) return undefined;
      s = this.search = { ...s, count: r.count, hits: s.hits.concat(r.hits), next: r.next_offset, complete: r.complete };
    }
    return s?.hits[k];
  }

  /** Filter in the daemon (null clears it). */
  async runFilter(query: LogFilterQuery | null): Promise<void> {
    this.filterAc?.abort();
    if (!query) {
      this.filter = null;
      return;
    }
    const ac = new AbortController();
    this.filterAc = ac;
    const key = filterKey(query);
    this.filter = { key, query, total: 0, hits: [], blocks: new Map(), complete: false, loading: true, error: '' };
    try {
      const r = await this.api.filter(query, 0, PAGE, ac.signal);
      if (ac.signal.aborted) return;
      this.filter = { key, query, total: r.total, hits: r.hits, blocks: new Map(r.blocks.map((b) => [b.id, b])), next: r.next_offset, complete: r.complete, loading: false, error: '' };
    } catch (e) {
      if (ac.signal.aborted || isAbortError(e)) return;
      this.filter = { ...this.filter!, loading: false, error: loadErrorText(e) };
    }
  }

  async moreFilter(): Promise<void> {
    const f = this.filter;
    if (!f || f.next === undefined || this.busy.has('filter')) return;
    this.busy.add('filter');
    try {
      const r = await this.api.filter(f.query, f.next, PAGE, this.filterAc?.signal);
      if (this.filter !== f) return;
      const blocks = new Map(f.blocks);
      for (const b of r.blocks) blocks.set(b.id, b);
      this.filter = { ...f, total: r.total, hits: f.hits.concat(r.hits), blocks, next: r.next_offset, complete: r.complete };
    } catch (e) {
      if (!isAbortError(e) && this.filter === f) this.filter = { ...f, error: loadErrorText(e) };
    } finally {
      this.busy.delete('filter');
    }
  }
}
