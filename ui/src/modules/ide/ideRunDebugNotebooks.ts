// Pure Notebook diagnostics & pre-save hygiene engine for Otto IDE (Pass 5):
// - OT-17.20: Track cell dependencies invalidated by a changed notebook input
// - OT-17.21: Preview embedded output size before saving a notebook
// - OT-17.22: Let users strip selected outputs before committing
// - OT-17.23: Display active kernel ownership and memory pressure

import { safeJsonParseObject } from '../../lib/safeJson.ts';

export const DEFAULT_OVERSIZED_CELL_BYTES = 512 * 1024;

interface NotebookCellJson {
  cell_type?: string;
  id?: string;
  source?: string | string[];
  execution_count?: number | null;
  outputs?: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

interface NotebookDocJson {
  cells?: NotebookCellJson[];
  [key: string]: unknown;
}

function parseNotebookDoc(rawIpynb: string): NotebookDocJson | null {
  const obj = safeJsonParseObject<NotebookDocJson | null>(rawIpynb, null);
  if (!obj || !Array.isArray(obj.cells)) return null;
  return obj;
}

function cellSourceText(cell: NotebookCellJson): string {
  if (typeof cell.source === 'string') return cell.source;
  if (Array.isArray(cell.source)) return cell.source.filter((s): s is string => typeof s === 'string').join('');
  return '';
}

const PY_KEYWORDS = new Set([
  'False', 'None', 'True', 'and', 'as', 'assert', 'async', 'await', 'break', 'class', 'continue',
  'def', 'del', 'elif', 'else', 'except', 'finally', 'for', 'from', 'global', 'if', 'import', 'in',
  'is', 'lambda', 'nonlocal', 'not', 'or', 'pass', 'raise', 'return', 'try', 'while', 'with', 'yield',
  'print', 'len', 'range', 'sum', 'min', 'max', 'int', 'float', 'str', 'list', 'dict', 'set', 'tuple',
  'bool', 'enumerate', 'zip', 'open',
]);

function isIdent(s: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(s);
}

const UTF8_ENCODER = new TextEncoder();

export function utf8ByteLength(text: string): number {
  return UTF8_ENCODER.encode(text).byteLength;
}

function stripPythonStringsPreservingFstringExprs(code: string): string {
  let out = '';
  let i = 0;
  while (i < code.length) {
    const ch = code[i];
    if (ch === '"' || ch === "'") {
      let p = i;
      while (p > 0 && /[A-Za-z]/.test(code[p - 1])) p--;
      const prefixOk = p === 0 || !/[A-Za-z0-9_]/.test(code[p - 1]);
      const prefix = prefixOk ? code.slice(p, i) : '';
      const isFstring = /[fF]/.test(prefix);
      const quote = ch;
      const triple = code[i + 1] === quote && code[i + 2] === quote;
      i += triple ? 3 : 1;
      out += ' ';
      let prevBs = false;
      let braceDepth = 0;
      let inFormatSpec = false;
      while (i < code.length) {
        const c = code[i];
        if (braceDepth === 0) {
          if (triple && !prevBs && code[i] === quote && code[i + 1] === quote && code[i + 2] === quote) {
            i += 3;
            break;
          }
          if (!triple && c === quote && !prevBs) {
            i += 1;
            break;
          }
          if (isFstring && !prevBs && c === '{') {
            if (code[i + 1] === '{') {
              i += 2;
              prevBs = false;
              continue;
            }
            braceDepth = 1;
            inFormatSpec = false;
            out += ' ';
            i += 1;
            prevBs = false;
            continue;
          }
          prevBs = c === '\\' && !prevBs;
          i += 1;
        } else {
          if (c === '{') {
            braceDepth += 1;
            if (!inFormatSpec) out += ' ';
          } else if (c === '}') {
            braceDepth -= 1;
            if (braceDepth === 0) inFormatSpec = false;
            out += ' ';
          } else if (c === ':' && braceDepth === 1) {
            inFormatSpec = true;
            out += ' ';
          } else if (!inFormatSpec) {
            out += c;
          }
          i += 1;
        }
      }
      out += ' ';
    } else {
      out += ch;
      i += 1;
    }
  }
  return out;
}

function collectIdentsFromExpr(expr: string, locallyDefined: ReadonlySet<string>, refs: Set<string>): void {
  const cleaned = stripPythonStringsPreservingFstringExprs(expr);
  let token = '';
  let prevNonIdent = '';
  for (let i = 0; i < cleaned.length; i++) {
    const ch = cleaned[i];
    if (/[A-Za-z0-9_]/.test(ch)) {
      token += ch;
    } else {
      if (token) {
        if (prevNonIdent !== '.' && isIdent(token) && !PY_KEYWORDS.has(token) && !locallyDefined.has(token)) {
          refs.add(token);
        }
        token = '';
      }
      prevNonIdent = ch;
    }
  }
  if (token && prevNonIdent !== '.' && isIdent(token) && !PY_KEYWORDS.has(token) && !locallyDefined.has(token)) {
    refs.add(token);
  }
}

function parseAssignmentTargets(lhs: string): string[] {
  const lhsClean = lhs.split(':')[0];
  const out: string[] = [];
  for (const target of lhsClean.split(',')) {
    const t = target.trim().replace(/[()]/g, '');
    if (isIdent(t)) out.push(t);
  }
  return out;
}

function splitAssignment(line: string): { lhs: string; rhs: string; augmented: boolean } | null {
  let depth = 0;
  let quote: string | null = null;
  let prevBs = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quote) {
      if (ch === quote && !prevBs) quote = null;
      prevBs = ch === '\\' && !prevBs;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '(' || ch === '[' || ch === '{') {
      depth++;
    } else if (ch === ')' || ch === ']' || ch === '}') {
      depth = Math.max(0, depth - 1);
    } else if (ch === '=' && depth === 0) {
      const next = line[i + 1];
      const prev = i > 0 ? line[i - 1] : '';
      if (next === '=' || prev === '!' || prev === '<' || prev === '>' || prev === '=') continue;
      if (/[+\-*/%&|^@]/.test(prev)) {
        const start = i >= 2 && line[i - 2] === prev && (prev === '*' || prev === '/') ? i - 2 : i - 1;
        return { lhs: line.slice(0, start), rhs: line.slice(i + 1), augmented: true };
      }
      if (i >= 2 && ((line[i - 2] === '<' && prev === '<') || (line[i - 2] === '>' && prev === '>'))) {
        return { lhs: line.slice(0, i - 2), rhs: line.slice(i + 1), augmented: true };
      }
      return { lhs: line.slice(0, i), rhs: line.slice(i + 1), augmented: false };
    }
  }
  return null;
}

