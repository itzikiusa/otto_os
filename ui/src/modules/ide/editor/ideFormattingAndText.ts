// Format previews isolating unrelated whitespace churn (OT-16.13),
// conflicting formatter settings by scope (OT-16.14),
// mixed indentation detection on pasted fragments (OT-16.15), and
// separate line-ending vs content comparison (OT-16.16).
// Pure TypeScript (no Svelte runes) so both the IDE editor and `node --test` share it.

import { diffLineArrays } from '../../../lib/lineDiff.ts';
import { plural } from '../../../lib/plural.ts';
import { threeWayMergeLines, type ThreeWayMergeResult } from '../store/ideConflictMerge.ts';

// ── OT-16.13: Offer format previews that isolate unrelated whitespace churn ─

export type FormatHunkCategory = 'structural' | 'touched_whitespace' | 'unrelated_whitespace_churn';

export interface FormatPreviewHunk {
  id: string;
  /** 1-based inclusive line range in `before`. */
  oldStart: number;
  oldEnd: number;
  oldLines: string[];
  newLines: string[];
  category: FormatHunkCategory;
  includedByDefault: boolean;
  reason: string;
}

export interface FormatPreviewPlan {
  path: string;
  beforeText: string;
  formattedText: string;
  hunks: FormatPreviewHunk[];
  structuralCount: number;
  touchedWhitespaceCount: number;
  unrelatedChurnCount: number;
  /** Preview text when `excludeUnrelatedWhitespaceChurn` is enabled. */
  isolatedPreviewText: string;
  /** True when the file changed externally after the preview was built. */
  externalConflict: ThreeWayMergeResult | null;
}

function normalizeWhitespaceOnly(lines: readonly string[]): string {
  return lines.join('\n').replace(/[ \t]+/g, ' ').replace(/\s*\n\s*/g, '\n').trim();
}

function isWhitespaceOnlyChange(oldLines: readonly string[], newLines: readonly string[]): boolean {
  const stripWs = (arr: readonly string[]) => arr.join('').replace(/\s+/g, '');
  return stripWs(oldLines) === stripWs(newLines);
}

function overlapsAnyRange(
  start: number,
  end: number,
  ranges: readonly { startLine: number; endLine: number }[],
): boolean {
  if (ranges.length === 0) return false;
  const effEnd = Math.max(start, end);
  return ranges.some((r) => start <= r.endLine && effEnd >= r.startLine);
}

/**
 * Build a format preview comparing `beforeText` and `formattedText`, isolating
 * whitespace-only hunks outside the user's `touchedRanges` as `unrelated_whitespace_churn`.
 */
