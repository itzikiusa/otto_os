// Server inlay hints (`textDocument/inlayHint`) and usage code lenses
// (`textDocument/codeLens` + `codeLens/resolve`) for a pooled LSP editor. Once
// the server answers for a view, `lspServerHintsField` says so and
// `cm-ide-semantic.ts` stops drawing its same-file guesses there.
//
// Load: hints are asked for the visible lines plus a margin, debounced like the
// semantic tokens; scrolling inside that window asks nothing. Lenses are kept
// only when they show references or implementations (a click lists them in the
// Usages dock); run/debug/command lenses are left out — the gutter has Run.

import { Facet, StateEffect, StateField, type Extension, type Range, type Text } from '@codemirror/state';
import { Decoration, EditorView, ViewPlugin, WidgetType, type DecorationSet, type ViewUpdate } from '@codemirror/view';
import { IDE_PREFS_EVENT, readIdePreferences } from './cm-ide-prefs.ts';
import { rustAnalyzerSettings } from './cm-ide-lsp-completion.ts';
import { fileUriToPath } from '../fileUri.ts';

/** Which of the editor's hints the language server now draws for this view. */
export interface LspServerHints { hints: boolean; lenses: boolean }

interface ServerHintsState { owned: LspServerHints; hints: DecorationSet; lenses: DecorationSet }
const EMPTY_SERVER_HINTS: ServerHintsState = {
  owned: { hints: false, lenses: false },
  hints: Decoration.none,
  lenses: Decoration.none,
};
const setServerHints = StateEffect.define<ServerHintsState>();
const setServerInlayPart = StateEffect.define<{ owned: boolean; hints: DecorationSet }>();
const setServerLensPart = StateEffect.define<{ owned: boolean; lenses: DecorationSet }>();
interface ServerHintsInitKey { uri: string; client: LspInlayClient }
const initialServerHintsKey = Facet.define<ServerHintsInitKey, ServerHintsInitKey | null>({
  combine: (vals) => (vals.length ? vals[vals.length - 1] : null),
});

interface DocFingerprint {
  len: number;
  h1: number;
  h2: number;
}

interface CachedServerHints {
  len: number;
  h1: number;
  h2: number;
  hints: RawInlayHint[] | null;
  lenses: RawCodeLens[] | null;
  span: { from: number; to: number };
}

const docFingerprintMemo = new WeakMap<Text, DocFingerprint>();
function docFingerprint(doc: Text): DocFingerprint {
  let fp = docFingerprintMemo.get(doc);
  if (fp) return fp;
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  const iter = doc.iter();
  for (iter.next(); !iter.done; iter.next()) {
    const chunk = iter.value;
    for (let i = 0; i < chunk.length; i++) {
      const c = chunk.charCodeAt(i);
      h1 = Math.imul(h1 ^ c, 0x01000193);
      h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b);
    }
  }
  fp = { len: doc.length, h1: h1 >>> 0, h2: h2 >>> 0 };
  docFingerprintMemo.set(doc, fp);
  return fp;
}

const MAX_CACHED_INLAY_DOCS = 64;
const serverHintsCacheByClient = new WeakMap<LspInlayClient, Map<string, CachedServerHints>>();

function cacheForClient(client: LspInlayClient): Map<string, CachedServerHints> {
  let map = serverHintsCacheByClient.get(client);
  if (!map) {
    map = new Map();
    serverHintsCacheByClient.set(client, map);
  }
  return map;
}

function getCachedServerHints(client: LspInlayClient, uri: string, doc: Text): CachedServerHints | null {
  const map = serverHintsCacheByClient.get(client);
  const entry = map?.get(uri);
  if (!map || !entry || entry.len !== doc.length) return null;
  const fp = docFingerprint(doc);
  if (entry.h1 !== fp.h1 || entry.h2 !== fp.h2) return null;
  // Refresh LRU order.
  map.delete(uri);
  map.set(uri, entry);
  return entry;
}

