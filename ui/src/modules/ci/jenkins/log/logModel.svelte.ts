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
import { buildStem, logApi, type LogApi, type LogFilterQuery, type LogSource } from './logApi';
import { logViewKey } from './logViewState.svelte';
import { tailPatches, type BodyRow, type StagePage } from './logRows';
import { scanTerminalLinks } from '../../../../lib/components/terminalLinks';
import { getCachedPathLink, resolvePathLinksBatch } from '../../../../lib/pathLinks/open';
import { fetchNamedIdeProjectsFromServer, loadNamedIdeProjectsLocal, normalizeProjectPath } from '../../../../lib/ideProjectsModel';
import { normalizeRemote } from '../../../../lib/jenkins/replayModel';
import { git } from '../../../../lib/stores/git.svelte';
import { renderBody } from './renderers';
import { ensureHljsLanguage } from '../../../../lib/hl';
import {
  computeResumedStartOffset,
  createReconnectOffsetMarker,
  resolveLogSourceBinding,
  type AttemptRevisionBinding,
  type ReconnectOffsetMarker,
} from '../../p5InsightsModel';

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

const kept = new Map<string, LogModel>();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => kept.clear());

/** The log `source` names: a finished one seen lately (the last 30) comes back whole, with no read. */
export function logModelFor(source: Pick<LogSource, 'key' | 'api' | 'remote' | 'stem' | 'binding'>): LogModel {
  const cached = kept.get(source.key);
  if (!cached) return new LogModel(source);
  // The outline can be primed before Jenkins supplies the build revision.
  if (source.binding) cached.setBinding(source.binding);
  return cached;
}

/** A Jenkins build is being opened on its Log tab: read its outline beside the build (the view takes this model when it mounts). */
export function primeJenkinsLog(controller: string, job: string, n: number): void {
  const m = logModelFor({ key: logViewKey(controller, job, n), api: logApi(controller, job, n), stem: buildStem(job, n) });
  kept.set(m.key, m);
  m.prime();
}

/** Its view unmounted: a finished log is kept, any other stops. */
export function releaseLog(m: LogModel): void {
  kept.delete(m.key);
  if (!m.outline?.complete || m.error) return m.dispose();
  kept.set(m.key, m);
  while (kept.size > 30) kept.delete(kept.keys().next().value!);
}

export class LogModel {
  outline = $state.raw<JenkinsLogOutline | null>(null);
  private outlineError = $state('');
  private failed = new SvelteMap<string, { error: string; retry: () => void }>();
  get error(): string {
    return this.outlineError || this.failed.values().next().value?.error || '';
  }
  readonly pages = new SvelteMap<number, StagePage>();
  readonly bodies = new SvelteMap<number, BodyRow[]>();
  readonly bodyErrors = new SvelteMap<number, string>();
  /** Oversized blocks the person asked to format anyway. */
  readonly forced = new SvelteSet<number>();
  /** Bumped when a window of lines arrives. */
  linesVersion = $state(0);
  /** Set when a streaming log reconnects after a transient failure (OT-25.17). */
  reconnectMarker = $state.raw<ReconnectOffsetMarker | null>(null);
  search = $state.raw<SearchState | null>(null);
  filter = $state.raw<FilterState | null>(null);
  /** The job's repository when it is open as an IDE project: file:line references in the log open there. */
  repoRoot = $state<string | null>(null);
  /** Bumped when a batch of file references is resolved. */
  private linkRev = $state(0);
  private repoAsked = false;
  private pendingLinks = new Set<string>();
  readonly key: string;
  readonly api: LogApi;
  private readonly remote?: string;
  private binding: AttemptRevisionBinding;
  private windows = new Map<number, JenkinsLogLine[]>();
  private busy = new Set<string>();
  private dirtyBodies = new Set<number>();
  private outlineRead = 0;
  private ac = new AbortController();
  private searchAc: AbortController | null = null;
  private filterAc: AbortController | null = null;
  private poller: Poller | null = null;
  private priming = false;
  /** Outline reads in a row that found nothing new. */
  private quiet = 0;
  /** The build waits for an input step: its log is read at most once a minute. */
  private slow = false;
  private pagePaused = false;

  constructor(source: Pick<LogSource, 'key' | 'api' | 'remote' | 'stem' | 'binding'>) {
    this.key = source.key;
    this.api = source.api;
    this.remote = source.remote;
    this.binding = resolveLogSourceBinding({ key: source.key, stem: source.stem, binding: source.binding });
  }

  setBinding(binding: AttemptRevisionBinding): void {
    this.binding = binding;
  }

  /** Pause/resume polling when the kept-alive CI page leaves/returns to view. */
  setPaused(paused: boolean): void {
    this.pagePaused = paused;
    this.poller?.setPaused?.(paused);
  }