export function buildFormatPreviewWithChurnIsolation(opts: {
  path: string;
  beforeText: string;
  formattedText: string;
  touchedRanges?: readonly { startLine: number; endLine: number }[];
  baseText?: string | null;
  externalDiskText?: string | null;
}): FormatPreviewPlan {
  const normBefore = opts.beforeText.replace(/\r\n?/g, '\n');
  const normFormatted = opts.formattedText.replace(/\r\n?/g, '\n');
  const trailingNewline = normBefore.endsWith('\n') || normFormatted.endsWith('\n');
  const bLines = normBefore.endsWith('\n') ? normBefore.slice(0, -1).split('\n') : normBefore.split('\n');
  const fLines = normFormatted.endsWith('\n') ? normFormatted.slice(0, -1).split('\n') : normFormatted.split('\n');
  const ops = diffLineArrays(bLines, fLines);

  const touched = opts.touchedRanges ?? [];
  const hunks: FormatPreviewHunk[] = [];
  let k = 0;
  let seq = 0;
  let curOldLine = 1;

  while (k < ops.length) {
    if (ops[k].op === 'equal') {
      curOldLine += 1;
      k += 1;
      continue;
    }
    const oldStart = curOldLine;
    const oldLines: string[] = [];
    const newLines: string[] = [];
    while (k < ops.length && ops[k].op !== 'equal') {
      if (ops[k].op === 'delete') {
        oldLines.push(ops[k].line);
        curOldLine += 1;
      } else {
        newLines.push(ops[k].line);
      }
      k += 1;
    }
    const oldEnd = oldLines.length > 0 ? oldStart + oldLines.length - 1 : oldStart;
    const wsOnly = isWhitespaceOnlyChange(oldLines, newLines);
    const inTouched = touched.length === 0 ? true : overlapsAnyRange(oldStart, oldEnd, touched);

    let category: FormatHunkCategory;
    let includedByDefault: boolean;
    let reason: string;
    if (!wsOnly) {
      category = 'structural';
      includedByDefault = true;
      reason = 'Non-whitespace formatting change (syntax, wrapping, punctuation, or imports).';
    } else if (inTouched) {
      category = 'touched_whitespace';
      includedByDefault = true;
      reason = 'Whitespace normalization inside lines you edited.';
    } else {
      category = 'unrelated_whitespace_churn';
      includedByDefault = false;
      reason =
        normalizeWhitespaceOnly(oldLines) === normalizeWhitespaceOnly(newLines)
          ? 'Unrelated indentation/spacing churn outside your edited lines.'
          : 'Unrelated blank-line/whitespace churn outside your edited lines.';
    }

    hunks.push({
      id: `fmt_hunk_${++seq}`,
      oldStart,
      oldEnd,
      oldLines,
      newLines,
      category,
      includedByDefault,
      reason,
    });
  }

  let structuralCount = 0;
  let touchedWhitespaceCount = 0;
  let unrelatedChurnCount = 0;
  for (const h of hunks) {
    if (h.category === 'structural') structuralCount++;
    else if (h.category === 'touched_whitespace') touchedWhitespaceCount++;
    else unrelatedChurnCount++;
  }

  const defaultSelected = new Set(hunks.filter((h) => h.includedByDefault).map((h) => h.id));
  const isolatedPreviewText = reconstructFromSelectedHunks(bLines, hunks, defaultSelected, trailingNewline);

  let externalConflict: ThreeWayMergeResult | null = null;
  if (opts.baseText != null && opts.externalDiskText != null && opts.externalDiskText !== opts.baseText) {
    externalConflict = threeWayMergeLines(opts.baseText, isolatedPreviewText, opts.externalDiskText, 'External edit');
  }

  return {
    path: opts.path,
    beforeText: opts.beforeText,
    formattedText: opts.formattedText,
    hunks,
    structuralCount,
    touchedWhitespaceCount,
    unrelatedChurnCount,
    isolatedPreviewText,
    externalConflict,
  };
}

function reconstructFromSelectedHunks(
  baseLines: readonly string[],
  hunks: readonly FormatPreviewHunk[],
  selectedIds: ReadonlySet<string>,
  trailingNewline: boolean,
): string {
  const out: string[] = [];
  let cursor = 1; // 1-based line in baseLines
  for (const h of hunks) {
    while (cursor < h.oldStart && cursor <= baseLines.length) {
      out.push(baseLines[cursor - 1]);
      cursor += 1;
    }
    if (selectedIds.has(h.id)) {
      for (const line of h.newLines) out.push(line);
    } else {
      for (const line of h.oldLines) out.push(line);
    }
    cursor = h.oldStart + h.oldLines.length;
  }
  while (cursor <= baseLines.length) {
    out.push(baseLines[cursor - 1]);
    cursor += 1;
  }
  const joined = out.join('\n');
  return trailingNewline ? `${joined}\n` : joined;
}

/**
 * Apply chosen format hunks or cancel safely. When `cancelled` is true, returns
 * the exact original `beforeText` untouched.
 */
export function applySelectiveFormatPreview(
  plan: FormatPreviewPlan,
  opts: { selectedHunkIds?: ReadonlySet<string>; excludeUnrelatedChurn?: boolean; cancelled?: boolean } = {},
): { applied: boolean; text: string; appliedHunkCount: number; skippedChurnCount: number } {
  if (opts.cancelled) {
    return {
      applied: false,
      text: plan.beforeText,
      appliedHunkCount: 0,
      skippedChurnCount: plan.unrelatedChurnCount,
    };
  }
  const normBefore = plan.beforeText.replace(/\r\n?/g, '\n');
  const trailingNewline = normBefore.endsWith('\n');
  const bLines = trailingNewline ? normBefore.slice(0, -1).split('\n') : normBefore.split('\n');
  const selected =
    opts.selectedHunkIds ??
    new Set(
      plan.hunks
        .filter((h) => (opts.excludeUnrelatedChurn ?? true ? h.category !== 'unrelated_whitespace_churn' : true))
        .map((h) => h.id),
    );
  const text = reconstructFromSelectedHunks(bLines, plan.hunks, selected, trailingNewline);
  const skippedChurnCount = plan.hunks.filter(
    (h) => h.category === 'unrelated_whitespace_churn' && !selected.has(h.id),
  ).length;
  return {
    applied: true,
    text,
    appliedHunkCount: selected.size,
    skippedChurnCount,
  };
}