function putCachedServerHints(client: LspInlayClient, uri: string, entry: CachedServerHints): void {
  const map = cacheForClient(client);
  map.delete(uri);
  map.set(uri, entry);
  while (map.size > MAX_CACHED_INLAY_DOCS) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

function buildHintDecorations(doc: Text, hints: readonly RawInlayHint[]): DecorationSet {
  const items: Range<Decoration>[] = [];
  for (const h of hints) {
    const pos = lspToPos(doc, h.position);
    const label = inlayLabelText(h);
    if (pos == null || !label) continue;
    const after = h.kind !== 2;
    const tip = typeof h.tooltip === 'string' ? h.tooltip : h.tooltip?.value ?? '';
    items.push(Decoration.widget({ widget: new ServerInlayWidget(label, after, tip), side: after ? 1 : -1 }).range(pos));
  }
  return Decoration.set(items, true);
}

function buildLensDecorations(doc: Text, lenses: readonly RawCodeLens[]): { decos: DecorationSet; hasAny: boolean } {
  const found = usageLenses(doc, lenses);
  return {
    hasAny: found.length > 0,
    decos: Decoration.set(found.map((l) => Decoration.widget({ widget: new UsageLensWidget(l), side: 2 }).range(doc.line(l.line).to)), true),
  };
}

function hydrateServerHints(key: ServerHintsInitKey | null, doc: Text): ServerHintsState {
  if (!key) return EMPTY_SERVER_HINTS;
  const cached = getCachedServerHints(key.client, key.uri, doc);
  if (!cached) return EMPTY_SERVER_HINTS;
  const prefs = readIdePreferences();
  const owned: LspServerHints = { hints: false, lenses: false };
  let hints = Decoration.none;
  if (prefs.inlayHints && cached.hints) {
    owned.hints = true;
    hints = buildHintDecorations(doc, cached.hints);
  }
  let lenses = Decoration.none;
  if (prefs.codeVision && cached.lenses) {
    const built = buildLensDecorations(doc, cached.lenses);
    owned.lenses = built.hasAny;
    lenses = built.decos;
  }
  return { owned, hints, lenses };
}

export const lspServerHintsField = StateField.define<ServerHintsState>({
  create: (state) => {
    const key = typeof state?.facet === 'function' ? state.facet(initialServerHintsKey) : null;
    return hydrateServerHints(key, state.doc);
  },
  update(v, tr) {
    let cur = tr.docChanged
      ? { owned: v.owned, hints: v.hints.map(tr.changes), lenses: v.lenses.map(tr.changes) }
      : v;
    for (const e of tr.effects) {
      if (e.is(setServerHints)) cur = e.value;
      else if (e.is(setServerInlayPart)) {
        cur = { owned: { ...cur.owned, hints: e.value.owned }, hints: e.value.hints, lenses: cur.lenses };
      } else if (e.is(setServerLensPart)) {
        cur = { owned: { ...cur.owned, lenses: e.value.owned }, hints: cur.hints, lenses: e.value.lenses };
      }
    }
    return cur;
  },
  provide: (f) => [EditorView.decorations.from(f, (v) => v.hints), EditorView.decorations.from(f, (v) => v.lenses)],
});

interface LspPosition { line: number; character: number }
interface LspRange { start: LspPosition; end: LspPosition }
export interface RawInlayHint {
  position: LspPosition;
  label: string | Array<{ value: string }>;
  kind?: number;
  paddingLeft?: boolean;
  paddingRight?: boolean;
  tooltip?: string | { value?: string };
}
export interface RawCodeLens {
  range: LspRange;
  command?: { title?: string; command?: string; arguments?: unknown[] };
  data?: unknown;
}

/** A located usage lens: its title, where to draw it, and the places it lists. */
export interface UsageLens { line: number; title: string; symbol: string; locations: Array<{ path: string; line: number; column: number }> }

const SHOW_LOCATIONS_RE = /show\.?(references|implementations)/i;
const MARGIN_LINES = 60;
const MAX_RESOLVE = 40;

function lspToPos(doc: Text, p: LspPosition): number | null {
  if (p.line < 0 || p.line >= doc.lines) return null;
  const ln = doc.line(p.line + 1);
  return ln.from + Math.min(ln.length, Math.max(0, p.character));
}

export function inlayLabelText(h: RawInlayHint): string {
  return (typeof h.label === 'string' ? h.label : h.label.map((p) => p.value).join('')).trim();
}

/** A show-references command's `Location[]` argument as 1-based places. */
function locationsOf(raw: unknown): UsageLens['locations'] {
  if (!Array.isArray(raw)) return [];
  return (raw as Array<{ uri?: string; range?: LspRange }>).filter((l) => l?.uri && l.range)
    .map((l) => ({ path: fileUriToPath(l.uri!), line: l.range!.start.line + 1, column: l.range!.start.character + 1 }));
}

/** The usage lenses among a server's (resolved) lenses: a references/implementations
 *  command with its locations, or the server's own "0 references" (nothing to open). */
export function usageLenses(doc: Text, lenses: readonly RawCodeLens[]): UsageLens[] {
  const out: UsageLens[] = [];
  for (const l of lenses) {
    const title = l.command?.title?.trim();
    const cmd = l.command?.command ?? '';
    if (!title || l.range.start.line >= doc.lines) continue;
    const opens = SHOW_LOCATIONS_RE.test(cmd);
    if (!opens && !(cmd === '' && /\b(references?|implementations?|usages?)\b/i.test(title))) continue;
    const from = lspToPos(doc, l.range.start);
    const to = lspToPos(doc, l.range.end);
    const name = from != null && to != null ? doc.sliceString(from, to) : '';
    out.push({
      line: l.range.start.line + 1,
      title,
      symbol: /^[\w$]{1,64}$/.test(name) ? name : '',
      locations: opens ? locationsOf(l.command?.arguments?.[2]) : [],
    });
  }
  return out;
}

class ServerInlayWidget extends WidgetType {
  readonly label: string;
  readonly after: boolean;
  readonly tip: string;
  constructor(label: string, after: boolean, tip: string) {
    super();
    this.label = label;
    this.after = after;
    this.tip = tip;
  }
  eq(o: ServerInlayWidget): boolean { return o.label === this.label && o.after === this.after && o.tip === this.tip; }
  toDOM(): HTMLElement {
    const el = document.createElement('span');
    el.className = this.after ? 'cm-ide-inlay-hint cm-ide-inlay-after' : 'cm-ide-inlay-hint';
    el.dataset.source = 'lsp';
    el.textContent = this.label;
    if (this.tip) el.title = this.tip;
    return el;
  }
}

class UsageLensWidget extends WidgetType {
  readonly lens: UsageLens;
  constructor(lens: UsageLens) {
    super();
    this.lens = lens;
  }
  eq(o: UsageLensWidget): boolean { return o.lens.title === this.lens.title && o.lens.line === this.lens.line && o.lens.locations.length === this.lens.locations.length; }
  toDOM(): HTMLElement {
    const { lens } = this;
    const clickable = lens.locations.length > 0;
    const el = document.createElement(clickable ? 'button' : 'span');
    if (el instanceof HTMLButtonElement) el.type = 'button';
    el.className = 'cm-ide-codevision';
    el.dataset.testid = 'ide-codelens';
    el.textContent = lens.title;
    if (clickable) {
      el.title = `Show ${lens.title}${lens.symbol ? ` of ${lens.symbol}` : ''} in Usages`;
      el.addEventListener('mousedown', (e) => { e.preventDefault(); e.stopPropagation(); });
      el.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        el.dispatchEvent(new CustomEvent('otto:ide-show-locations', { bubbles: true, detail: { symbol: lens.symbol, title: lens.title, locations: lens.locations } }));
      });
    }
    return el;
  }
}

