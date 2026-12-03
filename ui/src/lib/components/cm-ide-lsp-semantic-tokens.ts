// LSP `textDocument/semanticTokens/range` + `full` + `full/delta` legend,
// zero-alloc flyweight decoder, and CodeMirror 6 decoration plugin.

import { EditorState, StateEffect, StateField, type Extension, type Range } from '@codemirror/state';
import { Decoration, EditorView, ViewPlugin, type DecorationSet, type ViewUpdate } from '@codemirror/view';

export const DEFAULT_LSP_TOKEN_TYPES = [
  'namespace', 'type', 'class', 'enum', 'interface', 'struct', 'typeParameter',
  'parameter', 'variable', 'property', 'enumMember', 'event', 'function',
  'method', 'macro', 'keyword', 'modifier', 'comment', 'string', 'number',
  'regexp', 'operator', 'decorator',
] as const;

export const DEFAULT_LSP_TOKEN_MODIFIERS = [
  'declaration', 'definition', 'readonly', 'static', 'deprecated', 'abstract',
  'async', 'modification', 'documentation', 'defaultLibrary',
] as const;

// Static interned class names & Decoration.mark flyweights (zero per-token allocations).
const SEMANTIC_CLASS_BY_CODE = [
  'cm-syn-keyword',     // 0
  'cm-syn-func-decl',   // 1
  'cm-syn-func-call',   // 2
  'cm-syn-type',        // 3
  'cm-syn-field',       // 4
  'cm-syn-param',       // 5
  'cm-syn-annotation',  // 6
  'cm-syn-fg',          // 7
] as const;

const SEMANTIC_MARK_BY_CODE: readonly Decoration[] = SEMANTIC_CLASS_BY_CODE.map((cls) =>
  Decoration.mark({ class: cls }),
);

// Encoded per-tokenType lookup:
//  -1 = ignored, 0..7 = direct class index, 8 = function/method (picks 1 if decl|def bit set, else 2).
const CODE_NONE = -1;
const CODE_FUNC_OR_METHOD = 8;

interface CompiledLegend {
  typeCodes: Int8Array;
  declDefMask: number;
}

const legendCache = new WeakMap<readonly string[], WeakMap<readonly string[], CompiledLegend>>();

function compileLegend(
  tokenTypes: readonly string[],
  tokenModifiers: readonly string[],
): CompiledLegend {
  let byMods = legendCache.get(tokenTypes);
  const hit = byMods?.get(tokenModifiers);
  if (hit) return hit;

  const typeCodes = new Int8Array(tokenTypes.length);
  for (let i = 0; i < tokenTypes.length; i++) {
    switch (tokenTypes[i]) {
      case 'keyword':
      case 'modifier':
        typeCodes[i] = 0;
        break;
      case 'function':
      case 'method':
        typeCodes[i] = CODE_FUNC_OR_METHOD;
        break;
      case 'type':
      case 'class':
      case 'struct':
      case 'interface':
      case 'enum':
      case 'typeParameter':
        typeCodes[i] = 3;
        break;
      case 'property':
      case 'enumMember':
        typeCodes[i] = 4;
        break;
      case 'parameter':
        typeCodes[i] = 5;
        break;
      case 'decorator':
      case 'macro':
        typeCodes[i] = 6;
        break;
      case 'namespace':
        typeCodes[i] = 7;
        break;
      default:
        typeCodes[i] = CODE_NONE;
        break;
    }
  }
  let declDefMask = 0;
  for (let bit = 0; bit < tokenModifiers.length && bit < 31; bit++) {
    const mod = tokenModifiers[bit];
    if (mod === 'declaration' || mod === 'definition') {
      declDefMask |= 1 << bit;
    }
  }
  const compiled: CompiledLegend = { typeCodes, declDefMask };
  if (!byMods) {
    byMods = new WeakMap();
    legendCache.set(tokenTypes, byMods);
  }
  byMods.set(tokenModifiers, compiled);
  return compiled;
}

