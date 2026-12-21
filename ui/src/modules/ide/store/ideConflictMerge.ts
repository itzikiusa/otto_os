// 3-way line merge against the last shared file revision (`base`), conflict
// attribution (external agent vs external disk edit), and base-context formatting.
// Pure TypeScript (no Svelte runes) so both the IDE store and `node --test` share it.

import { diffLineArrays, splitCompareLines } from '../../../lib/lineDiff.ts';

import type { AgentSessionHint, ConflictTargetHint, ExternalChangeOrigin } from './ideConflictOrigin.ts';
export {
  clearAgentFileWrites,
  lookupAgentFileWrite,
  recordAgentFileWrite,
  resolveConflictOriginForFile,
  type AgentSessionHint,
  type AgentWriteProvenanceRecord,
  type ConflictTargetHint,
  type ExternalChangeOrigin,
} from './ideConflictOrigin.ts';

export interface MergeConflictHunk {
  /** 1-based line number in the last shared revision (`base`). */
  baseStartLine: number;
  baseEndLine: number;
  baseLines: string[];
  mineLines: string[];
  theirsLines: string[];
}

export interface ThreeWayMergeResult {
  kind: 'clean' | 'conflict';
  mergedText: string;
  baseText: string;
  mineText: string;
  theirsText: string;
  mineHunkCount: number;
  theirsHunkCount: number;
  conflicts: MergeConflictHunk[];
}

export interface IdeConflictDetail {
  path: string;
  baseContent: string;
  diskContent: string;
  diskSha: string;
  origin: ExternalChangeOrigin;
  merge: ThreeWayMergeResult;
}

interface BaseEditSpan {
  /** Inclusive 0-based start line index in `base`. */
  start: number;
  /** Exclusive 0-based end line index in `base` (`start === end` for pure insertion). */
  end: number;
  lines: string[];
}

function extractBaseEdits(baseLines: readonly string[], targetLines: readonly string[]): BaseEditSpan[] {
  const ops = diffLineArrays(baseLines, targetLines);
  const edits: BaseEditSpan[] = [];
  let baseIdx = 0;
  let k = 0;
  while (k < ops.length) {
    if (ops[k].op === 'equal') {
      baseIdx += 1;
      k += 1;
      continue;
    }
    const start = baseIdx;
    const inserted: string[] = [];
    while (k < ops.length && ops[k].op !== 'equal') {
      if (ops[k].op === 'delete') baseIdx += 1;
      else inserted.push(ops[k].line);
      k += 1;
    }
    edits.push({ start, end: baseIdx, lines: inserted });
  }
  return edits;
}