function extractCellDefinesAndRefs(source: string): { defines: Set<string>; refs: Set<string> } {
  const defines = new Set<string>();
  const locallyDefined = new Set<string>();
  const refs = new Set<string>();

  for (const raw of source.split('\n')) {
    const isIndented = raw.startsWith(' ') || raw.startsWith('\t');
    const line = raw.split('#')[0].trim();
    if (!line) continue;

    if (isIndented) {
      collectIdentsFromExpr(line, locallyDefined, refs);
      continue;
    }

    const defMatch = /^(?:async\s+def|def|class)\s+([A-Za-z_][A-Za-z0-9_]*)/.exec(line);
    if (defMatch) {
      if (line.startsWith('class ')) {
        const pStart = line.indexOf('(');
        const pEnd = line.lastIndexOf(')');
        if (pStart > 0 && pEnd > pStart) {
          collectIdentsFromExpr(line.slice(pStart + 1, pEnd), locallyDefined, refs);
        }
      }
      defines.add(defMatch[1]);
      locallyDefined.add(defMatch[1]);
      continue;
    }
    if (line.startsWith('import ')) {
      for (const part of line.slice(7).split(',')) {
        const p = part.trim();
        const asIdx = p.indexOf(' as ');
        const bound = asIdx >= 0 ? p.slice(asIdx + 4).trim() : p.split('.')[0].trim();
        if (isIdent(bound)) {
          defines.add(bound);
          locallyDefined.add(bound);
        }
      }
      continue;
    }
    if (line.startsWith('from ')) {
      const impIdx = line.indexOf(' import ');
      if (impIdx > 0) {
        for (const part of line.slice(impIdx + 8).split(',')) {
          const p = part.trim().replace(/[()]/g, '');
          const asIdx = p.indexOf(' as ');
          const bound = asIdx >= 0 ? p.slice(asIdx + 4).trim() : p;
          if (isIdent(bound)) {
            defines.add(bound);
            locallyDefined.add(bound);
          }
        }
      }
      continue;
    }
    if (line.startsWith('for ')) {
      const inIdx = line.indexOf(' in ');
      if (inIdx > 4) {
        const lhs = line.slice(4, inIdx);
        const iterable = line.slice(inIdx + 4).replace(/:$/, '');
        collectIdentsFromExpr(iterable, locallyDefined, refs);
        for (const t of parseAssignmentTargets(lhs)) {
          defines.add(t);
          locallyDefined.add(t);
        }
        continue;
      }
    }

    const assign = splitAssignment(line);
    if (assign) {
      // Read RHS (and LHS for augmented assignments like `x += 1`) BEFORE binding LHS targets.
      if (assign.augmented) collectIdentsFromExpr(assign.lhs, locallyDefined, refs);
      collectIdentsFromExpr(assign.rhs, locallyDefined, refs);
      const targets = parseAssignmentTargets(assign.lhs);
      if (targets.length === 0 && !assign.augmented) {
        collectIdentsFromExpr(assign.lhs, locallyDefined, refs);
      }
      for (const t of targets) {
        defines.add(t);
        locallyDefined.add(t);
      }
      continue;
    }

    collectIdentsFromExpr(line, locallyDefined, refs);
  }
  return { defines, refs };
}