  /** Read the outline; again every second while it grows (paused while hidden) until it is final. */
  start(): void {
    if (this.poller || this.ac.signal.aborted || this.outline?.complete) return;
    const delay = (): number => this.delay();
    this.poller = pollWhileVisible((signal) => this.tick(signal), { get ms() { return delay(); }, jitter: 0, signal: this.ac.signal, immediate: !this.outline && !this.priming });
    if (this.pagePaused) this.poller.setPaused?.(true);
  }

  /** One outline read, no polling (`primeJenkinsLog`): what the daemon has now (`kept=1`); the polls after it are plain. */
  prime(): void {
    if (this.outline || this.priming || this.poller) return;
    this.priming = true;
    void this.tick(this.ac.signal, true).finally(() => (this.priming = false));
  }

  /** 1 s while the log grows; a quiet log is read less and less often (8 s at most, 60 s while the build waits for input). */
  delay(): number {
    return Math.min(this.slow ? 60_000 : 8_000, 1000 * 2 ** Math.max(0, this.quiet - 2));
  }

  /** The build waits (or no longer waits) for an input step; an answer reads the log at once. */
  setSlow(on: boolean): void {
    if (this.slow === on) return;
    this.slow = on;
    if (on) return;
    this.quiet = 0;
    this.poller?.now({ background: true });
  }

  /** The job's checkout remotes (the provider's, else its git blocks), matched to a registered repo open as an IDE project. */
  private async findRepo(): Promise<void> {
    this.repoAsked = true;
    try {
      const found = this.remote ? [this.remote] : (await this.api.filter({ kind: 'git' }, 0, 500, this.ac.signal)).blocks.map((b) => b.fields?.remote);
      const remotes = new Set(found.filter((r): r is string => typeof r === 'string' && r !== '').map(normalizeRemote));
      if (!remotes.size) return;
      await git.loadAllRepos();
      const open = ((await fetchNamedIdeProjectsFromServer().catch(() => null)) ?? loadNamedIdeProjectsLocal()).flatMap((p) => [p.primaryRoot, ...p.folders]).map(normalizeProjectPath);
      const repo = git.allRepos.find((r) => {
        const path = normalizeProjectPath(r.path);
        return r.remote_url && remotes.has(normalizeRemote(r.remote_url)) && open.some((p) => path === p || path.startsWith(`${p}/`));
      });
      if (repo && !this.ac.signal.aborted) this.repoRoot = repo.path.replace(/\/+$/, '');
    } catch {
      // No repo: the references stay text.
    }
  }