// ── OT-16.14: Show conflicting formatter settings by scope ──────────────────

export type FormatterConfigScope =
  | 'inline_pragma'
  | 'editorconfig'
  | 'project_formatter_config'
  | 'project_ide_settings'
  | 'user_ide_settings'
  | 'language_default';

export type FormatterSettingKey =
  | 'indentStyle'
  | 'indentSize'
  | 'lineWidth'
  | 'endOfLine'
  | 'trailingComma'
  | 'insertFinalNewline'
  | 'trimTrailingWhitespace'
  | 'quoteStyle';

export interface FormatterScopeLayer {
  scope: FormatterConfigScope;
  sourceLabel: string;
  sourcePath: string | null;
  settings: Partial<Record<FormatterSettingKey, string | number | boolean>>;
}

export interface FormatterScopeValueEntry {
  scope: FormatterConfigScope;
  sourceLabel: string;
  sourcePath: string | null;
  value: string | number | boolean;
  wins: boolean;
}

export interface FormatterSettingConflict {
  key: FormatterSettingKey;
  effectiveValue: string | number | boolean;
  winningScope: FormatterConfigScope;
  winningSource: string;
  entries: FormatterScopeValueEntry[];
  explanation: string;
}

export interface FormatterConflictReport {
  filePath: string;
  effective: Partial<Record<FormatterSettingKey, string | number | boolean>>;
  conflicts: FormatterSettingConflict[];
  hasConflicts: boolean;
  layersInspected: number;
}

const SCOPE_PRECEDENCE: Record<FormatterConfigScope, number> = {
  inline_pragma: 1,
  editorconfig: 2,
  project_formatter_config: 3,
  project_ide_settings: 4,
  user_ide_settings: 5,
  language_default: 6,
};

const ALL_FORMATTER_KEYS: readonly FormatterSettingKey[] = [
  'indentStyle',
  'indentSize',
  'lineWidth',
  'endOfLine',
  'trailingComma',
  'insertFinalNewline',
  'trimTrailingWhitespace',
  'quoteStyle',
];

/** Parse `.editorconfig` sections matching a file path into formatter settings. */
export function parseEditorConfigForFile(
  filePath: string,
  editorConfigText: string,
): Partial<Record<FormatterSettingKey, string | number | boolean>> {
  const fileName = filePath.split('/').pop() ?? filePath;
  const out: Partial<Record<FormatterSettingKey, string | number | boolean>> = {};
  let active = false;

  const sectionMatches = (pattern: string): boolean => {
    const p = pattern.trim();
    if (p === '*' || p === '**') return true;
    const braceMatch = /^\*\.\{([^}]+)\}$/.exec(p);
    if (braceMatch) {
      const exts = braceMatch[1].split(',').map((s) => s.trim().toLowerCase());
      return exts.some((ext) => fileName.toLowerCase().endsWith(`.${ext}`));
    }
    if (p.startsWith('*.')) {
      return fileName.toLowerCase().endsWith(p.slice(1).toLowerCase());
    }
    return fileName === p;
  };

  for (const rawLine of editorConfigText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#') || line.startsWith(';')) continue;
    const sec = /^\[([^\]]+)\]$/.exec(line);
    if (sec) {
      active = sectionMatches(sec[1]);
      continue;
    }
    if (!active) continue;
    const eq = line.indexOf('=');
    if (eq <= 0) continue;
    const k = line.slice(0, eq).trim().toLowerCase();
    const v = line.slice(eq + 1).trim().toLowerCase();
    if (k === 'indent_style' && (v === 'space' || v === 'tab')) out.indentStyle = v === 'tab' ? 'tabs' : 'spaces';
    else if (k === 'indent_size' && /^\d+$/.test(v)) out.indentSize = Number(v);
    else if (k === 'max_line_length' && /^\d+$/.test(v)) out.lineWidth = Number(v);
    else if (k === 'end_of_line' && (v === 'lf' || v === 'crlf' || v === 'cr')) out.endOfLine = v;
    else if (k === 'insert_final_newline' && (v === 'true' || v === 'false')) out.insertFinalNewline = v === 'true';
  }
  return out;
}

