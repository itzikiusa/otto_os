// Persistent named editor selections across file renames (OT-16.10) and
// semantic fold preservation around unchanged functions after external saves (OT-16.22).
// Pure TypeScript (no Svelte runes) so both the IDE editor and `node --test` share it.

import { newId } from '../../../lib/id.ts';
import { safeJsonParseArray } from '../../../lib/safeJson.ts';
import type { StorageLike } from '../store/ideRemoteRecovery.ts';

// ── OT-16.10: Persist named editor selections across file renames ───────────

export const NAMED_SELECTIONS_STORAGE_KEY = 'otto.ide.namedSelections.v1';
export const MAX_NAMED_SELECTIONS = 100;

export interface NamedEditorSelection {
  id: string;
  name: string;
  path: string;
  /** 1-based inclusive line and column coordinates. */
  fromLine: number;
  fromCol: number;
  toLine: number;
  toCol: number;
  selectedText: string;
  anchorLineText: string;
  contextBefore: string;
  contextAfter: string;
  createdAt: number;
  updatedAt: number;
}

export interface RebindRenameResult {
  reboundCount: number;
  updatedSelections: NamedEditorSelection[];
  affectedIds: string[];
}

export interface ResolvedNamedSelection {
  selection: NamedEditorSelection;
  fromLine: number;
  fromCol: number;
  toLine: number;
  toCol: number;
  relocated: boolean;
  found: boolean;
  reason: string;
}