// ---------------------------------------------------------------------------
// OT-17.20: Track cell dependencies invalidated by a changed notebook input
// ---------------------------------------------------------------------------

export interface CellSymbolDependency {
  cellIndex: number;
  cellId: string | null;
  defines: string[];
  references: string[];
  dependsOnCells: number[];
}

export interface InvalidatedCellEntry {
  cellIndex: number;
  cellId: string | null;
  invalidatedByCell: number;
  viaSymbols: string[];
  depth: number;
}

export interface NotebookInvalidationReport {
  changedCellIndex: number;
  changedSymbols: string[];
  invalidatedCells: InvalidatedCellEntry[];
  graph: CellSymbolDependency[];
}

export function analyzeNotebookCellDependencies(rawIpynb: string): CellSymbolDependency[] {
  const doc = parseNotebookDoc(rawIpynb);
  if (!doc || !doc.cells) return [];

  const lastDef = new Map<string, number>();
  const deps: CellSymbolDependency[] = [];

  for (let idx = 0; idx < doc.cells.length; idx++) {
    const cell = doc.cells[idx];
    if (cell.cell_type !== 'code') continue;
    const source = cellSourceText(cell);
    const { defines, refs } = extractCellDefinesAndRefs(source);

    const upstream = new Set<number>();
    for (const sym of refs) {
      const defCell = lastDef.get(sym);
      if (defCell != null && defCell !== idx) upstream.add(defCell);
    }
    for (const sym of defines) lastDef.set(sym, idx);

    deps.push({
      cellIndex: idx,
      cellId: typeof cell.id === 'string' ? cell.id : null,
      defines: [...defines].sort(),
      references: [...refs].sort(),
      dependsOnCells: [...upstream].sort((a, b) => a - b),
    });
  }
  return deps;
}