/**
 * Inspect formatter setting layers ordered by precedence and flag every key where
 * two or more scopes disagree on the effective value.
 */
export function inspectFormatterScopeConflicts(
  filePath: string,
  layers: readonly FormatterScopeLayer[],
): FormatterConflictReport {
  const ordered = [...layers].sort((a, b) => SCOPE_PRECEDENCE[a.scope] - SCOPE_PRECEDENCE[b.scope]);
  const effective: Partial<Record<FormatterSettingKey, string | number | boolean>> = {};
  const conflicts: FormatterSettingConflict[] = [];

  for (const key of ALL_FORMATTER_KEYS) {
    const entries: FormatterScopeValueEntry[] = [];
    for (const layer of ordered) {
      const val = layer.settings[key];
      if (val === undefined) continue;
      entries.push({
        scope: layer.scope,
        sourceLabel: layer.sourceLabel,
        sourcePath: layer.sourcePath,
        value: val,
        wins: entries.length === 0,
      });
    }
    if (entries.length === 0) continue;
    const winner = entries[0];
    effective[key] = winner.value;

    const distinct = new Set(entries.map((e) => String(e.value)));
    if (distinct.size > 1) {
      const overridden = entries
        .slice(1)
        .filter((e) => String(e.value) !== String(winner.value))
        .map((e) => `${e.sourceLabel} (${String(e.value)})`)
        .join(', ');
      conflicts.push({
        key,
        effectiveValue: winner.value,
        winningScope: winner.scope,
        winningSource: winner.sourceLabel,
        entries,
        explanation: `${key} resolves to ${String(winner.value)} from ${winner.sourceLabel}, overriding ${overridden}.`,
      });
    }
  }

  return {
    filePath,
    effective,
    conflicts,
    hasConflicts: conflicts.length > 0,
    layersInspected: ordered.length,
  };
}

// ── OT-16.15: Detect mixed indentation introduced by pasted fragments ───────

export type IndentStyle = 'spaces' | 'tabs' | 'mixed' | 'none';

export interface DocumentIndentProfile {
  style: IndentStyle;
  indentWidth: number;
  spaceLines: number;
  tabLines: number;
}

export interface MixedIndentLineHit {
  /** 1-based line number in the document after paste. */
  lineNumber: number;
  leadingWhitespace: string;
  issue: 'tabs_in_space_file' | 'spaces_in_tab_file' | 'mixed_tabs_and_spaces';
  linePreview: string;
}

export interface PastedIndentAnalysis {
  documentProfile: DocumentIndentProfile;
  insertStartLine: number;
  insertEndLine: number;
  hasMixedIndentation: boolean;
  affectedLines: MixedIndentLineHit[];
  summary: string;
}

export function detectDocumentIndentation(text: string, fallbackWidth = 2): DocumentIndentProfile {
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  let spaceLines = 0;
  let tabLines = 0;
  const widthCounts = new Map<number, number>();

  for (const line of lines) {
    if (!line.trim()) continue;
    const m = /^([ \t]+)/.exec(line);
    if (!m) continue;
    const ws = m[1];
    if (ws.includes('\t') && !ws.includes(' ')) {
      tabLines++;
    } else if (!ws.includes('\t')) {
      spaceLines++;
      const len = ws.length;
      if (len === 2 || len === 4 || len === 8) {
        widthCounts.set(len, (widthCounts.get(len) ?? 0) + 1);
      }
    }
  }

  let indentWidth = fallbackWidth;
  let bestCount = 0;
  for (const [w, count] of widthCounts.entries()) {
    if (count > bestCount) {
      bestCount = count;
      indentWidth = w;
    }
  }

  let style: IndentStyle = 'none';
  if (spaceLines > 0 && tabLines === 0) style = 'spaces';
  else if (tabLines > 0 && spaceLines === 0) style = 'tabs';
  else if (spaceLines > 0 && tabLines > 0) style = spaceLines >= tabLines ? 'spaces' : 'tabs';

  return { style, indentWidth, spaceLines, tabLines };
}