function normalizePath(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

function getDefaultStorage(): StorageLike | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

function isNamedSelection(v: unknown): v is NamedEditorSelection {
  if (!v || typeof v !== 'object') return false;
  const o = v as Record<string, unknown>;
  return (
    typeof o.id === 'string' &&
    typeof o.name === 'string' &&
    typeof o.path === 'string' &&
    typeof o.fromLine === 'number' &&
    typeof o.toLine === 'number' &&
    typeof o.selectedText === 'string'
  );
}

export function readNamedSelections(storage: StorageLike | null = getDefaultStorage()): NamedEditorSelection[] {
  if (!storage) return [];
  const raw = storage.getItem(NAMED_SELECTIONS_STORAGE_KEY);
  return safeJsonParseArray<unknown>(raw, []).filter(isNamedSelection);
}

export function writeNamedSelections(
  selections: readonly NamedEditorSelection[],
  storage: StorageLike | null = getDefaultStorage(),
): boolean {
  if (!storage) return false;
  try {
    const bounded = selections.slice(-MAX_NAMED_SELECTIONS);
    storage.setItem(NAMED_SELECTIONS_STORAGE_KEY, JSON.stringify(bounded));
    return true;
  } catch {
    return false;
  }
}

export function createNamedSelection(opts: {
  name: string;
  path: string;
  documentText: string;
  fromLine: number;
  fromCol: number;
  toLine: number;
  toCol: number;
  selectedText: string;
  now?: number;
}): NamedEditorSelection {
  const lines = opts.documentText.replace(/\r\n?/g, '\n').split('\n');
  const idx = Math.max(0, Math.min(lines.length - 1, opts.fromLine - 1));
  const ts = opts.now ?? Date.now();
  return {
    id: `sel_${newId()}`,
    name: opts.name.trim() || `Selection ${opts.fromLine}:${opts.fromCol}`,
    path: normalizePath(opts.path),
    fromLine: Math.max(1, opts.fromLine),
    fromCol: Math.max(1, opts.fromCol),
    toLine: Math.max(opts.fromLine, opts.toLine),
    toCol: Math.max(1, opts.toCol),
    selectedText: opts.selectedText.slice(0, 4000),
    anchorLineText: lines[idx] ?? '',
    contextBefore: idx > 0 ? lines[idx - 1] ?? '' : '',
    contextAfter: idx + 1 < lines.length ? lines[idx + 1] ?? '' : '',
    createdAt: ts,
    updatedAt: ts,
  };
}

/**
 * Rebind persisted named selections across single-file or directory renames/moves.
 * When `cancelled` is true, returns the existing selections unchanged and writes nothing.
 */
export function rebindNamedSelectionsOnRename(opts: {
  selections: readonly NamedEditorSelection[];
  oldPath: string;
  newPath: string;
  cancelled?: boolean;
  storage?: StorageLike | null;
  now?: number;
}): RebindRenameResult {
  if (opts.cancelled) {
    return {
      reboundCount: 0,
      updatedSelections: [...opts.selections],
      affectedIds: [],
    };
  }
  const oldNorm = normalizePath(opts.oldPath);
  const newNorm = normalizePath(opts.newPath);
  const ts = opts.now ?? Date.now();
  const affectedIds: string[] = [];

  const updatedSelections = opts.selections.map((sel) => {
    const p = normalizePath(sel.path);
    if (p === oldNorm) {
      affectedIds.push(sel.id);
      return { ...sel, path: newNorm, updatedAt: ts };
    }
    if (p.startsWith(`${oldNorm}/`)) {
      const next = `${newNorm}${p.slice(oldNorm.length)}`;
      affectedIds.push(sel.id);
      return { ...sel, path: next, updatedAt: ts };
    }
    return sel;
  });

  if (affectedIds.length > 0 && opts.storage) {
    writeNamedSelections(updatedSelections, opts.storage);
  }
  return {
    reboundCount: affectedIds.length,
    updatedSelections,
    affectedIds,
  };
}

/**
 * Resolve a named selection inside potentially edited document text (e.g. after
 * unsaved edits or external saves shifted lines) using anchor & context matching.
 */
export function resolveNamedSelectionAnchor(
  selection: NamedEditorSelection,
  currentDocumentText: string,
): ResolvedNamedSelection {
  const lines = currentDocumentText.replace(/\r\n?/g, '\n').split('\n');
  const lineSpan = Math.max(0, selection.toLine - selection.fromLine);
  const origIdx = selection.fromLine - 1;

  if (origIdx >= 0 && origIdx < lines.length && lines[origIdx] === selection.anchorLineText) {
    return {
      selection,
      fromLine: selection.fromLine,
      fromCol: selection.fromCol,
      toLine: Math.min(lines.length, selection.toLine),
      toCol: selection.toCol,
      relocated: false,
      found: true,
      reason: 'Selection anchor matched original line.',
    };
  }

  let bestIdx = -1;
  let bestScore = -1;
  for (let i = 0; i < lines.length; i++) {
    if (lines[i] !== selection.anchorLineText) continue;
    let score = 10;
    if (selection.contextBefore && i > 0 && lines[i - 1] === selection.contextBefore) score += 5;
    if (selection.contextAfter && i + 1 < lines.length && lines[i + 1] === selection.contextAfter) score += 5;
    const distPenalty = Math.min(4, Math.abs(i - origIdx) / 50);
    score -= distPenalty;
    if (score > bestScore) {
      bestScore = score;
      bestIdx = i;
    }
  }

  if (bestIdx >= 0) {
    const newFromLine = bestIdx + 1;
    return {
      selection,
      fromLine: newFromLine,
      fromCol: selection.fromCol,
      toLine: Math.min(lines.length, newFromLine + lineSpan),
      toCol: selection.toCol,
      relocated: newFromLine !== selection.fromLine,
      found: true,
      reason: `Relocated selection from line ${selection.fromLine} to line ${newFromLine} after file edits.`,
    };
  }

  return {
    selection,
    fromLine: Math.min(Math.max(1, selection.fromLine), Math.max(1, lines.length)),
    fromCol: selection.fromCol,
    toLine: Math.min(Math.max(1, selection.toLine), Math.max(1, lines.length)),
    toCol: selection.toCol,
    relocated: false,
    found: false,
    reason: 'Original anchor line was modified or removed; fell back to clamped coordinates.',
  };
}

// ── OT-16.22: Preserve folding around unchanged functions after external saves

export interface FoldRangeInput {
  /** 1-based inclusive start and end lines of a folded region. */
  startLine: number;
  endLine: number;
}

export interface SemanticFoldAnchor {
  id: string;
  symbolName: string | null;
  headerLine: string;
  bodyFingerprint: string;
  startLine: number;
  endLine: number;
  lineCount: number;
}

export interface RemappedFoldEntry {
  anchor: SemanticFoldAnchor;
  status: 'preserved' | 'shifted' | 'dropped_modified' | 'dropped_removed';
  nextStartLine: number | null;
  nextEndLine: number | null;
  reason: string;
}

export interface FoldRemapReport {
  preservedFolds: FoldRangeInput[];
  entries: RemappedFoldEntry[];
  preservedCount: number;
  shiftedCount: number;
  droppedCount: number;
}

const FN_HEADER_RE =
  /^\s*(?:export\s+)?(?:async\s+)?(?:pub(?:\([^)]*\))?\s+)?(?:fn|function|func|def|class|struct|interface|trait|impl)\s+([A-Za-z_]\w*)/;

function extractSymbolFromHeader(line: string): string | null {
  const m = FN_HEADER_RE.exec(line);
  if (m) return m[1];
  const goRecv = /^\s*func\s*\([^)]*\)\s*([A-Za-z_]\w*)/.exec(line);
  if (goRecv) return goRecv[1];
  const method = /^\s*(?:public|private|protected|static|async|\s)*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?::[^{]+)?\{/.exec(line);
  return method ? method[1] : null;
}