export function decodeLspSemanticTokens(
  doc: EditorState['doc'],
  data: readonly number[],
  tokenTypes: readonly string[] = DEFAULT_LSP_TOKEN_TYPES,
  tokenModifiers: readonly string[] = DEFAULT_LSP_TOKEN_MODIFIERS,
): Array<{ from: number; to: number; className: string }> {
  if (!data.length || doc.length === 0) return [];
  const { typeCodes, declDefMask } = compileLegend(tokenTypes, tokenModifiers);
  const out: Array<{ from: number; to: number; className: string }> = [];
  const docLines = doc.lines;
  const docLen = doc.length;
  let line = 0;
  let startChar = 0;
  let cachedLineNo = -1;
  let cachedLineFrom = 0;
  let cachedLineTo = 0;

  for (let i = 0; i + 4 < data.length; i += 5) {
    const deltaLine = data[i];
    const deltaStart = data[i + 1];
    const length = data[i + 2];
    const typeIdx = data[i + 3];
    const modBits = data[i + 4];
    if (deltaLine < 0 || deltaStart < 0 || length <= 0) continue;

    line += deltaLine;
    startChar = deltaLine === 0 ? startChar + deltaStart : deltaStart;
    if (line < 0 || line >= docLines) continue;

    const rawCode = typeIdx >= 0 && typeIdx < typeCodes.length ? typeCodes[typeIdx] : CODE_NONE;
    if (rawCode === CODE_NONE) continue;
    const clsIdx = rawCode === CODE_FUNC_OR_METHOD ? ((modBits & declDefMask) !== 0 ? 1 : 2) : rawCode;

    if (line !== cachedLineNo) {
      const lnObj = doc.line(line + 1);
      cachedLineNo = line;
      cachedLineFrom = lnObj.from;
      cachedLineTo = lnObj.to;
    }
    const from = Math.max(0, Math.min(docLen, Math.min(cachedLineTo, cachedLineFrom + startChar)));
    const to = Math.max(from, Math.min(docLen, Math.min(cachedLineTo, from + length)));
    if (to > from) out.push({ from, to, className: SEMANTIC_CLASS_BY_CODE[clsIdx] });
  }
  return out;
}

/** Apply LSP `SemanticTokensEdit[]` (`textDocument/semanticTokens/full/delta`) to previous data. */
export function applySemanticTokenEdits(
  prevData: readonly number[],
  edits: readonly { start: number; deleteCount: number; data?: readonly number[] }[],
): number[] {
  if (!edits.length) return [...prevData];
  const sorted = [...edits].sort((a, b) => a.start - b.start);
  const out: number[] = [];
  let cursor = 0;
  for (let i = 0; i < sorted.length; i++) {
    const ed = sorted[i];
    const start = Math.max(cursor, Math.min(prevData.length, ed.start));
    for (let k = cursor; k < start; k++) out.push(prevData[k]);
    if (ed.data && ed.data.length) {
      for (let k = 0; k < ed.data.length; k++) out.push(ed.data[k]);
    }
    cursor = Math.min(prevData.length, start + Math.max(0, ed.deleteCount));
  }
  for (let k = cursor; k < prevData.length; k++) out.push(prevData[k]);
  return out;
}

interface DocFingerprint {
  len: number;
  h1: number;
  h2: number;
}