/**
 * Inspect a pasted fragment inserted at `insertStartLine` against the surrounding
 * document's dominant indentation style to flag newly introduced mixed indentation.
 */
export function detectPastedMixedIndentation(opts: {
  beforeDocumentText: string;
  pastedFragment: string;
  insertStartLine: number;
  fallbackWidth?: number;
}): PastedIndentAnalysis {
  const profile = detectDocumentIndentation(opts.beforeDocumentText, opts.fallbackWidth ?? 2);
  const fragLines = opts.pastedFragment.replace(/\r\n?/g, '\n').split('\n');
  const affectedLines: MixedIndentLineHit[] = [];

  for (let i = 0; i < fragLines.length; i++) {
    const line = fragLines[i];
    if (!line.trim()) continue;
    const m = /^([ \t]+)/.exec(line);
    if (!m) continue;
    const ws = m[1];
    const hasTab = ws.includes('\t');
    const hasSpace = ws.includes(' ');
    const lineNumber = opts.insertStartLine + i;

    if (hasTab && hasSpace) {
      affectedLines.push({
        lineNumber,
        leadingWhitespace: ws,
        issue: 'mixed_tabs_and_spaces',
        linePreview: line.slice(0, 80),
      });
    } else if (hasTab && profile.style === 'spaces') {
      affectedLines.push({
        lineNumber,
        leadingWhitespace: ws,
        issue: 'tabs_in_space_file',
        linePreview: line.slice(0, 80),
      });
    } else if (hasSpace && profile.style === 'tabs') {
      affectedLines.push({
        lineNumber,
        leadingWhitespace: ws,
        issue: 'spaces_in_tab_file',
        linePreview: line.slice(0, 80),
      });
    }
  }

  const insertEndLine = opts.insertStartLine + Math.max(0, fragLines.length - 1);
  const hasMixedIndentation = affectedLines.length > 0;
  const summary = hasMixedIndentation
    ? `Pasted fragment introduced mixed indentation on ${plural(affectedLines.length, 'line')} (file uses ${profile.style === 'tabs' ? 'tabs' : `${profile.indentWidth} spaces`}).`
    : 'Pasted fragment matches document indentation.';

  return {
    documentProfile: profile,
    insertStartLine: opts.insertStartLine,
    insertEndLine,
    hasMixedIndentation,
    affectedLines,
    summary,
  };
}

/**
 * Normalize indentation ONLY within the pasted line span `[insertStartLine..insertEndLine]`,
 * leaving all unrelated lines untouched. When `cancelled` is true, returns `documentText` unchanged.
 */
export function normalizePastedIndentation(opts: {
  documentText: string;
  analysis: PastedIndentAnalysis;
  cancelled?: boolean;
}): { normalized: boolean; text: string; linesAdjusted: number } {
  if (opts.cancelled || !opts.analysis.hasMixedIndentation) {
    return { normalized: false, text: opts.documentText, linesAdjusted: 0 };
  }
  const hasCrlf = opts.documentText.includes('\r\n');
  const eol = hasCrlf ? '\r\n' : '\n';
  const lines = opts.documentText.split(/\r\n|\n/);
  const { style, indentWidth } = opts.analysis.documentProfile;
  const targetStyle: 'spaces' | 'tabs' = style === 'tabs' ? 'tabs' : 'spaces';
  const spaceUnit = ' '.repeat(Math.max(1, indentWidth));
  let linesAdjusted = 0;

  for (let ln = opts.analysis.insertStartLine; ln <= opts.analysis.insertEndLine; ln++) {
    const idx = ln - 1;
    if (idx < 0 || idx >= lines.length) continue;
    const raw = lines[idx];
    const m = /^([ \t]+)(.*)$/.exec(raw);
    if (!m) continue;
    const ws = m[1];
    const rest = m[2];
    let nextWs = ws;
    if (targetStyle === 'spaces') {
      nextWs = ws.replace(/\t/g, spaceUnit);
    } else {
      const expanded = ws.replace(/\t/g, spaceUnit);
      const tabCount = Math.floor(expanded.length / Math.max(1, indentWidth));
      const rem = expanded.length % Math.max(1, indentWidth);
      nextWs = '\t'.repeat(tabCount) + ' '.repeat(rem);
    }
    if (nextWs !== ws) {
      lines[idx] = nextWs + rest;
      linesAdjusted++;
    }
  }

  return {
    normalized: linesAdjusted > 0,
    text: lines.join(eol),
    linesAdjusted,
  };
}

