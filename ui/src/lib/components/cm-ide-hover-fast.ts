// Zero-copy warm-LSP hover helpers & stale-document guard for `cm-ide-hover.ts`.
// Keeps warm mouse hovers from flattening the whole CodeMirror rope via
// `view.state.doc.toString()`, and drops stale async hover/definition replies
// when the user alternates between documents mid-flight.

export interface LazyDocReader {
  read(): string;
  readonly materialized: boolean;
}

export function createLazyDocReader(doc: { toString(): string }): LazyDocReader {
  let cached: string | null = null;
  return {
    read(): string {
      if (cached === null) cached = doc.toString();
      return cached;
    },
    get materialized(): boolean {
      return cached !== null;
    },
  };
}

/** O(1) line-local check for `.ident` selector access (excluding `..` range/spread). */
export function isSelectorTokenOnLine(lineText: string, tokenCol0: number): boolean {
  let p = Math.min(lineText.length, Math.max(0, tokenCol0)) - 1;
  while (p >= 0 && (lineText.charCodeAt(p) === 32 || lineText.charCodeAt(p) === 9)) p--;
  return p >= 0 && lineText.charCodeAt(p) === 46 && (p === 0 || lineText.charCodeAt(p - 1) !== 46);
}

/** True only while the editor view is still mounted on the exact same document revision. */
export function isHoverStillCurrent(
  view: { state: { doc: unknown }; dom?: { isConnected?: boolean } },
  initialDoc: unknown,
): boolean {
  return view.state.doc === initialDoc && view.dom?.isConnected !== false;
}

export interface HoverPipelineCallbacks<TParsed> {
  hoverWord: string;
  warmLsp: boolean;
  filePath: string;
  isCurrent: () => boolean;
  queryPooledHover: () => Promise<string | null> | null;
  queryPooledDef: () => Promise<{ path: string; line: number } | null> | null;
  parsePooledMarkdown: (markdown: string) => TParsed | null;
  queryColdHttpHover: (docText: string) => Promise<TParsed | null>;
  extractLocalSourceFallback: (docText: string) => TParsed | null;
  getDocText: () => string;
}

/**
 * Execute the hover resolution cascade without copying the whole document when
 * a warm pooled LSP client answers directly by `(uri, line, character)`.
 * Returns `null` immediately if the document changed while any RPC was in flight.
 */
export async function resolveIdeHoverPipeline<TParsed>(
  cb: HoverPipelineCallbacks<TParsed>,
): Promise<{ parsed: TParsed | null; stale: boolean }> {
  if (!cb.isCurrent()) return { parsed: null, stale: true };

  let parsed: TParsed | null = null;
  if (cb.hoverWord) {
    const pooledHoverPromise = cb.queryPooledHover();
    if (pooledHoverPromise) {
      const hoverMd = await pooledHoverPromise;
      if (!cb.isCurrent()) return { parsed: null, stale: true };
      if (hoverMd) parsed = cb.parsePooledMarkdown(hoverMd);
    }
  }

  if (!parsed && cb.hoverWord && !cb.warmLsp) {
    parsed = await cb.queryColdHttpHover(cb.getDocText());
    if (!cb.isCurrent()) return { parsed: null, stale: true };
  }

  if (!parsed && cb.hoverWord) {
    let authoritativeDef: { path: string; line: number } | null = null;
    const defPromise = cb.queryPooledDef();
    if (defPromise) {
      const d = await defPromise;
      if (!cb.isCurrent()) return { parsed: null, stale: true };
      if (d) authoritativeDef = { path: d.path, line: d.line };
    }
    if (!authoritativeDef || authoritativeDef.path === cb.filePath) {
      parsed = cb.extractLocalSourceFallback(cb.getDocText());
    }
  }

  return { parsed, stale: !cb.isCurrent() };
}