export function findInvalidatedNotebookCells(
  rawIpynb: string,
  changedCellIndex: number,
): NotebookInvalidationReport {
  const graph = analyzeNotebookCellDependencies(rawIpynb);
  const byIdx = new Map(graph.map((c) => [c.cellIndex, c]));
  const changedSymbols = byIdx.get(changedCellIndex)?.defines ?? [];

  const visited = new Set<number>([changedCellIndex]);
  const invalidatedCells: InvalidatedCellEntry[] = [];
  const queue: Array<{ idx: number; depth: number }> = [{ idx: changedCellIndex, depth: 0 }];

  while (queue.length > 0) {
    const cur = queue.shift();
    if (!cur) break;
    const srcDefs = new Set(byIdx.get(cur.idx)?.defines ?? []);
    for (const node of graph) {
      if (node.cellIndex <= cur.idx || visited.has(node.cellIndex)) continue;
      if (!node.dependsOnCells.includes(cur.idx)) continue;
      const viaSymbols = node.references.filter((r) => srcDefs.has(r));
      visited.add(node.cellIndex);
      invalidatedCells.push({
        cellIndex: node.cellIndex,
        cellId: node.cellId,
        invalidatedByCell: cur.idx,
        viaSymbols,
        depth: cur.depth + 1,
      });
      queue.push({ idx: node.cellIndex, depth: cur.depth + 1 });
    }
  }

  invalidatedCells.sort((a, b) => a.cellIndex - b.cellIndex);
  return { changedCellIndex, changedSymbols, invalidatedCells, graph };
}

// ---------------------------------------------------------------------------
// OT-17.21: Preview embedded output size before saving a notebook
// ---------------------------------------------------------------------------

export type OutputBloatRisk = 'low' | 'moderate' | 'high';

export interface CellOutputSizeEntry {
  cellIndex: number;
  cellId: string | null;
  outputCount: number;
  outputBytes: number;
  mimeBytes: Record<string, number>;
  exceedsThreshold: boolean;
}

export interface NotebookOutputSizePreview {
  totalNotebookBytes: number;
  totalOutputBytes: number;
  outputSharePct: number;
  thresholdBytes: number;
  bloatRisk: OutputBloatRisk;
  mimeTotals: Record<string, number>;
  oversizedCellIndices: number[];
  cells: CellOutputSizeEntry[];
  summary: string;
}

export function previewEmbeddedOutputSize(
  rawIpynb: string,
  oversizedThresholdBytes = DEFAULT_OVERSIZED_CELL_BYTES,
): NotebookOutputSizePreview | null {
  const doc = parseNotebookDoc(rawIpynb);
  if (!doc || !doc.cells) return null;

  const threshold = oversizedThresholdBytes > 0 ? oversizedThresholdBytes : DEFAULT_OVERSIZED_CELL_BYTES;
  const totalNotebookBytes = utf8ByteLength(rawIpynb);
  let totalOutputBytes = 0;
  const mimeTotals: Record<string, number> = {};
  const oversizedCellIndices: number[] = [];
  const cells: CellOutputSizeEntry[] = [];

  const docCells: NotebookCellJson[] = doc.cells;
  for (let idx = 0; idx < docCells.length; idx++) {
    const cell: NotebookCellJson = docCells[idx];
    const outputs: Array<Record<string, unknown>> = Array.isArray(cell.outputs) ? cell.outputs : [];
    if (outputs.length === 0) continue;

    let cellBytes = 0;
    const mimeBytes: Record<string, number> = {};

    for (const out of outputs) {
      const outBytes = utf8ByteLength(JSON.stringify(out));
      cellBytes += outBytes;
      const data = out.data;
      if (data && typeof data === 'object' && !Array.isArray(data)) {
        for (const [mime, payload] of Object.entries(data as Record<string, unknown>)) {
          const b = utf8ByteLength(JSON.stringify(payload));
          mimeBytes[mime] = (mimeBytes[mime] ?? 0) + b;
          mimeTotals[mime] = (mimeTotals[mime] ?? 0) + b;
        }
      } else {
        const kind = typeof out.output_type === 'string' ? out.output_type : 'other';
        mimeBytes[kind] = (mimeBytes[kind] ?? 0) + outBytes;
        mimeTotals[kind] = (mimeTotals[kind] ?? 0) + outBytes;
      }
    }

    totalOutputBytes += cellBytes;
    const exceeds = cellBytes >= threshold;
    if (exceeds) oversizedCellIndices.push(idx);
    cells.push({
      cellIndex: idx,
      cellId: typeof cell.id === 'string' ? cell.id : null,
      outputCount: outputs.length,
      outputBytes: cellBytes,
      mimeBytes,
      exceedsThreshold: exceeds,
    });
  }

  const outputSharePct = totalNotebookBytes === 0 ? 0 : Math.min(100, Math.floor((totalOutputBytes * 100) / totalNotebookBytes));
  const bloatRisk: OutputBloatRisk =
    totalOutputBytes >= threshold * 2 || oversizedCellIndices.length > 0
      ? 'high'
      : totalOutputBytes >= Math.floor(threshold / 4) || outputSharePct >= 50
        ? 'moderate'
        : 'low';

  return {
    totalNotebookBytes,
    totalOutputBytes,
    outputSharePct,
    thresholdBytes: threshold,
    bloatRisk,
    mimeTotals,
    oversizedCellIndices,
    cells,
    summary: `Embedded outputs use ${totalOutputBytes} bytes (${outputSharePct}% of ${totalNotebookBytes} total bytes); ${oversizedCellIndices.length} oversized.`,
  };
}