export interface PastedMixedIndentRecord {
  path: string;
  analysis: PastedIndentAnalysis;
  /** Exact post-paste document text snapshot; normalization is refused if the document changed or path differs (OT-16.15). */
  expectedDocumentText: string;
}

/**
 * Guard paste-mixed-indent display and normalization by exact editor path AND unchanged
 * post-paste document text so a paste in split pane B can never display on or rewrite
 * primary pane A, and subsequent edits invalidate stale line numbers (OT-16.15).
 */
export function matchesUnchangedPastedRecord(
  record: PastedMixedIndentRecord | null | undefined,
  tabPath: string,
  currentDocumentText: string,
): boolean {
  if (!record || !record.analysis.hasMixedIndentation) return false;
  return record.path === tabPath && record.expectedDocumentText === currentDocumentText;
}

export function normalizeMatchingPastedIndentation(opts: {
  record: PastedMixedIndentRecord | null | undefined;
  tabPath: string;
  currentDocumentText: string;
  cancelled?: boolean;
}): { normalized: boolean; text: string; linesAdjusted: number } {
  if (!matchesUnchangedPastedRecord(opts.record, opts.tabPath, opts.currentDocumentText)) {
    return { normalized: false, text: opts.currentDocumentText, linesAdjusted: 0 };
  }
  return normalizePastedIndentation({
    documentText: opts.currentDocumentText,
    analysis: opts.record!.analysis,
    cancelled: opts.cancelled,
  });
}

// ── OT-16.16: Compare line-ending changes separately from content ───────────

export type EolStyleSummary = 'LF' | 'CRLF' | 'CR' | 'Mixed' | 'None';

export interface EolStats {
  lfCount: number;
  crlfCount: number;
  crCount: number;
  dominant: EolStyleSummary;
  endsWithNewline: boolean;
}

export interface EolLineDelta {
  lineNumber: number;
  beforeEol: 'LF' | 'CRLF' | 'CR' | 'EOF';
  afterEol: 'LF' | 'CRLF' | 'CR' | 'EOF';
}

export interface SeparatedContentAndEolComparison {
  beforeEol: EolStats;
  afterEol: EolStats;
  contentChanged: boolean;
  contentAddedLines: number;
  contentRemovedLines: number;
  eolChanged: boolean;
  eolOnlyChange: boolean;
  eolChangedLines: EolLineDelta[];
  summary: string;
}

function scanEols(text: string): { stats: EolStats; perLine: Array<'LF' | 'CRLF' | 'CR' | 'EOF'> } {
  let lfCount = 0;
  let crlfCount = 0;
  let crCount = 0;
  const perLine: Array<'LF' | 'CRLF' | 'CR' | 'EOF'> = [];

  for (let i = 0; i < text.length; i++) {
    const ch = text.charCodeAt(i);
    if (ch === 13) {
      if (text.charCodeAt(i + 1) === 10) {
        crlfCount++;
        perLine.push('CRLF');
        i++;
      } else {
        crCount++;
        perLine.push('CR');
      }
    } else if (ch === 10) {
      lfCount++;
      perLine.push('LF');
    }
  }
  const endsWithNewline = text.length > 0 && (text.endsWith('\n') || text.endsWith('\r'));
  if (!endsWithNewline && text.length > 0) perLine.push('EOF');

  const kinds = (lfCount > 0 ? 1 : 0) + (crlfCount > 0 ? 1 : 0) + (crCount > 0 ? 1 : 0);
  const dominant: EolStyleSummary =
    kinds === 0
      ? 'None'
      : kinds > 1
        ? 'Mixed'
        : crlfCount > 0
          ? 'CRLF'
          : lfCount > 0
            ? 'LF'
            : 'CR';

  return {
    stats: { lfCount, crlfCount, crCount, dominant, endsWithNewline },
    perLine,
  };
}