const docFingerprintMemo = new WeakMap<EditorState['doc'], DocFingerprint>();
function docFingerprint(doc: EditorState['doc']): DocFingerprint {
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

const setLspSemanticDecos = StateEffect.define<DecorationSet>();

interface CachedSemanticTokens {
  len: number;
  h1: number;
  h2: number;
  data: number[];
  resultId?: string;
  tokenTypes: readonly string[];
  tokenModifiers: readonly string[];
}

const MAX_CACHED_SEMANTIC_DOCS = 64;
/** Byte budget for cached document-wide semantic token arrays (`I18`). */
const MAX_CACHED_SEMANTIC_BYTES = 16 * 1024 * 1024;
const SEMANTIC_RANGE_MARGIN_LINES = 100;
const semanticTokensCache = new Map<string, CachedSemanticTokens>();
let semanticCacheBytes = 0;

function estimateSemanticBytes(entry: CachedSemanticTokens): number {
  return entry.data.length * 8;
}

function deleteCachedSemanticTokens(uri: string): void {
  const prev = semanticTokensCache.get(uri);
  if (!prev) return;
  semanticCacheBytes = Math.max(0, semanticCacheBytes - estimateSemanticBytes(prev));
  semanticTokensCache.delete(uri);
}

function getCachedSemanticTokens(uri: string, doc: EditorState['doc']): CachedSemanticTokens | null {
  const entry = semanticTokensCache.get(uri);
  if (!entry || entry.len !== doc.length) return null;
  const fp = docFingerprint(doc);
  if (entry.h1 !== fp.h1 || entry.h2 !== fp.h2) return null;
  semanticTokensCache.delete(uri);
  semanticTokensCache.set(uri, entry);
  return entry;
}

function putCachedSemanticTokens(uri: string, entry: CachedSemanticTokens): void {
  const entryBytes = estimateSemanticBytes(entry);
  if (entryBytes > MAX_CACHED_SEMANTIC_BYTES) {
    deleteCachedSemanticTokens(uri);
    return;
  }
  deleteCachedSemanticTokens(uri);
  semanticTokensCache.set(uri, entry);
  semanticCacheBytes += entryBytes;
  while (semanticTokensCache.size > MAX_CACHED_SEMANTIC_DOCS || semanticCacheBytes > MAX_CACHED_SEMANTIC_BYTES) {
    const oldest = semanticTokensCache.keys().next().value;
    if (oldest === undefined) break;
    deleteCachedSemanticTokens(oldest);
  }
}

function semanticDataEquals(a: readonly number[], b: readonly number[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function buildSemanticDecoSet(
  doc: EditorState['doc'],
  data: readonly number[],
  tokenTypes: readonly string[],
  tokenModifiers: readonly string[],
): DecorationSet {
  if (!data.length || doc.length === 0) return Decoration.none;
  const { typeCodes, declDefMask } = compileLegend(tokenTypes, tokenModifiers);
  const ranges: Range<Decoration>[] = [];
  const docLines = doc.lines;
  const docLen = doc.length;
  let line = 0;
  let startChar = 0;
  let cachedLineNo = -1;
  let cachedLineFrom = 0;
  let cachedLineTo = 0;

  for (let i = 0; i + 4 < data.length; i += 5) {
    const deltaLine = data[i];
    const deltaStart = data[i + 1];
    const length = data[i + 2];
    const typeIdx = data[i + 3];
    const modBits = data[i + 4];
    if (deltaLine < 0 || deltaStart < 0 || length <= 0) continue;

    line += deltaLine;
    startChar = deltaLine === 0 ? startChar + deltaStart : deltaStart;
    if (line < 0 || line >= docLines) continue;

    const rawCode = typeIdx >= 0 && typeIdx < typeCodes.length ? typeCodes[typeIdx] : CODE_NONE;
    if (rawCode === CODE_NONE) continue;
    const clsIdx = rawCode === CODE_FUNC_OR_METHOD ? ((modBits & declDefMask) !== 0 ? 1 : 2) : rawCode;

    if (line !== cachedLineNo) {
      const lnObj = doc.line(line + 1);
      cachedLineNo = line;
      cachedLineFrom = lnObj.from;
      cachedLineTo = lnObj.to;
    }
    const from = Math.max(0, Math.min(docLen, Math.min(cachedLineTo, cachedLineFrom + startChar)));
    const to = Math.max(from, Math.min(docLen, Math.min(cachedLineTo, from + length)));
    if (to > from) ranges.push(SEMANTIC_MARK_BY_CODE[clsIdx].range(from, to));
  }
  return ranges.length ? Decoration.set(ranges, true) : Decoration.none;
}

export interface LspSemanticTokensResult {
  data?: number[];
  resultId?: string;
  edits?: Array<{ start: number; deleteCount: number; data?: number[] }>;
  tokenTypes?: string[];
  tokenModifiers?: string[];
}

export interface LspSemanticRange {
  start: { line: number; character: number };
  end: { line: number; character: number };
}

const RETRY_BACKOFF_MS = [60, 120, 250, 500, 1000] as const;

export function createLspSemanticTokensExtension(opts: {
  documentUri: string;
  fetchTokens: (
    uri: string,
    opts?: { previousResultId?: string; signal?: AbortSignal },
  ) => Promise<LspSemanticTokensResult | null>;
  fetchRangeTokens?: (
    uri: string,
    range: LspSemanticRange,
    signal?: AbortSignal,
  ) => Promise<LspSemanticTokensResult | null>;
  waitForDidOpen?: () => Promise<void>;
  onServerRefresh?: (cb: () => void) => () => void;
  onProgressIdle?: (cb: () => void) => () => void;
}): Extension {
  const field = StateField.define<DecorationSet>({
    create: (state) => {
      const cached = getCachedSemanticTokens(opts.documentUri, state.doc);
      return cached
        ? buildSemanticDecoSet(state.doc, cached.data, cached.tokenTypes, cached.tokenModifiers)
        : Decoration.none;
    },
    update(decos, tr) {
      for (const ef of tr.effects) {
        if (ef.is(setLspSemanticDecos)) return ef.value;
      }
      return tr.docChanged ? decos.map(tr.changes) : decos;
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  const plugin = ViewPlugin.fromClass(class {
    private timer: ReturnType<typeof setTimeout> | null = null;
    private fullBgTimer: ReturnType<typeof setTimeout> | null = null;
    private inflight: AbortController | null = null;
    private destroyed = false;
    private failures = 0;
    private lastResultId: string | undefined = undefined;
    private lastFullData: number[] | null = null;
    private hasPaintedFull = false;
    private coveredRangeSpan: { from: number; to: number } | null = null;
    private rangeModeActive = false;
    private readonly offServerRefresh: (() => void) | null;
    private readonly offProgressIdle: (() => void) | null;
    private readonly view: EditorView;

    constructor(view: EditorView) {
      this.view = view;
      const cached = getCachedSemanticTokens(opts.documentUri, view.state.doc);
      if (cached) {
        this.lastResultId = cached.resultId;
        this.lastFullData = cached.data;
        this.hasPaintedFull = true;
      }
      this.offServerRefresh = opts.onServerRefresh?.(() => {
        deleteCachedSemanticTokens(opts.documentUri);
        this.lastResultId = undefined;
        this.hasPaintedFull = false;
        this.coveredRangeSpan = null;
        this.failures = 0;
        this.schedule(view, 0, true);
      }) ?? null;
      this.offProgressIdle = opts.onProgressIdle?.(() => {
        if ((!this.hasPaintedFull && !this.rangeModeActive) || this.failures > 0) {
          this.failures = 0;
          this.schedule(view, 0, true);
        }
      }) ?? null;
      if (!cached) {
        // Fire viewport-first range tokens immediately on cold open (zero setTimeout delay).
        void this.refresh(view, true);
      }
    }

    update(u: ViewUpdate) {
      if (u.docChanged) {
        this.failures = 0;
        this.coveredRangeSpan = null;
        this.schedule(u.view, 180, Boolean(opts.fetchRangeTokens && u.state.doc.lines > 60));
        return;
      }
      if (u.viewportChanged && this.rangeModeActive && !this.hasPaintedFull && opts.fetchRangeTokens) {
        const vis = this.visibleLineBounds(u.view);
        if (!this.coveredRangeSpan || vis.from < this.coveredRangeSpan.from || vis.to > this.coveredRangeSpan.to) {
          this.schedule(u.view, 60, true);
        }
      }
    }

    destroy() {
      this.destroyed = true;
      if (this.timer) clearTimeout(this.timer);
      if (this.fullBgTimer) clearTimeout(this.fullBgTimer);
      this.inflight?.abort();
      this.inflight = null;
      this.offServerRefresh?.();
      this.offProgressIdle?.();
    }

    schedule(view: EditorView, delayMs: number, preferRangeFirst: boolean) {
      if (this.timer) clearTimeout(this.timer);
      if (delayMs === 0) {
        this.timer = null;
        void this.refresh(view, preferRangeFirst);
        return;
      }
      this.timer = setTimeout(() => {
        this.timer = null;
        void this.refresh(view, preferRangeFirst);
      }, delayMs);
    }

    private visibleLineBounds(view: EditorView): { from: number; to: number } {
      const { doc } = view.state;
      const vr = view.visibleRanges;
      const from = vr.length ? doc.lineAt(vr[0].from).number : 1;
      const to = vr.length ? doc.lineAt(vr[vr.length - 1].to).number : Math.min(doc.lines, 80);
      return { from, to };
    }

    private visibleLspRange(view: EditorView, marginLines = 0): { range: LspSemanticRange; span: { from: number; to: number } } {
      const { doc } = view.state;
      const vis = this.visibleLineBounds(view);
      const fromLine = Math.max(1, vis.from - marginLines);
      const toLine = Math.min(doc.lines, vis.to + marginLines);
      const endLineObj = doc.line(toLine);
      return {
        span: { from: fromLine, to: toLine },
        range: {
          start: { line: fromLine - 1, character: 0 },
          end: { line: endLineObj.number - 1, character: endLineObj.length },
        },
      };
    }

    private scheduleRetry(view: EditorView, preferRangeFirst: boolean) {
      if (this.destroyed || this.failures >= RETRY_BACKOFF_MS.length) return;
      const delay = RETRY_BACKOFF_MS[this.failures++];
      this.schedule(view, delay, preferRangeFirst);
    }

    async refresh(view: EditorView, preferRangeFirst: boolean) {
      if (this.destroyed || !view.dom.isConnected) return;
      if (this.fullBgTimer) {
        clearTimeout(this.fullBgTimer);
        this.fullBgTimer = null;
      }
      this.inflight?.abort();
      const ac = new AbortController();
      this.inflight = ac;

      const snapshotDoc = view.state.doc;
      try {
        if (opts.waitForDidOpen) {
          await opts.waitForDidOpen();
          if (this.destroyed || ac.signal.aborted || !view.dom.isConnected || view.state.doc !== snapshotDoc) return;
        }

        // Range-plus-margin refresh when supported on large documents (`I18`):
        // avoids scheduling immediate document-wide token rebuilds after range paint.
        if (preferRangeFirst && opts.fetchRangeTokens && snapshotDoc.lines > 60) {
          const { range, span } = this.visibleLspRange(view, SEMANTIC_RANGE_MARGIN_LINES);
          const rangeRes = await opts.fetchRangeTokens(opts.documentUri, range, ac.signal);
          if (this.destroyed || ac.signal.aborted || !view.dom.isConnected || view.state.doc !== snapshotDoc) return;
          if (rangeRes?.data?.length) {
            const tokenTypes = rangeRes.tokenTypes ?? DEFAULT_LSP_TOKEN_TYPES;
            const tokenModifiers = rangeRes.tokenModifiers ?? DEFAULT_LSP_TOKEN_MODIFIERS;
            this.failures = 0;
            this.rangeModeActive = true;
            this.coveredRangeSpan = span;
            view.dispatch({
              effects: setLspSemanticDecos.of(buildSemanticDecoSet(snapshotDoc, rangeRes.data, tokenTypes, tokenModifiers)),
            });
            return;
          }
        }

        const res = await opts.fetchTokens(opts.documentUri, {
          previousResultId: this.lastResultId,
          signal: ac.signal,
        });
        if (this.destroyed || ac.signal.aborted || !view.dom.isConnected || view.state.doc !== snapshotDoc) return;
        if (!res) {
          // Server may still be loading packages on cold start; retry with fast capped backoff.
          if (!this.hasPaintedFull) this.scheduleRetry(view, preferRangeFirst);
          return;
        }

        let resolvedData: number[] | null = null;
        if (Array.isArray(res.data)) {
          resolvedData = res.data;
        } else if (Array.isArray(res.edits) && this.lastFullData) {
          resolvedData = applySemanticTokenEdits(this.lastFullData, res.edits);
        }
        if (!resolvedData?.length) {
          if (!this.hasPaintedFull) this.scheduleRetry(view, preferRangeFirst);
          return;
        }

        this.failures = 0;
        this.hasPaintedFull = true;
        this.lastResultId = res.resultId;
        this.lastFullData = resolvedData;

        const tokenTypes = res.tokenTypes ?? DEFAULT_LSP_TOKEN_TYPES;
        const tokenModifiers = res.tokenModifiers ?? DEFAULT_LSP_TOKEN_MODIFIERS;
        const prev = getCachedSemanticTokens(opts.documentUri, snapshotDoc);
        if (prev && semanticDataEquals(prev.data, resolvedData)) {
          prev.resultId = res.resultId;
          return;
        }
        const fp = docFingerprint(snapshotDoc);
        putCachedSemanticTokens(opts.documentUri, {
          len: fp.len,
          h1: fp.h1,
          h2: fp.h2,
          data: resolvedData,
          resultId: res.resultId,
          tokenTypes,
          tokenModifiers,
        });
        view.dispatch({
          effects: setLspSemanticDecos.of(buildSemanticDecoSet(snapshotDoc, resolvedData, tokenTypes, tokenModifiers)),
        });
      } catch (err) {
        if (this.destroyed || ac.signal.aborted) return;
        if (err instanceof DOMException && err.name === 'AbortError') return;
        this.scheduleRetry(view, preferRangeFirst);
      }
    }
  });

  return [field, plugin];
}