type ServerCaps = { inlayHintProvider?: unknown; codeLensProvider?: { resolveProvider?: boolean } | boolean };
export interface LspInlayClient {
  ready?: boolean;
  initializePromise?: Promise<unknown>;
  capabilities?: ServerCaps | null;
  onRequest?: (method: string, handler: () => unknown) => unknown;
}

/** Views to refresh when a server asks (`workspace/inlayHint/refresh`, `workspace/codeLens/refresh`):
 *  rust-analyzer and gopls answer empty while they load the workspace, then ask. */
const refreshers = new WeakMap<object, Set<() => void>>();
function onServerRefresh(client: LspInlayClient, refresh: () => void): () => void {
  let set = refreshers.get(client);
  if (!set) {
    const views = (set = new Set());
    refreshers.set(client, views);
    const all = () => { for (const r of views) r(); return null; };
    client.onRequest?.('workspace/inlayHint/refresh', all);
    client.onRequest?.('workspace/codeLens/refresh', all);
  }
  set.add(refresh);
  return () => set.delete(refresh);
}

/** typescript-language-server keeps inlay hints off and reads its lens switches only
 *  from workspace settings: tell it once per client. */
const TS_SETTINGS = {
  inlayHints: { includeInlayParameterNameHints: 'all', includeInlayParameterNameHintsWhenArgumentMatchesName: false, includeInlayEnumMemberValueHints: true },
  referencesCodeLens: { enabled: true },
  implementationsCodeLens: { enabled: true },
};
const configuredClients = new WeakSet<object>();
/** The rust-analyzer settings each client last sent (Clippy on save can change any time). */
const rustSettingsSent = new WeakMap<object, string>();