function sameLines(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

function spansOverlap(a: BaseEditSpan, b: BaseEditSpan): boolean {
  // Two pure insertions at the exact same base line overlap.
  if (a.start === a.end && b.start === b.end) return a.start === b.start;
  // A pure insertion inside or at the boundary of a modified/deleted range overlaps.
  if (a.start === a.end) return a.start >= b.start && a.start <= b.end;
  if (b.start === b.end) return b.start >= a.start && b.start <= a.end;
  return a.start < b.end && b.start < a.end;
}

function applySpansToRegion(
  baseLines: readonly string[],
  regionStart: number,
  regionEnd: number,
  spans: readonly BaseEditSpan[],
): string[] {
  const out: string[] = [];
  let cursor = regionStart;
  for (const s of spans) {
    while (cursor < s.start) out.push(baseLines[cursor++]);
    for (let i = 0; i < s.lines.length; i++) out.push(s.lines[i]);
    cursor = s.end;
  }
  while (cursor < regionEnd) out.push(baseLines[cursor++]);
  return out;
}

function joinMergedLines(lines: readonly string[], trailingNewline: boolean): string {
  if (lines.length === 0) return '';
  return trailingNewline ? `${lines.join('\n')}\n` : lines.join('\n');
}

/**
 * Perform a deterministic line-based 3-way merge of `mine` (unsaved editor buffer)
 * and `theirs` (external/agent disk revision) against `base` (last shared revision).
 * Independent edits merge cleanly; overlapping divergent edits return structured
 * conflict hunks carrying the exact original base lines.
 */
export function threeWayMergeLines(
  base: string,
  mine: string,
  theirs: string,
  theirsLabel = 'On disk',
): ThreeWayMergeResult {
  const normBase = base.replace(/\r\n?/g, '\n');
  const normMine = mine.replace(/\r\n?/g, '\n');
  const normTheirs = theirs.replace(/\r\n?/g, '\n');

  if (normMine === normTheirs) {
    return {
      kind: 'clean',
      mergedText: normMine,
      baseText: normBase,
      mineText: normMine,
      theirsText: normTheirs,
      mineHunkCount: normMine === normBase ? 0 : 1,
      theirsHunkCount: normTheirs === normBase ? 0 : 1,
      conflicts: [],
    };
  }
  if (normMine === normBase) {
    return {
      kind: 'clean',
      mergedText: normTheirs,
      baseText: normBase,
      mineText: normMine,
      theirsText: normTheirs,
      mineHunkCount: 0,
      theirsHunkCount: 1,
      conflicts: [],
    };
  }
  if (normTheirs === normBase) {
    return {
      kind: 'clean',
      mergedText: normMine,
      baseText: normBase,
      mineText: normMine,
      theirsText: normTheirs,
      mineHunkCount: 1,
      theirsHunkCount: 0,
      conflicts: [],
    };
  }

  const baseSplit = splitCompareLines(normBase);
  const mineSplit = splitCompareLines(normMine);
  const theirsSplit = splitCompareLines(normTheirs);
  const baseLines = baseSplit.lines;
  const mineEdits = extractBaseEdits(baseLines, mineSplit.lines);
  const theirsEdits = extractBaseEdits(baseLines, theirsSplit.lines);

  const out: string[] = [];
  const conflicts: MergeConflictHunk[] = [];
  let mi = 0;
  let ti = 0;
  let cursor = 0;

  while (mi < mineEdits.length || ti < theirsEdits.length) {
    const m = mi < mineEdits.length ? mineEdits[mi] : null;
    const t = ti < theirsEdits.length ? theirsEdits[ti] : null;

    if (m && (!t || (m.end < t.start || (m.end === t.start && !spansOverlap(m, t))))) {
      while (cursor < m.start) out.push(baseLines[cursor++]);
      for (let i = 0; i < m.lines.length; i++) out.push(m.lines[i]);
      cursor = m.end;
      mi += 1;
      continue;
    }

    if (t && (!m || (t.end < m.start || (t.end === m.start && !spansOverlap(m, t))))) {
      while (cursor < t.start) out.push(baseLines[cursor++]);
      for (let i = 0; i < t.lines.length; i++) out.push(t.lines[i]);
      cursor = t.end;
      ti += 1;
      continue;
    }

    // Group all transitively overlapping spans from both sides into one conflict region.
    let regionStart = Math.min(m!.start, t!.start);
    let regionEnd = Math.max(m!.end, t!.end);
    const groupMine: BaseEditSpan[] = [];
    const groupTheirs: BaseEditSpan[] = [];
    let grew = true;
    while (grew) {
      grew = false;
      while (mi < mineEdits.length) {
        const cand = mineEdits[mi];
        const touches = cand.start === cand.end
          ? cand.start >= regionStart && cand.start <= regionEnd
          : cand.start < regionEnd && cand.end >= regionStart;
        if (!touches && groupMine.length > 0 && groupTheirs.length > 0) break;
        if (!touches && cand.start > regionEnd) break;
        groupMine.push(cand);
        if (cand.start < regionStart) regionStart = cand.start;
        if (cand.end > regionEnd) regionEnd = cand.end;
        mi += 1;
        grew = true;
      }
      while (ti < theirsEdits.length) {
        const cand = theirsEdits[ti];
        const touches = cand.start === cand.end
          ? cand.start >= regionStart && cand.start <= regionEnd
          : cand.start < regionEnd && cand.end >= regionStart;
        if (!touches && groupTheirs.length > 0 && groupMine.length > 0) break;
        if (!touches && cand.start > regionEnd) break;
        groupTheirs.push(cand);
        if (cand.start < regionStart) regionStart = cand.start;
        if (cand.end > regionEnd) regionEnd = cand.end;
        ti += 1;
        grew = true;
      }
    }

    while (cursor < regionStart) out.push(baseLines[cursor++]);
    const mineRegion = applySpansToRegion(baseLines, regionStart, regionEnd, groupMine);
    const theirsRegion = applySpansToRegion(baseLines, regionStart, regionEnd, groupTheirs);
    const origBase = baseLines.slice(regionStart, regionEnd);

    if (sameLines(mineRegion, theirsRegion)) {
      for (let i = 0; i < mineRegion.length; i++) out.push(mineRegion[i]);
    } else {
      conflicts.push({
        baseStartLine: regionStart + 1,
        baseEndLine: Math.max(regionStart + 1, regionEnd),
        baseLines: origBase,
        mineLines: mineRegion,
        theirsLines: theirsRegion,
      });
      out.push('<<<<<<< Yours');
      for (let i = 0; i < mineRegion.length; i++) out.push(mineRegion[i]);
      out.push('||||||| Last shared revision');
      for (let i = 0; i < origBase.length; i++) out.push(origBase[i]);
      out.push('=======');
      for (let i = 0; i < theirsRegion.length; i++) out.push(theirsRegion[i]);
      out.push(`>>>>>>> ${theirsLabel}`);
    }
    cursor = regionEnd;
  }

  while (cursor < baseLines.length) out.push(baseLines[cursor++]);
  const trailingNewline = mineSplit.trailingNewline || theirsSplit.trailingNewline || baseSplit.trailingNewline;
  return {
    kind: conflicts.length === 0 ? 'clean' : 'conflict',
    mergedText: joinMergedLines(out, trailingNewline),
    baseText: normBase,
    mineText: normMine,
    theirsText: normTheirs,
    mineHunkCount: mineEdits.length,
    theirsHunkCount: theirsEdits.length,
    conflicts,
  };
}

/**
 * Return an explicit verified change origin when supplied; otherwise label as
 * external/unverified without guessing from unrelated active sessions.
 */
export function detectExternalChangeOrigin(
  _sessions?: readonly AgentSessionHint[] | null,
  _workspaceId?: string | null,
  explicitHint?: ExternalChangeOrigin | null,
): ExternalChangeOrigin {
  if (explicitHint) return explicitHint;
  return { kind: 'external', label: 'External edit on disk (unverified origin)' };
}

export function conflictLeftLabel(origin: ExternalChangeOrigin): string {
  return origin.kind === 'agent' ? `On disk · ${origin.label}` : 'On disk';
}

function clipExcerpt(lines: readonly string[], maxLen = 72): string {
  const joined = lines.map((l) => l.trim()).filter(Boolean).join(' / ');
  if (!joined) return '(empty in base)';
  return joined.length > maxLen ? `${joined.slice(0, maxLen - 1)}…` : joined;
}

/** Build a clear save-conflict message that names the agent/external change and quotes the original shared base. */
export function formatConflictPromptMessage(
  fileName: string,
  origin: ExternalChangeOrigin,
  merge: ThreeWayMergeResult,
): string {
  const first = merge.conflicts[0];
  const src = origin.kind === 'agent' ? origin.label : 'an external disk edit';
  if (!first) return `“${fileName}” changed on disk (${src}) since you opened it.`;
  const where = first.baseStartLine === first.baseEndLine
    ? `line ${first.baseStartLine}`
    : `lines ${first.baseStartLine}–${first.baseEndLine}`;
  const countNote = merge.conflicts.length > 1 ? ` (+${merge.conflicts.length - 1} more)` : '';
  const baseQuote = clipExcerpt(first.baseLines);
  return `“${fileName}” has a conflict with ${src} at ${where}${countNote}. Last shared revision: ${baseQuote}`;
}

export interface SaveConflict409Host {
  target?: ConflictTargetHint;
  tabs: Array<{
    path: string; name: string; content: string; savedContent: string; dirty?: boolean;
    eol?: '\r\n' | '\n'; diskEols?: string[]; sha256?: string;
  }>;
  targetQuery?: (extra?: Record<string, string | boolean | null | undefined>) => string;
  replaceBufferContent?: (path: string, nextContent: string, range?: { from: number; to: number }) => boolean;
  openFile: (rawPath: string, opts?: { reload?: boolean }) => Promise<void>;
  describeConflictOrigin?: (path: string, diskSha256?: string | null) => ExternalChangeOrigin | null;
  reconcileDiskWriteProvenance?: (path: string, diskContent: string, diskSha256: string, baseContent: string) => void;
  isRemoteWriteBlocked?: (path: string) => { blocked: boolean; reason: string | null };
}

export interface SaveConflict409Args<H extends SaveConflict409Host = SaveConflict409Host> {
  host: H;
  perf: {
    liveBuffers: Map<string, string>;
    conflictedPaths: Set<string>;
    conflictDetails: Map<string, IdeConflictDetail>;
    getBuffer: (host: H, path: string) => string;
  };
  tab: {
    path: string; name: string; content: string; savedContent: string; dirty?: boolean;
    eol?: '\r\n' | '\n'; diskEols?: string[]; sha256?: string;
  };
  targetPath: string;
  opts: { silent?: boolean; mergeAttempt?: number };
  api: { get?: <T>(url: string) => Promise<T> };
  confirmer: {
    choose: (msg: string, opts: {
      title: string;
      options: Array<{ label: string; value: string; kind: 'normal' | 'primary' | 'danger' }>;
    }) => Promise<{ value: string | null }>;
  };
  toasts: { error: (t: string, b?: string) => void; info?: (t: string, b?: string) => void };
  loadErrorText: (e: unknown) => string;
  normalizeEditorLf: (t: string) => string;
  detectTextEol: (t: string) => '\r\n' | '\n';
  diskEolsOf: (t: string) => string[] | undefined;
  diskConflictListeners: Set<(path: string) => void>;
  retrySave: (force: boolean, nextOpts: { silent?: boolean; mergeAttempt?: number }) => Promise<boolean>;
}

interface DiskReadShape {
  content: string;
  sha256: string;
  binary?: boolean;
  truncated?: boolean;
  read_only?: boolean;
}

/**
 * Resolve a 409 save conflict against the tab's last shared revision (`tab.savedContent`):
 * - Non-overlapping user + external/agent edits merge cleanly in memory and re-save safely
 *   against the fresh disk SHA (never blind-overwriting, never dropping fresh keystrokes).
 * - Overlapping edits identify the external/agent origin, quote the original shared base,
 *   and open Compare with `baseText` so all three sides are inspectable.
 */
export async function resolveSaveConflict409<H extends SaveConflict409Host>(args: SaveConflict409Args<H>): Promise<boolean> {
  const { host, perf, tab, targetPath, opts, api, confirmer, toasts, loadErrorText, normalizeEditorLf, detectTextEol, diskEolsOf, diskConflictListeners, retrySave } = args;
  const attempt = opts.mergeAttempt ?? 0;
  const writeGuard = host.isRemoteWriteBlocked?.(targetPath);
  if (writeGuard?.blocked) {
    if (!opts.silent) toasts.error('Remote save blocked', writeGuard.reason ?? 'Verify SSH host identity before overwriting.');
    return false;
  }
  const canReadDisk = typeof api.get === 'function' && typeof host.targetQuery === 'function';
  let disk: DiskReadShape | null = null;
  let readErr: unknown = null;
  if (canReadDisk) {
    try {
      disk = await api.get!<DiskReadShape>(`/ide/fs/file?${host.targetQuery!({ path: targetPath })}`);
    } catch (err) {
      readErr = err;
    }
  }
  if (!host.tabs.includes(tab)) return false;

  const base = tab.savedContent;
  if (disk && !disk.binary && !disk.truncated && disk.sha256) {
    host.reconcileDiskWriteProvenance?.(targetPath, disk.content, disk.sha256, base);
  }
  const origin = host.describeConflictOrigin?.(targetPath, disk?.sha256 ?? null) ?? detectExternalChangeOrigin();

  if (disk && !disk.binary && !disk.truncated && !disk.read_only) {
    const theirs = normalizeEditorLf(disk.content);
    let latestMine = normalizeEditorLf(perf.getBuffer(host, targetPath));
    let merge = threeWayMergeLines(base, latestMine, theirs, conflictLeftLabel(origin));
    // Re-check once in case fresh keystrokes landed while computing/reading.
    const afterCheck = normalizeEditorLf(perf.getBuffer(host, targetPath));
    if (afterCheck !== latestMine) {
      latestMine = afterCheck;
      merge = threeWayMergeLines(base, latestMine, theirs, conflictLeftLabel(origin));
    }
    const retryGuard = host.isRemoteWriteBlocked?.(targetPath);
    if (retryGuard?.blocked) {
      if (!opts.silent) toasts.error('Remote save blocked', retryGuard.reason ?? 'Verify SSH host identity before overwriting.');
      return false;
    }
    if (merge.kind === 'clean' && attempt < 2) {
      tab.savedContent = theirs;
      tab.sha256 = disk.sha256;
      tab.eol = detectTextEol(disk.content);
      tab.diskEols = diskEolsOf(disk.content);
      perf.liveBuffers.delete(targetPath);
      tab.content = merge.mergedText;
      tab.dirty = merge.mergedText !== tab.savedContent;
      host.replaceBufferContent?.(targetPath, merge.mergedText);
      perf.conflictedPaths.delete(targetPath);
      perf.conflictDetails.delete(targetPath);
      const saved = await retrySave(false, { ...opts, mergeAttempt: attempt + 1 });
      if (saved && !opts.silent) {
        toasts.info?.(`Merged ${origin.label.toLowerCase()} with your edits`, tab.name);
      }
      return saved;
    }
    perf.conflictDetails.set(targetPath, {
      path: targetPath,
      baseContent: base,
      diskContent: theirs,
      diskSha: disk.sha256,
      origin,
      merge,
    });
  }

  if (opts.silent) {
    if (diskConflictListeners.size) for (const fn of diskConflictListeners) fn(targetPath);
    else toasts.error(`Conflict on disk for ${tab.name}`, 'Save manually to compare, reload, or overwrite.');
    return false;
  }

  const detail = perf.conflictDetails.get(targetPath);
  let conflictMsg = detail
    ? formatConflictPromptMessage(tab.name, detail.origin, detail.merge)
    : readErr
      ? `“${tab.name}” changed on disk (${loadErrorText(readErr)}).`
      : `“${tab.name}” changed on disk since you opened it.`;

  while (true) {
    const choice = await confirmer.choose(conflictMsg, {
      title: 'File conflict on disk',
      options: [
        { label: detail ? 'Compare with base & disk' : 'Compare with disk', value: 'compare', kind: 'normal' },
        { label: 'Reload from disk', value: 'reload', kind: 'normal' },
        { label: 'Overwrite disk', value: 'overwrite', kind: 'danger' },
      ],
    });
    if (!host.tabs.includes(tab)) return false;
    if (choice.value === 'overwrite') {
      const ovGuard = host.isRemoteWriteBlocked?.(targetPath);
      if (ovGuard?.blocked) {
        toasts.error('Remote save blocked', ovGuard.reason ?? 'Verify SSH host identity before overwriting.');
        return false;
      }
      return retrySave(true, {});
    }
    if (choice.value === 'reload') {
      await host.openFile(targetPath, { reload: true });
      return false;
    }
    if (choice.value === 'compare' && typeof window !== 'undefined') {
      try {
        const latestDisk = disk ?? (canReadDisk ? await api.get!<DiskReadShape>(`/ide/fs/file?${host.targetQuery!({ path: targetPath })}`) : null);
        if (!latestDisk) return false;
        const leftLabel = detail ? conflictLeftLabel(detail.origin) : 'On disk';
        window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
          detail: {
            mode: 'clipboard',
            path: targetPath,
            clipboardText: normalizeEditorLf(latestDisk.content),
            leftLabel,
            baseText: base,
            baseLabel: 'Last shared revision (base)',
          },
        }));
        return false;
      } catch (compareErr) {
        conflictMsg = `Couldn’t read “${tab.name}” (${loadErrorText(compareErr)}). Retry Compare, Reload, or Overwrite.`;
        continue;
      }
    }
    return false;
  }
}