// ---------------------------------------------------------------------------
// OT-17.22: Let users strip selected outputs before committing
// ---------------------------------------------------------------------------

export interface OutputStripSelection {
  cellIndices?: readonly number[];
  mimeTypes?: readonly string[];
  minOutputBytes?: number | null;
  clearExecutionCounts?: boolean;
}

export interface NotebookOutputStripResult {
  cleanedIpynb: string;
  originalBytes: number;
  cleanedBytes: number;
  bytesSaved: number;
  strippedCellIndices: number[];
  strippedOutputItems: number;
  preservedOutputItems: number;
}

export function stripSelectedNotebookOutputs(
  rawIpynb: string,
  selection: OutputStripSelection,
): NotebookOutputStripResult | null {
  const doc = parseNotebookDoc(rawIpynb);
  if (!doc || !doc.cells) return null;

  const originalBytes = utf8ByteLength(rawIpynb);
  const selectedCells = new Set(selection.cellIndices ?? []);
  const selectedMimes = new Set(selection.mimeTypes ?? []);
  const minBytes = selection.minOutputBytes ?? null;
  const filterAllCells = selectedCells.size === 0 && (selectedMimes.size > 0 || minBytes != null);

  const strippedCellIndices: number[] = [];
  let strippedOutputItems = 0;
  let preservedOutputItems = 0;

  for (let idx = 0; idx < doc.cells.length; idx++) {
    const cell = doc.cells[idx];
    if (!Array.isArray(cell.outputs)) continue;
    const isSelected = filterAllCells || selectedCells.has(idx);
    if (!isSelected) {
      preservedOutputItems += cell.outputs.length;
      continue;
    }

    let cellModified = false;
    const kept: Array<Record<string, unknown>> = [];

    for (const out of cell.outputs) {
      const outBytes = utf8ByteLength(JSON.stringify(out));
      const meetsSize = minBytes == null || outBytes >= minBytes;

      if (selectedMimes.size === 0) {
        if (meetsSize) {
          strippedOutputItems++;
          cellModified = true;
        } else {
          preservedOutputItems++;
          kept.push(out);
        }
      } else if (out.data && typeof out.data === 'object' && !Array.isArray(out.data)) {
        const nextData: Record<string, unknown> = { ...(out.data as Record<string, unknown>) };
        let removedAny = false;
        if (meetsSize) {
          for (const mime of selectedMimes) {
            if (Object.prototype.hasOwnProperty.call(nextData, mime)) {
              delete nextData[mime];
              removedAny = true;
            }
          }
        }
        if (removedAny) {
          cellModified = true;
          if (Object.keys(nextData).length === 0) {
            strippedOutputItems++;
          } else {
            preservedOutputItems++;
            kept.push({ ...out, data: nextData });
          }
        } else {
          preservedOutputItems++;
          kept.push(out);
        }
      } else {
        const kind = typeof out.output_type === 'string' ? out.output_type : '';
        if (meetsSize && selectedMimes.has(kind)) {
          strippedOutputItems++;
          cellModified = true;
        } else {
          preservedOutputItems++;
          kept.push(out);
        }
      }
    }

    cell.outputs = kept;
    if (cellModified) {
      strippedCellIndices.push(idx);
      if (selection.clearExecutionCounts && kept.length === 0) {
        cell.execution_count = null;
      }
    }
  }

  const cleanedIpynb = JSON.stringify(doc, null, 2);
  const cleanedBytes = utf8ByteLength(cleanedIpynb);
  return {
    cleanedIpynb,
    originalBytes,
    cleanedBytes,
    bytesSaved: Math.max(0, originalBytes - cleanedBytes),
    strippedCellIndices,
    strippedOutputItems,
    preservedOutputItems,
  };
}

