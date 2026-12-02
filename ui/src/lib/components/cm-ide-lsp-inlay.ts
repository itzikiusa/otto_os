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
interface ServerHintsInitKey { uri: string; client: LspInlayClient }
const initialServerHintsKey = Facet.define<ServerHintsInitKey, ServerHintsInitKey | null>({
  combine: (vals) => (vals.length ? vals[vals.length - 1] : null),
});

interface CachedServerHints {
  content: string;
  hints: RawInlayHint[] | null;
  lenses: RawCodeLens[] | null;
  span: { from: number; to: number };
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
  if (!map || !entry || entry.content.length !== doc.length || entry.content !== doc.toString()) return null;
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
    for (const e of tr.effects) if (e.is(setServerHints)) return e.value;
    return tr.docChanged ? { owned: v.owned, hints: v.hints.map(tr.changes), lenses: v.lenses.map(tr.changes) } : v;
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

export function createLspInlayExtension(opts: {
  documentUri: string;
  serverLang: string;
  client: LspInlayClient;
  isLive: () => boolean;
  request: (method: string, params: unknown) => Promise<unknown>;
  notify: (method: string, params: unknown) => Promise<void> | void;
}): Extension {
  const plugin = ViewPlugin.fromClass(class {
    private timer: ReturnType<typeof setTimeout> | null = null;
    private destroyed = false;
    /** 1-based lines the shown hints cover; a scroll inside them asks nothing. */
    private covered: { from: number; to: number } | null = null;
    private readonly onPrefs: () => void;
    private readonly offRefresh: () => void;
    /** Consecutive failed requests (a server still loading answers "content modified"). */
    private failures = 0;
    readonly view: EditorView;

    constructor(view: EditorView) {
      this.view = view;
      this.onPrefs = () => { this.covered = null; this.schedule(0); };
      window.addEventListener(IDE_PREFS_EVENT, this.onPrefs);
      this.offRefresh = onServerRefresh(opts.client, () => {
        serverHintsCacheByClient.get(opts.client)?.delete(opts.documentUri);
        this.covered = null;
        this.schedule(50);
      });
      const cached = getCachedServerHints(opts.client, opts.documentUri, view.state.doc);
      if (cached) {
        this.covered = cached.span;
        const vis = this.visibleLines();
        if (vis.from < cached.span.from || vis.to > cached.span.to) {
          this.schedule(0);
        }
      } else {
        // Fetch immediately on first mount instead of sleeping 140ms before asking LSP.
        this.schedule(0);
      }
    }

    update(u: ViewUpdate) {
      if (u.docChanged) { this.covered = null; this.schedule(250); return; }
      if (!u.viewportChanged || !this.covered) return;
      const { from, to } = this.visibleLines();
      if (from < this.covered.from || to > this.covered.to) this.schedule(120);
    }

    destroy() {
      this.destroyed = true;
      if (this.timer) clearTimeout(this.timer);
      window.removeEventListener(IDE_PREFS_EVENT, this.onPrefs);
      this.offRefresh();
    }

    visibleLines(): { from: number; to: number } {
      const { doc } = this.view.state;
      const vr = this.view.visibleRanges;
      if (!vr.length) return { from: 1, to: 1 };
      return { from: doc.lineAt(vr[0].from).number, to: doc.lineAt(vr[vr.length - 1].to).number };
    }

    schedule(ms: number) {
      if (this.timer) clearTimeout(this.timer);
      this.timer = setTimeout(() => { this.timer = null; void this.refresh(); }, ms);
    }

    async refresh() {
      const { view } = this;
      if (this.destroyed || !view.dom.isConnected) return;
      const client = opts.client;
      if (!client.ready) {
        await client.initializePromise?.catch(() => {});
        if (this.destroyed || !opts.isLive() || !client.ready) return;
      }
      const caps = client.capabilities ?? {};
      const prefs = readIdePreferences();
      const wantHints = Boolean(prefs.inlayHints && caps.inlayHintProvider);
      const wantLenses = Boolean(prefs.codeVision && caps.codeLensProvider);
      if ((wantHints || wantLenses) && (opts.serverLang === 'typescript' || opts.serverLang === 'javascript') && !configuredClients.has(client)) {
        configuredClients.add(client);
        await opts.notify('workspace/didChangeConfiguration', { settings: { typescript: TS_SETTINGS, javascript: TS_SETTINGS } });
      }
      // rust-analyzer reads a changed setting by asking the pool, which answers with the
      // last one sent (and passes on only a real change). The Clippy-on-save switch rides on
      // this refresh because it is the one place that talks to the server per editor; the
      // switch is per device, so two devices that differ take turns setting it.
      if (opts.serverLang === 'rust') {
        const settings = rustAnalyzerSettings(prefs.rustClippyCheck);
        const key = JSON.stringify(settings);
        if (rustSettingsSent.get(client) !== key) {
          rustSettingsSent.set(client, key);
          await opts.notify('workspace/didChangeConfiguration', { settings: { 'rust-analyzer': settings } });
        }
      }
      const doc = view.state.doc;
      const vis = this.visibleLines();
      const span = { from: Math.max(1, vis.from - MARGIN_LINES), to: Math.min(doc.lines, vis.to + MARGIN_LINES) };
      const range: LspRange = {
        start: { line: span.from - 1, character: 0 },
        end: span.to < doc.lines ? { line: span.to, character: 0 } : { line: doc.lines - 1, character: doc.line(doc.lines).length },
      };
      const textDocument = { uri: opts.documentUri };
      const prev = view.state.field(lspServerHintsField);
      const owned: LspServerHints = { ...prev.owned };
      const [hints, lenses] = await Promise.all([
        wantHints ? opts.request('textDocument/inlayHint', { textDocument, range }).then((r) => (r ?? []) as RawInlayHint[], () => undefined) : null,
        wantLenses ? this.fetchLenses(textDocument, span) : null,
      ]);
      if (this.destroyed || view.state.doc !== doc) return;
      if (hints === undefined || lenses === undefined) {
        // A server still loading answers "content modified": ask again shortly, a few
        // times (a scroll, an edit or the server's own refresh request asks too).
        if (++this.failures <= 5) this.schedule(2000);
      } else this.failures = 0;
      // A kind that failed keeps what it showed.
      let hintSet = prefs.inlayHints ? prev.hints : Decoration.none;
      if (hints) {
        owned.hints = true;
        hintSet = buildHintDecorations(doc, hints);
      }
      let lensSet = prefs.codeVision ? prev.lenses : Decoration.none;
      if (lenses) {
        const built = buildLensDecorations(doc, lenses);
        if (built.hasAny) owned.lenses = true;
        lensSet = built.decos;
      }
      if (hints !== undefined && lenses !== undefined) {
        this.covered = span;
        putCachedServerHints(opts.client, opts.documentUri, {
          content: doc.toString(),
          hints: hints ?? null,
          lenses: lenses ?? null,
          span,
        });
      }
      view.dispatch({ effects: setServerHints.of({ owned, hints: hintSet, lenses: lensSet }) });
    }

    async fetchLenses(textDocument: { uri: string }, span: { from: number; to: number }): Promise<RawCodeLens[] | undefined> {
      try {
        const all = ((await opts.request('textDocument/codeLens', { textDocument })) ?? []) as RawCodeLens[];
        const inSpan = all.filter((l) => l.range.start.line + 1 >= span.from && l.range.start.line + 1 <= span.to).slice(0, MAX_RESOLVE);
        const lensCaps = opts.client.capabilities?.codeLensProvider;
        const canResolve = typeof lensCaps === 'object' && Boolean(lensCaps?.resolveProvider);
        return await Promise.all(inSpan.map((l) => (l.command || !canResolve
          ? l
          : opts.request('codeLens/resolve', l).then((r) => (r ?? l) as RawCodeLens, () => l))));
      } catch {
        return undefined;
      }
    }
  });
  return [lspServerHintsField, plugin, initialServerHintsKey.of({ uri: opts.documentUri, client: opts.client })];
}