const HINT_RETRY_BACKOFF_MS = [60, 120, 250, 500, 1000] as const;

export function createLspInlayExtension(opts: {
  documentUri: string;
  serverLang: string;
  client: LspInlayClient;
  isLive: () => boolean;
  request: (method: string, params: unknown, signal?: AbortSignal) => Promise<unknown>;
  notify: (method: string, params: unknown) => Promise<void> | void;
  waitForDidOpen?: () => Promise<void>;
  onProgressIdle?: (cb: () => void) => () => void;
}): Extension {
  const plugin = ViewPlugin.fromClass(class {
    private hintTimer: ReturnType<typeof setTimeout> | null = null;
    private marginTimer: ReturnType<typeof setTimeout> | null = null;
    private lensTimer: ReturnType<typeof setTimeout> | null = null;
    private hintAbort: AbortController | null = null;
    private lensAbort: AbortController | null = null;
    private inflightHints: Promise<void> | null = null;
    private destroyed = false;
    /** 1-based lines the shown hints cover; a scroll inside them asks nothing. */
    private coveredHints: { from: number; to: number } | null = null;
    private coveredLenses: { from: number; to: number } | null = null;
    private latestHints: RawInlayHint[] | null = null;
    private latestLenses: RawCodeLens[] | null = null;
    private readonly onPrefs: () => void;
    private readonly offRefresh: () => void;
    private readonly offProgressIdle: (() => void) | null;
    /** Consecutive failed requests per independent pipeline. */
    private hintFailures = 0;
    private lensFailures = 0;
    readonly view: EditorView;

    constructor(view: EditorView) {
      this.view = view;
      this.onPrefs = () => {
        this.coveredHints = null;
        this.coveredLenses = null;
        this.cachedRawLensesDoc = null;
        this.cachedRawLenses = null;
        this.resolvedLensesByIdx.clear();
        this.scheduleHints(0, true);
        this.scheduleLenses(0);
      };
      window.addEventListener(IDE_PREFS_EVENT, this.onPrefs);
      this.offRefresh = onServerRefresh(opts.client, () => {
        serverHintsCacheByClient.get(opts.client)?.delete(opts.documentUri);
        this.coveredHints = null;
        this.coveredLenses = null;
        this.cachedRawLensesDoc = null;
        this.cachedRawLenses = null;
        this.resolvedLensesByIdx.clear();
        this.hintFailures = 0;
        this.lensFailures = 0;
        this.scheduleHints(20, true);
        this.scheduleLenses(40);
      });
      this.offProgressIdle = opts.onProgressIdle?.(() => {
        // When gopls / rust-analyzer finishes workspace loading (`$/progress` end),
        // fire an immediate 0ms refresh if hints were empty or retrying.
        if (!this.latestHints?.length || this.hintFailures > 0) {
          this.hintFailures = 0;
          this.scheduleHints(0, true);
        }
        if (!this.latestLenses?.length || this.lensFailures > 0) {
          this.lensFailures = 0;
          this.scheduleLenses(0);
        }
      }) ?? null;

      const cached = getCachedServerHints(opts.client, opts.documentUri, view.state.doc);
      if (cached) {
        this.coveredHints = cached.span;
        this.coveredLenses = cached.span;
        this.latestHints = cached.hints;
        this.latestLenses = cached.lenses;
        const vis = this.visibleLines();
        if (vis.from < cached.span.from || vis.to > cached.span.to) {
          void this.refreshHints(true);
          this.scheduleLenses(0);
        }
      } else {
        // Phase 1: fire inlayHint immediately on mount (no setTimeout(0)) for visible viewport,
        // completely decoupled from codeLens so `timeoutInSeconds:` paints the millisecond it resolves.
        void this.refreshHints(true);
        this.scheduleLenses(0);
      }
    }

    update(u: ViewUpdate) {
      if (u.docChanged) {
        this.coveredHints = null;
        this.coveredLenses = null;
        this.cachedRawLensesDoc = null;
        this.cachedRawLenses = null;
        this.resolvedLensesByIdx.clear();
        this.hintFailures = 0;
        this.lensFailures = 0;
        this.scheduleHints(180, false);
        this.scheduleLenses(250);
        return;
      }
      if (!u.viewportChanged) return;
      const { from, to } = this.visibleLines();
      if (!this.coveredHints || from < this.coveredHints.from || to > this.coveredHints.to) {
        this.scheduleHints(80, false);
      }
      if (!this.coveredLenses || from < this.coveredLenses.from || to > this.coveredLenses.to) {
        this.scheduleLenses(140);
      }
    }

    destroy() {
      this.destroyed = true;
      if (this.hintTimer) clearTimeout(this.hintTimer);
      if (this.marginTimer) clearTimeout(this.marginTimer);
      if (this.lensTimer) clearTimeout(this.lensTimer);
      this.hintAbort?.abort();
      this.lensAbort?.abort();
      this.hintAbort = null;
      this.lensAbort = null;
      window.removeEventListener(IDE_PREFS_EVENT, this.onPrefs);
      this.offRefresh();
      this.offProgressIdle?.();
    }

    visibleLines(): { from: number; to: number } {
      const { doc } = this.view.state;
      const vr = this.view.visibleRanges;
      if (!vr.length) return { from: 1, to: Math.min(doc.lines, 60) };
      return { from: doc.lineAt(vr[0].from).number, to: doc.lineAt(vr[vr.length - 1].to).number };
    }

    scheduleHints(ms: number, viewportOnly: boolean) {
      if (this.hintTimer) clearTimeout(this.hintTimer);
      if (this.marginTimer) {
        clearTimeout(this.marginTimer);
        this.marginTimer = null;
      }
      if (ms === 0) {
        this.hintTimer = null;
        void this.refreshHints(viewportOnly);
        return;
      }
      this.hintTimer = setTimeout(() => {
        this.hintTimer = null;
        void this.refreshHints(viewportOnly);
      }, ms);
    }

    scheduleLenses(ms: number) {
      if (this.lensTimer) clearTimeout(this.lensTimer);
      this.lensTimer = setTimeout(() => {
        this.lensTimer = null;
        void this.refreshLenses();
      }, ms);
    }

    private async ensureServerReady(): Promise<boolean> {
      const { view } = this;
      if (this.destroyed || !view.dom.isConnected) return false;
      const client = opts.client;
      if (!client.ready) {
        await client.initializePromise?.catch(() => {});
        if (this.destroyed || !opts.isLive() || !client.ready) return false;
      }
      if (opts.waitForDidOpen) {
        await opts.waitForDidOpen();
        if (this.destroyed || !opts.isLive() || !client.ready || !view.dom.isConnected) return false;
      }
      const caps = client.capabilities ?? {};
      const prefs = readIdePreferences();
      const wantAny = Boolean((prefs.inlayHints && caps.inlayHintProvider) || (prefs.codeVision && caps.codeLensProvider));
      if (wantAny && (opts.serverLang === 'typescript' || opts.serverLang === 'javascript') && !configuredClients.has(client)) {
        configuredClients.add(client);
        await opts.notify('workspace/didChangeConfiguration', { settings: { typescript: TS_SETTINGS, javascript: TS_SETTINGS } });
      }
      if (opts.serverLang === 'rust') {
        const settings = rustAnalyzerSettings(prefs.rustClippyCheck);
        const key = JSON.stringify(settings);
        if (rustSettingsSent.get(client) !== key) {
          rustSettingsSent.set(client, key);
          await opts.notify('workspace/didChangeConfiguration', { settings: { 'rust-analyzer': settings } });
        }
      }
      return !this.destroyed && view.dom.isConnected;
    }

    private persistCache(doc: Text, span: { from: number; to: number }) {
      const fp = docFingerprint(doc);
      putCachedServerHints(opts.client, opts.documentUri, {
        len: fp.len,
        h1: fp.h1,
        h2: fp.h2,
        hints: this.latestHints,
        lenses: this.latestLenses,
        span,
      });
    }

    async refresh(): Promise<void> {
      if (this.hintTimer) { clearTimeout(this.hintTimer); this.hintTimer = null; }
      if (this.lensTimer) { clearTimeout(this.lensTimer); this.lensTimer = null; }
      await (this.inflightHints ?? this.refreshHints(false));
      await this.refreshLenses();
    }

    refreshHints(viewportOnly: boolean): Promise<void> {
      const p = this.doRefreshHints(viewportOnly).finally(() => {
        if (this.inflightHints === p) this.inflightHints = null;
      });
      this.inflightHints = p;
      return p;
    }

    private async doRefreshHints(viewportOnly: boolean): Promise<void> {
      if (this.destroyed || !this.view.dom.isConnected) return;
      this.hintAbort?.abort();
      const ac = new AbortController();
      this.hintAbort = ac;

      if (!(await this.ensureServerReady()) || ac.signal.aborted) return;
      const { view } = this;
      const caps = opts.client.capabilities ?? {};
      const prefs = readIdePreferences();
      if (!prefs.inlayHints || !caps.inlayHintProvider) {
        if (!prefs.inlayHints) {
          view.dispatch({ effects: setServerInlayPart.of({ owned: false, hints: Decoration.none }) });
        }
        return;
      }

      const doc = view.state.doc;
      const vis = this.visibleLines();
      const margin = viewportOnly ? 0 : MARGIN_LINES;
      const span = { from: Math.max(1, vis.from - margin), to: Math.min(doc.lines, vis.to + margin) };
      const range: LspRange = {
        start: { line: span.from - 1, character: 0 },
        end: span.to < doc.lines ? { line: span.to, character: 0 } : { line: doc.lines - 1, character: doc.line(doc.lines).length },
      };

      let hints: RawInlayHint[] | undefined;
      try {
        const res = await opts.request('textDocument/inlayHint', { textDocument: { uri: opts.documentUri }, range }, ac.signal);
        hints = (res ?? []) as RawInlayHint[];
      } catch (err) {
        if (ac.signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) return;
        hints = undefined;
      }

      if (this.destroyed || ac.signal.aborted || view.state.doc !== doc) return;
      if (hints === undefined) {
        if (this.hintFailures < HINT_RETRY_BACKOFF_MS.length) {
          const delay = HINT_RETRY_BACKOFF_MS[this.hintFailures++];
          this.scheduleHints(delay, viewportOnly);
        }
        return;
      }
      this.hintFailures = 0;
      this.coveredHints = span;
      this.latestHints = hints;
      const hintSet = buildHintDecorations(doc, hints);
      this.persistCache(doc, span);
      view.dispatch({ effects: setServerInlayPart.of({ owned: true, hints: hintSet }) });

      // Phase 2: expand ±MARGIN_LINES in idle/background after Phase 1 paints immediately.
      if (viewportOnly && (span.from > 1 || span.to < doc.lines)) {
        if (this.marginTimer) clearTimeout(this.marginTimer);
        this.marginTimer = setTimeout(() => {
          this.marginTimer = null;
          if (!this.destroyed && view.dom.isConnected && view.state.doc === doc) {
            void this.refreshHints(false);
          }
        }, 50);
      }
    }

    async refreshLenses() {
      if (this.destroyed || !this.view.dom.isConnected) return;
      this.lensAbort?.abort();
      const ac = new AbortController();
      this.lensAbort = ac;

      if (!(await this.ensureServerReady()) || ac.signal.aborted) return;
      const { view } = this;
      const caps = opts.client.capabilities ?? {};
      const prefs = readIdePreferences();
      if (!prefs.codeVision || !caps.codeLensProvider) {
        if (!prefs.codeVision) {
          view.dispatch({ effects: setServerLensPart.of({ owned: false, lenses: Decoration.none }) });
        }
        return;
      }

      const doc = view.state.doc;
      const vis = this.visibleLines();
      const span = { from: Math.max(1, vis.from - MARGIN_LINES), to: Math.min(doc.lines, vis.to + MARGIN_LINES) };
      const lenses = await this.fetchLenses(doc, { uri: opts.documentUri }, span, vis, ac.signal, (partial) => {
        if (this.destroyed || ac.signal.aborted || view.state.doc !== doc) return;
        const built = buildLensDecorations(doc, partial);
        view.dispatch({ effects: setServerLensPart.of({ owned: built.hasAny, lenses: built.decos }) });
      });
      if (this.destroyed || ac.signal.aborted || view.state.doc !== doc) return;
      if (lenses === undefined) {
        if (this.lensFailures < HINT_RETRY_BACKOFF_MS.length) {
          const delay = HINT_RETRY_BACKOFF_MS[this.lensFailures++];
          this.scheduleLenses(delay);
        }
        return;
      }
      this.lensFailures = 0;
      this.coveredLenses = span;
      this.latestLenses = lenses;
      const built = buildLensDecorations(doc, lenses);
      this.persistCache(doc, this.coveredHints ?? span);
      view.dispatch({ effects: setServerLensPart.of({ owned: built.hasAny, lenses: built.decos }) });
    }

    private cachedRawLensesDoc: Text | null = null;
    private cachedRawLenses: RawCodeLens[] | null = null;
    private resolvedLensesByIdx = new Map<number, RawCodeLens>();

    async fetchLenses(
      doc: Text,
      textDocument: { uri: string },
      span: { from: number; to: number },
      vis: { from: number; to: number },
      signal: AbortSignal,
      onViewportResolved?: (lenses: RawCodeLens[]) => void,
    ): Promise<RawCodeLens[] | undefined> {
      try {
        // Cache whole-document `textDocument/codeLens` by immutable CM6 `Text` revision (`I17`)
        // so scrolling outside `coveredLenses` never refetches document-wide lenses.
        let all: RawCodeLens[];
        if (this.cachedRawLensesDoc === doc && this.cachedRawLenses !== null) {
          all = this.cachedRawLenses;
        } else {
          all = ((await opts.request('textDocument/codeLens', { textDocument }, signal)) ?? []) as RawCodeLens[];
          if (signal.aborted) return undefined;
          this.cachedRawLensesDoc = doc;
          this.cachedRawLenses = all;
          this.resolvedLensesByIdx.clear();
        }
        // Prioritize visible viewport lenses before off-screen margin lenses.
        const inViewport: number[] = [];
        const inMargin: number[] = [];
        for (let idx = 0; idx < all.length; idx++) {
          const line = all[idx].range.start.line + 1;
          if (line < span.from || line > span.to) continue;
          if (line >= vis.from && line <= vis.to) inViewport.push(idx);
          else inMargin.push(idx);
        }
        const selected = inViewport.length >= MAX_RESOLVE
          ? inViewport.slice(0, MAX_RESOLVE)
          : [...inViewport, ...inMargin].slice(0, MAX_RESOLVE);
        const viewportCount = Math.min(inViewport.length, selected.length);
        const lensCaps = opts.client.capabilities?.codeLensProvider;
        const canResolve = typeof lensCaps === 'object' && Boolean(lensCaps?.resolveProvider);
        const resolved: RawCodeLens[] = selected.map((allIdx) => this.resolvedLensesByIdx.get(allIdx) ?? all[allIdx]);
        if (!canResolve) return resolved;

        const pendingViewport: number[] = [];
        const pendingMargin: number[] = [];
        for (let i = 0; i < selected.length; i++) {
          if (!resolved[i].command) {
            if (i < viewportCount) pendingViewport.push(i);
            else pendingMargin.push(i);
          }
        }
        if (!pendingViewport.length && !pendingMargin.length) return resolved;

        const resolveBatch = async (indices: number[]): Promise<void> => {
          if (!indices.length) return;
          const CONCURRENCY = 6;
          let cursor = 0;
          const worker = async (): Promise<void> => {
            while (!signal.aborted) {
              const pos = cursor++;
              if (pos >= indices.length) break;
              const slot = indices[pos];
              const allIdx = selected[slot];
              const lens = all[allIdx];
              try {
                const r = await opts.request('codeLens/resolve', lens, signal);
                const fin = (r ?? lens) as RawCodeLens;
                resolved[slot] = fin;
                this.resolvedLensesByIdx.set(allIdx, fin);
              } catch {
                resolved[slot] = lens;
              }
            }
          };
          await Promise.all(Array.from({ length: Math.min(CONCURRENCY, indices.length) }, () => worker()));
        };

        await resolveBatch(pendingViewport);
        if (signal.aborted) return undefined;
        // Paint visible viewport lenses immediately before waiting on off-screen margin resolves (`I17`).
        if (pendingMargin.length && onViewportResolved) {
          onViewportResolved(resolved.slice());
        }
        await resolveBatch(pendingMargin);
        return signal.aborted ? undefined : resolved;
      } catch {
        return undefined;
      }
    }
  });
  return [lspServerHintsField, plugin, initialServerHintsKey.of({ uri: opts.documentUri, client: opts.client })];
}