// ---------------------------------------------------------------------------
// OT-17.23: Display active kernel ownership and memory pressure
// ---------------------------------------------------------------------------

export type KernelPressureLevel = 'normal' | 'elevated' | 'high' | 'critical';

export interface ActiveKernelOwnershipInput {
  kernelId: string;
  owner: string;
  projectKey: string;
  notebookPath: string;
  configId: string;
  configName: string;
  language: string;
  interpreter: string;
  state: 'starting' | 'idle' | 'busy' | 'dead';
  pid?: number | null;
  rssBytes: number;
  idleSecs: number;
}

export interface ActiveKernelOwnershipRow extends ActiveKernelOwnershipInput {
  /** Composite stable row key (`kernelId\0owner\0projectKey\0notebookPath`) so two notebooks
   *  sharing a kernelspec never collide (OT-17.23). */
  rowKey: string;
  shareOfBudgetPct: number;
  evictionCandidate: boolean;
}

export function kernelOwnershipRowKey(
  k: Pick<ActiveKernelOwnershipInput, 'kernelId' | 'owner' | 'projectKey' | 'notebookPath'>,
): string {
  return `${k.kernelId}\u0000${k.owner}\u0000${k.projectKey}\u0000${k.notebookPath}`;
}

export interface KernelOwnershipPressureReport {
  totalKernels: number;
  maxKernels: number;
  totalRssBytes: number;
  memoryBudgetBytes: number;
  utilizationPct: number;
  pressureLevel: KernelPressureLevel;
  kernels: ActiveKernelOwnershipRow[];
  recommendedAction: string | null;
}

export function summarizeKernelOwnershipAndPressure(
  activeKernels: readonly ActiveKernelOwnershipInput[],
  memoryBudgetBytes: number,
  maxKernels = 12,
): KernelOwnershipPressureReport {
  const budget = Math.max(1, memoryBudgetBytes);
  const totalRssBytes = activeKernels.reduce((acc, k) => acc + Math.max(0, k.rssBytes), 0);
  const utilizationPct = Math.min(100, Math.floor((totalRssBytes * 100) / budget));
  const slotPressure = activeKernels.length >= maxKernels;

  const pressureLevel: KernelPressureLevel =
    utilizationPct >= 90 || slotPressure
      ? 'critical'
      : utilizationPct >= 75
        ? 'high'
        : utilizationPct >= 50
          ? 'elevated'
          : 'normal';

  let evictionKey: string | null = null;
  if (pressureLevel !== 'normal') {
    const idleKernels = activeKernels
      .filter((k) => k.state === 'idle')
      .sort((a, b) => b.idleSecs - a.idleSecs || b.rssBytes - a.rssBytes);
    evictionKey = idleKernels[0] ? kernelOwnershipRowKey(idleKernels[0]) : null;
  }

  const kernels: ActiveKernelOwnershipRow[] = activeKernels
    .map((k) => {
      const rowKey = kernelOwnershipRowKey(k);
      return {
        ...k,
        rowKey,
        shareOfBudgetPct: Math.min(100, Math.floor((Math.max(0, k.rssBytes) * 100) / budget)),
        evictionCandidate: evictionKey === rowKey,
      };
    })
    .sort((a, b) => b.rssBytes - a.rssBytes);

  let recommendedAction: string | null = null;
  if (pressureLevel === 'elevated') {
    recommendedAction = 'Memory usage is elevated; shut down idle notebook kernels to stay within budget.';
  } else if (pressureLevel === 'high' || pressureLevel === 'critical') {
    const evict = kernels.find((k) => k.evictionCandidate);
    recommendedAction = evict
      ? `Memory pressure is ${pressureLevel}: shut down idle kernel “${evict.notebookPath}” (${evict.configName}, owned by ${evict.owner}) to reclaim ${Math.round(evict.rssBytes / (1024 * 1024))} MiB.`
      : `Memory pressure is ${pressureLevel} (${utilizationPct}% of budget across ${activeKernels.length} active kernels).`;
  }

  return {
    totalKernels: activeKernels.length,
    maxKernels,
    totalRssBytes,
    memoryBudgetBytes: budget,
    utilizationPct,
    pressureLevel,
    kernels,
    recommendedAction,
  };
}