function fingerprintBlock(lines: readonly string[]): string {
  // Deterministic lightweight FNV-1a 32-bit hash of trimmed block body.
  let h = 0x811c9dc5;
  const payload = lines.map((l) => l.trimEnd()).join('\n');
  for (let i = 0; i < payload.length; i++) {
    h ^= payload.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return `${lines.length}:${h.toString(16)}`;
}

/** Capture semantic fold anchors for all active folded ranges in `documentText`. */
export function captureSemanticFolds(
  documentText: string,
  folds: readonly FoldRangeInput[],
): SemanticFoldAnchor[] {
  const lines = documentText.replace(/\r\n?/g, '\n').split('\n');
  const out: SemanticFoldAnchor[] = [];
  for (let i = 0; i < folds.length; i++) {
    const f = folds[i];
    const startIdx = Math.max(0, f.startLine - 1);
    const endIdx = Math.min(lines.length - 1, f.endLine - 1);
    if (startIdx > endIdx) continue;
    const block = lines.slice(startIdx, endIdx + 1);
    const headerLine = block[0] ?? '';
    out.push({
      id: `fold_${i + 1}_${f.startLine}_${f.endLine}`,
      symbolName: extractSymbolFromHeader(headerLine),
      headerLine,
      bodyFingerprint: fingerprintBlock(block),
      startLine: f.startLine,
      endLine: f.endLine,
      lineCount: block.length,
    });
  }
  return out;
}

/**
 * Remap captured folds onto `updatedDocumentText` (after an external save or
 * 3-way merge) so folds around unchanged functions stay folded at their new
 * line ranges, while folds whose function body actually changed are cleanly unfolded.
 */
export function remapFoldsAfterExternalSave(
  anchors: readonly SemanticFoldAnchor[],
  updatedDocumentText: string,
  opts: { cancelled?: boolean } = {},
): FoldRemapReport {
  if (opts.cancelled) {
    return {
      preservedFolds: anchors.map((a) => ({ startLine: a.startLine, endLine: a.endLine })),
      entries: anchors.map((anchor) => ({
        anchor,
        status: 'preserved',
        nextStartLine: anchor.startLine,
        nextEndLine: anchor.endLine,
        reason: 'Reload canceled; original folds kept untouched.',
      })),
      preservedCount: anchors.length,
      shiftedCount: 0,
      droppedCount: 0,
    };
  }

  const lines = updatedDocumentText.replace(/\r\n?/g, '\n').split('\n');
  const usedStartLines = new Set<number>();
  const entries: RemappedFoldEntry[] = [];
  const preservedFolds: FoldRangeInput[] = [];

  for (const anchor of anchors) {
    // 1. Exact unchanged block search (prefer closest to original line).
    let bestStartIdx = -1;
    let bestDist = Number.POSITIVE_INFINITY;
    for (let i = 0; i + anchor.lineCount <= lines.length; i++) {
      if (lines[i] !== anchor.headerLine) continue;
      if (usedStartLines.has(i + 1)) continue;
      const candidate = lines.slice(i, i + anchor.lineCount);
      if (fingerprintBlock(candidate) === anchor.bodyFingerprint) {
        const dist = Math.abs(i + 1 - anchor.startLine);
        if (dist < bestDist) {
          bestDist = dist;
          bestStartIdx = i;
        }
      }
    }

    if (bestStartIdx >= 0) {
      const nextStartLine = bestStartIdx + 1;
      const nextEndLine = nextStartLine + anchor.lineCount - 1;
      usedStartLines.add(nextStartLine);
      preservedFolds.push({ startLine: nextStartLine, endLine: nextEndLine });
      const shifted = nextStartLine !== anchor.startLine;
      entries.push({
        anchor,
        status: shifted ? 'shifted' : 'preserved',
        nextStartLine,
        nextEndLine,
        reason: shifted
          ? `Preserved fold on unchanged ${anchor.symbolName ?? 'block'} (shifted lines ${anchor.startLine}-${anchor.endLine} -> ${nextStartLine}-${nextEndLine}).`
          : `Preserved fold on unchanged ${anchor.symbolName ?? 'block'} at lines ${nextStartLine}-${nextEndLine}.`,
      });
      continue;
    }

    // 2. Header still exists, meaning the function body changed externally -> unfold safely.
    const headerStillExists = lines.some((l) => l === anchor.headerLine);
    entries.push({
      anchor,
      status: headerStillExists ? 'dropped_modified' : 'dropped_removed',
      nextStartLine: null,
      nextEndLine: null,
      reason: headerStillExists
        ? `Unfolded ${anchor.symbolName ?? 'block'} because its body was modified externally.`
        : `Dropped fold because ${anchor.symbolName ?? 'block'} no longer exists in the updated file.`,
    });
  }

  let preservedCount = 0;
  let shiftedCount = 0;
  let droppedCount = 0;
  for (const e of entries) {
    if (e.status === 'preserved') preservedCount++;
    else if (e.status === 'shifted') shiftedCount++;
    else droppedCount++;
  }

  return {
    preservedFolds,
    entries,
    preservedCount,
    shiftedCount,
    droppedCount,
  };
}