  /**
   * The file:line references in `text` that name a file of the job's repo, with
   * the IDE route each opens. One not resolved yet is asked for (in one batch
   * with the other rows'); until then, or when it is not there, it stays text.
   * A path in the agent's workspace (`…/workspace/<job>/src/a.go`) is read
   * from the repo's root.
   */
  fileLinks(text: string): { start: number; end: number; route: string }[] {
    const root = this.repoRoot;
    if (!root) return [];
    void this.linkRev;
    const out: { start: number; end: number; route: string }[] = [];
    for (const l of scanTerminalLinks(text)) {
      if (l.kind !== 'file' || !l.path) continue;
      const rel = l.path.replace(/^\/.*?\/workspace\/[^/]+\//, '');
      const hit = getCachedPathLink(rel, { cwd: root });
      if (!hit) this.askLink(rel, root);
      else if (hit.exists && !hit.is_dir && hit.path?.startsWith(`${root}/`)) {
        const q = new URLSearchParams({ root, file: hit.path, ...(l.line ? { line: String(l.line) } : {}) });
        out.push({ start: l.start, end: l.end, route: `ide?${q}` });
      }
    }
    return out;
  }

  private askLink(path: string, root: string): void {
    if (this.pendingLinks.has(path)) return;
    this.pendingLinks.add(path);
    if (this.pendingLinks.size > 1) return;
    setTimeout(() => {
      const batch = [...this.pendingLinks];
      this.pendingLinks.clear();
      void resolvePathLinksBatch(batch, { cwd: root }).then(() => this.linkRev++, () => {});
    }, 50);
  }

  /** Retry after a failure now. */
  retry(): void {
    // A finished log has no poller. Retry the missing rows directly,
    // keeping their errors visible until those reads succeed.
    for (const read of [...this.failed.values()]) read.retry();
    if (this.outline && !this.outlineError) return;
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

  private async tick(signal: AbortSignal, kept = false): Promise<boolean> {
    const read = ++this.outlineRead;
    try {
      const prev = this.outline;
      const wasDisconnected = !!this.outlineError;
      const next = await this.api.outline(signal, kept);
      if (signal.aborted || read !== this.outlineRead) return true;
      if (wasDisconnected && prev) {
        const resumedStart = computeResumedStartOffset(
          prev.fetched,
          next.fetched,
          (next as { resumed_offset?: number }).resumed_offset,
        );
        this.reconnectMarker = createReconnectOffsetMarker(
          this.binding,
          prev.fetched,
          resumedStart,
          prev.lines,
        );
      }
      this.quiet = prev && prev.lines === next.lines && prev.fetched === next.fetched ? this.quiet + 1 : 0;
      this.outline = next;
      this.outlineError = '';
      // Its checkout may be read only later on a running build: asked again once it ends.
      if (!this.repoRoot && (!this.repoAsked || (next.complete && !prev?.complete))) void this.findRepo();
      if (prev) this.patchTail(prev, next);
      if (next.complete) {
        this.poller?.stop();
        this.poller = null;
      }
      return true;
    } catch (e) {
      if (signal.aborted || read !== this.outlineRead || isAbortError(e)) return true;
      this.outlineError = loadErrorText(e);
      return false;
    }
  }

  /** A running build grew: re-read only what is open at the tail. */
  private patchTail(prev: JenkinsLogOutline, next: JenkinsLogOutline): void {
    const t = tailPatches(prev, next, this.pages);
    if (t.lines) {
      // Keep already visible lines until the rest of their window arrives.
      for (const [w, lines] of this.windows) {
        const end = w * WINDOW + lines.length;
        if (lines.length < WINDOW && end < next.lines) void this.needLines(end);
      }
    }
    for (const s of t.stages) void this.needPage(s, Math.max(0, (this.pages.get(s)?.list.length ?? 1) - 1), true);
    if (!t.lines && !t.stages.length && prev.complete === next.complete) return;
    if (this.search && !this.search.complete) void this.runSearch(this.search.q, this.search.matchCase);
    if (this.filter && !this.filter.complete) void this.runFilter(this.filter.query);
  }

  /** Load a stage's blocks from `offset` (the "more" row in view, or a running stage's tail). */
  async needPage(stage: number, offset: number, refresh = false): Promise<void> {
    const key = `p${stage}:${offset}`;
    const have = this.pages.get(stage);
    if (this.busy.has(key) || (!refresh && have && (have.next === undefined || have.next > offset))) return;
    this.busy.add(key);
    const before = this.outline;
    let catchUp = false;
    try {
      const r = await this.api.blocks(stage, offset, PAGE, this.ac.signal);
      this.failed.delete(key);
      const old = this.pages.get(stage)?.list ?? [];
      const list = old.slice(0, offset).concat(r.blocks);
      this.pages.set(stage, { list, total: r.total, next: r.next_offset });
      // The last outline may have arrived before this page existed.
      if (before && this.outline && before !== this.outline) catchUp = tailPatches(before, this.outline, this.pages).stages.includes(stage);
      // An open body whose block grew (a running step) is read again.
      for (const b of r.blocks) {
        const was = old[offset + r.blocks.indexOf(b)];
        if (was && was.id === b.id && was.lines[1] !== b.lines[1]) {
          if (this.busy.has(`b${b.id}`)) this.dirtyBodies.add(b.id);
          else if (this.bodies.has(b.id)) void this.needBody(b.id, true);
        }
      }
    } catch (e) {
      if (!isAbortError(e)) this.failed.set(key, { error: loadErrorText(e), retry: () => void this.needPage(stage, offset, refresh) });
    } finally {
      this.busy.delete(key);
      if (catchUp && !this.ac.signal.aborted) void this.needPage(stage, Math.max(0, this.pages.get(stage)!.list.length - 1), true);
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
      if (this.dirtyBodies.delete(block) && !this.ac.signal.aborted) void this.needBody(block, true);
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
    if (this.windows.get(w)?.[i % WINDOW] || this.busy.has(key)) return;
    this.busy.add(key);
    const before = this.outline?.lines ?? 0;
    try {
      const r = await this.api.lines(w * WINDOW, WINDOW, this.ac.signal);
      this.failed.delete(key);
      this.windows.set(w, r.lines);
      // Keep memory bounded: the windows read longest ago go first.
      while (this.windows.size > MAX_WINDOWS) this.windows.delete(this.windows.keys().next().value!);
      this.linesVersion++;
    } catch (e) {
      if (!isAbortError(e)) this.failed.set(key, { error: loadErrorText(e), retry: () => void this.needLines(i) });
    } finally {
      this.busy.delete(key);
      const size = this.windows.get(w)?.length;
      if (size !== undefined && size < WINDOW && (this.outline?.lines ?? 0) > Math.max(before, w * WINDOW + size) && !this.ac.signal.aborted) {
        void this.needLines(w * WINDOW + size);
      }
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
      const signal = this.searchAc?.signal;
      try {
        const r = await this.api.search(s.q, s.matchCase, s.next, HIT_PAGE, signal);
        if (this.search !== s || signal?.aborted) return undefined;
        s = this.search = { ...s, count: r.count, hits: s.hits.concat(r.hits), next: r.next_offset, complete: r.complete, error: '' };
      } catch (e) {
        if (this.search === s && !signal?.aborted && !isAbortError(e)) this.search = { ...s, error: loadErrorText(e) };
        return undefined;
      }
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