/**
 * Compare two revisions of a file separating real text content changes from
 * line-ending (`LF` / `CRLF` / `CR`) transitions.
 */
export function compareLineEndingsSeparately(
  beforeText: string,
  afterText: string,
): SeparatedContentAndEolComparison {
  const beforeScan = scanEols(beforeText);
  const afterScan = scanEols(afterText);

  const normBefore = beforeText.replace(/\r\n?/g, '\n');
  const normAfter = afterText.replace(/\r\n?/g, '\n');
  const bLines = normBefore.split('\n');
  const aLines = normAfter.split('\n');
  const ops = diffLineArrays(bLines, aLines);

  let contentAddedLines = 0;
  let contentRemovedLines = 0;
  for (const op of ops) {
    if (op.op === 'insert') contentAddedLines++;
    else if (op.op === 'delete') contentRemovedLines++;
  }
  const contentChanged = contentAddedLines > 0 || contentRemovedLines > 0;

  const eolChangedLines: EolLineDelta[] = [];
  const maxLines = Math.max(beforeScan.perLine.length, afterScan.perLine.length);
  for (let i = 0; i < maxLines; i++) {
    const b = beforeScan.perLine[i] ?? 'EOF';
    const a = afterScan.perLine[i] ?? 'EOF';
    if (b !== a) {
      eolChangedLines.push({ lineNumber: i + 1, beforeEol: b, afterEol: a });
    }
  }
  const eolChanged =
    eolChangedLines.length > 0 ||
    beforeScan.stats.dominant !== afterScan.stats.dominant ||
    beforeScan.stats.endsWithNewline !== afterScan.stats.endsWithNewline;
  const eolOnlyChange = eolChanged && !contentChanged;

  let summary = 'Content and line endings are identical.';
  if (eolOnlyChange) {
    summary = `Line-ending change only (${beforeScan.stats.dominant} -> ${afterScan.stats.dominant} across ${eolChangedLines.length} lines); zero content lines changed.`;
  } else if (contentChanged && eolChanged) {
    summary = `Content changed (+${contentAddedLines}/-${contentRemovedLines} lines) and line endings changed (${beforeScan.stats.dominant} -> ${afterScan.stats.dominant}).`;
  } else if (contentChanged) {
    summary = `Content changed (+${contentAddedLines}/-${contentRemovedLines} lines); line endings unchanged (${beforeScan.stats.dominant}).`;
  }

  return {
    beforeEol: beforeScan.stats,
    afterEol: afterScan.stats,
    contentChanged,
    contentAddedLines,
    contentRemovedLines,
    eolChanged,
    eolOnlyChange,
    eolChangedLines,
    summary,
  };
}

/**
 * Apply either content-only update (keeping original EOL), EOL-only conversion
 * (keeping original content), or cancel with zero changes.
 */
export function applySeparatedEolOrContentChoice(opts: {
  currentText: string;
  incomingText: string;
  mode: 'content_keep_current_eol' | 'convert_eol_keep_content' | 'cancel';
  targetEol?: '\n' | '\r\n';
}): { applied: boolean; text: string } {
  if (opts.mode === 'cancel') return { applied: false, text: opts.currentText };
  if (opts.mode === 'content_keep_current_eol') {
    const curEol = opts.currentText.includes('\r\n') ? '\r\n' : '\n';
    const normIncoming = opts.incomingText.replace(/\r\n?/g, '\n');
    return {
      applied: true,
      text: curEol === '\r\n' ? normIncoming.replace(/\n/g, '\r\n') : normIncoming,
    };
  }
  const eol = opts.targetEol ?? (opts.incomingText.includes('\r\n') ? '\r\n' : '\n');
  const normCur = opts.currentText.replace(/\r\n?/g, '\n');
  return {
    applied: true,
    text: eol === '\r\n' ? normCur.replace(/\n/g, '\r\n') : normCur,
  };
}