// ---------------------------------------------------------------------------
// OT-17.03: Tie notebook reproducibility reports to verified document version
// ---------------------------------------------------------------------------

export interface NotebookReproVerificationToken {
  reqSeq: number;
  path: string;
  version: number;
  rawIpynb: string;
}

/**
 * Tracks notebook document versions for clean-replay reproducibility verification (OT-17.03):
 * - Invalidates any previously verified report immediately on edit or path change.
 * - Ignores stale/late responses whose `(path, version, rawIpynb)` no longer match the current buffer.
 */
export class NotebookReproGuard<TReport> {
  #path = '';
  #version = 0;
  #rawIpynb = '';
  #reqSeq = 0;
  #verified: { path: string; version: number; rawIpynb: string; report: TReport } | null = null;

  get version(): number {
    return this.#version;
  }

  get report(): TReport | null {
    if (!this.#verified) return null;
    if (
      this.#verified.path !== this.#path ||
      this.#verified.version !== this.#version ||
      this.#verified.rawIpynb !== this.#rawIpynb
    ) {
      return null;
    }
    return this.#verified.report;
  }

  setPath(path: string, rawIpynb = ''): void {
    if (path === this.#path && rawIpynb === this.#rawIpynb) return;
    this.#path = path;
    this.#rawIpynb = rawIpynb;
    this.#version += 1;
    this.#reqSeq += 1;
    this.#verified = null;
  }

  markEdited(path: string, nextRawIpynb: string): void {
    if (path === this.#path && nextRawIpynb === this.#rawIpynb) return;
    this.#path = path;
    this.#rawIpynb = nextRawIpynb;
    this.#version += 1;
    this.#verified = null;
  }

  beginVerification(path: string, rawIpynb: string): NotebookReproVerificationToken {
    if (path !== this.#path || rawIpynb !== this.#rawIpynb) {
      this.#path = path;
      this.#rawIpynb = rawIpynb;
      this.#version += 1;
    }
    this.#reqSeq += 1;
    this.#verified = null;
    return {
      reqSeq: this.#reqSeq,
      path: this.#path,
      version: this.#version,
      rawIpynb: this.#rawIpynb,
    };
  }

  isLatestRequest(token: NotebookReproVerificationToken): boolean {
    return token.reqSeq === this.#reqSeq;
  }

  /** Commit a completed report ONLY if the buffer has not changed since `beginVerification`. */
  commitVerification(token: NotebookReproVerificationToken, report: TReport): boolean {
    if (
      token.reqSeq !== this.#reqSeq ||
      token.path !== this.#path ||
      token.version !== this.#version ||
      token.rawIpynb !== this.#rawIpynb
    ) {
      return false;
    }
    this.#verified = {
      path: token.path,
      version: token.version,
      rawIpynb: token.rawIpynb,
      report,
    };
    return true;
  }
}
