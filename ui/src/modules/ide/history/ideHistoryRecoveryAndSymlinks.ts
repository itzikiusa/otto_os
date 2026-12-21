// Local history changed-region viewer since a chosen entry (OT-16.11),
// selective deleted-folder recovery with conflict checks (OT-16.12), and
// symlink outside-project destination exposure before editing (OT-16.17).
// Pure TypeScript (no Svelte runes) so both the IDE history/editor UI and `node --test` share it.

import { plural } from '../../../lib/plural.ts';
import { extractChangedRegions, type DiffPreviewRegion, type FileDiffPreview } from '../shell/ideTextEdits.ts';
import { threeWayMergeLines, type ThreeWayMergeResult } from '../store/ideConflictMerge.ts';

// ── OT-16.11: Display changed regions since a chosen local-history entry ────

export interface HistoryBaselineEntry {
  id: string;
  path: string;
  relPath: string;
  label: string;
  eventKind: string;
  timestampMs: number;
  sha256: string;
  content: string;
}

export interface HistoryChangedRegionItem {
  id: string;
  index: number;
  region: DiffPreviewRegion;
  addedCount: number;
  removedCount: number;
  /** Whether this region overlaps with an external disk edit since the user's open-tab base. */
  hasExternalOverlap: boolean;
}

export interface ChangedRegionsSinceHistoryReport {
  baseline: HistoryBaselineEntry;
  path: string;
  currentSource: 'unsaved_buffer' | 'disk';
  diff: FileDiffPreview;
  regions: HistoryChangedRegionItem[];
  totalAdded: number;
  totalRemoved: number;
  externalConflict: ThreeWayMergeResult | null;
  summary: string;
}

/**
 * Compute and classify every changed region between a chosen local-history
 * snapshot (`baseline`) and the active file's current text (unsaved buffer or disk).
 */
export function computeChangedRegionsSinceHistoryEntry(opts: {
  baseline: HistoryBaselineEntry;
  currentText: string;
  currentSource: 'unsaved_buffer' | 'disk';
  openTabBaseText?: string | null;
  externalDiskText?: string | null;
}): ChangedRegionsSinceHistoryReport {
  const normBase = opts.baseline.content.replace(/\r\n?/g, '\n');
  const normCurrent = opts.currentText.replace(/\r\n?/g, '\n');
  const diff = extractChangedRegions(normBase, normCurrent, {
    contextLines: 0,
    maxPreviewRegions: 8,
    maxPreviewLines: 48,
  });

  let externalConflict: ThreeWayMergeResult | null = null;
  const externalChangedNewLines = new Set<number>();
  const externalChangedBaseLines = new Set<number>();
  const localChangedBaseByNewLine = new Map<number, Set<number>>();
  const localDeletedBaseAnchors = new Map<number, Set<number>>();
  if (
    opts.openTabBaseText != null &&
    opts.externalDiskText != null &&
    opts.externalDiskText !== opts.openTabBaseText
  ) {
    const normOpenBase = opts.openTabBaseText.replace(/\r\n?/g, '\n');
    const normExtDisk = opts.externalDiskText.replace(/\r\n?/g, '\n');
    externalConflict = threeWayMergeLines(
      opts.openTabBaseText,
      opts.currentText,
      opts.externalDiskText,
      'External disk edit',
    );
    const extDiff = extractChangedRegions(normOpenBase, normExtDisk, {
      contextLines: 0,
      maxPreviewRegions: 64,
      maxPreviewLines: 512,
    });
    for (const r of extDiff.regions) {
      for (let ln = r.newStart; ln < r.newStart + Math.max(1, r.newCount); ln++) {
        externalChangedNewLines.add(ln);
      }
      for (let ln = r.oldStart; ln < r.oldStart + Math.max(1, r.oldCount); ln++) {
        externalChangedBaseLines.add(ln);
      }
    }
    // Map local edits (openTabBase -> currentText) back to base-line numbers so
    // deletion-only edits overlapping an external disk edit are detected too (OT-16.11).
    const localDiff = extractChangedRegions(normOpenBase, normCurrent, {
      contextLines: 0,
      maxPreviewRegions: 64,
      maxPreviewLines: 512,
    });
    for (const r of localDiff.regions) {
      const baseSet = new Set<number>();
      for (let ln = r.oldStart; ln < r.oldStart + Math.max(1, r.oldCount); ln++) {
        baseSet.add(ln);
      }
      const anchor = Math.max(1, r.newStart);
      if (r.newCount > 0) {
        for (let ln = r.newStart; ln < r.newStart + r.newCount; ln++) {
          const cur = localChangedBaseByNewLine.get(ln) ?? new Set<number>();
          for (const b of baseSet) cur.add(b);
          localChangedBaseByNewLine.set(ln, cur);
        }
      } else {
        const cur = localDeletedBaseAnchors.get(anchor) ?? new Set<number>();
        for (const b of baseSet) cur.add(b);
        localDeletedBaseAnchors.set(anchor, cur);
      }
    }
  }

  let totalAdded = 0;
  let totalRemoved = 0;
  const regions: HistoryChangedRegionItem[] = diff.regions.map((region, index) => {
    let addedCount = 0;
    let removedCount = 0;
    let hasExternalOverlap = false;
    for (const line of region.lines) {
      if (line.kind === 'add') {
        addedCount++;
        if (line.newLine) {
          if (externalChangedNewLines.has(line.newLine)) hasExternalOverlap = true;
          const mappedBase = localChangedBaseByNewLine.get(line.newLine);
          if (mappedBase) {
            for (const b of mappedBase) {
              if (externalChangedBaseLines.has(b)) hasExternalOverlap = true;
            }
          }
        }
      } else if (line.kind === 'remove') {
        removedCount++;
        if (line.oldLine && externalChangedBaseLines.has(line.oldLine)) {
          hasExternalOverlap = true;
        }
      }
    }
    if (!hasExternalOverlap && removedCount > 0) {
      const anchor = Math.max(1, region.newStart);
      for (const probe of [anchor, Math.max(1, anchor - 1), anchor + 1]) {
        const deletedBases = localDeletedBaseAnchors.get(probe);
        if (deletedBases) {
          for (const b of deletedBases) {
            if (externalChangedBaseLines.has(b)) hasExternalOverlap = true;
          }
        }
      }
    }
    totalAdded += addedCount;
    totalRemoved += removedCount;
    return {
      id: `lh_reg_${index + 1}_${region.oldStart}_${region.newStart}`,
      index,
      region,
      addedCount,
      removedCount,
      hasExternalOverlap,
    };
  });

  const summary =
    regions.length === 0
      ? `No differences since "${opts.baseline.label}" (${opts.baseline.relPath}).`
      : `${plural(regions.length, 'changed region')} (+${totalAdded}/-${totalRemoved}) since "${opts.baseline.label}".`;

  return {
    baseline: opts.baseline,
    path: opts.baseline.path,
    currentSource: opts.currentSource,
    diff,
    regions,
    totalAdded,
    totalRemoved,
    externalConflict,
    summary,
  };
}

/**
 * Selectively revert ONLY the chosen region IDs back to `report.baseline.content`,
 * preserving every unrelated changed region and leaving the text completely unchanged on cancel.
 */
export function planSelectiveHistoryRevert(
  report: ChangedRegionsSinceHistoryReport,
  currentText: string,
  opts: { revertRegionIds: ReadonlySet<string>; cancelled?: boolean },
): { applied: boolean; text: string; revertedRegions: number } {
  if (opts.cancelled || opts.revertRegionIds.size === 0) {
    return { applied: false, text: currentText, revertedRegions: 0 };
  }
  const hasCrlf = currentText.includes('\r\n');
  const norm = currentText.replace(/\r\n?/g, '\n');
  const trailing = norm.endsWith('\n');
  const lines = trailing ? norm.slice(0, -1).split('\n') : norm.split('\n');

  // Apply selected region reverts from bottom to top so line offsets stay exact.
  const chosen = report.regions
    .filter((r) => opts.revertRegionIds.has(r.id))
    .sort((a, b) => b.region.newStart - a.region.newStart);

  for (const item of chosen) {
    const r = item.region;
    const oldLines: string[] = [];
    let newSpanLines = 0;
    for (const l of r.lines) {
      if (l.kind === 'context') {
        oldLines.push(l.text);
        newSpanLines++;
      } else if (l.kind === 'remove') {
        oldLines.push(l.text);
      } else if (l.kind === 'add') {
        newSpanLines++;
      }
    }
    const startIdx = Math.max(0, r.newStart - 1);
    lines.splice(startIdx, newSpanLines, ...oldLines);
  }

  const joined = lines.join('\n') + (trailing ? '\n' : '');
  return {
    applied: true,
    text: hasCrlf ? joined.replace(/\n/g, '\r\n') : joined,
    revertedRegions: chosen.length,
  };
}

// ── OT-16.12: Recover deleted folders selectively from local history ────────

export interface DeletedHistorySnapshot {
  id: string;
  path: string;
  relPath: string;
  timestampMs: number;
  sizeBytes: number;
  sha256: string;
  content: string;
}

export interface DeletedFolderGroup {
  folderRelPath: string;
  folderAbsPath: string;
  deletedAtMs: number;
  files: DeletedHistorySnapshot[];
  totalBytes: number;
}

export type FolderRecoveryFileStatus =
  | 'clean_restore'
  | 'disk_exists_conflict'
  | 'open_tab_unsaved_conflict'
  | 'external_edit_conflict';

export interface FolderRecoveryPlanItem {
  snapshot: DeletedHistorySnapshot;
  selected: boolean;
  status: FolderRecoveryFileStatus;
  conflictDetail: string | null;
  /** Safe default: never overwrite an existing file or dirty tab unless explicitly allowed. */
  willOverwriteExisting: boolean;
}

export interface DeletedFolderRecoveryPlan {
  folderRelPath: string;
  items: FolderRecoveryPlanItem[];
  selectedCount: number;
  cleanCount: number;
  conflictCount: number;
  canApplyWithoutForce: boolean;
}

export interface FolderRecoveryWriteIntent {
  path: string;
  relPath: string;
  content: string;
  snapshotId: string;
  overwroteExisting: boolean;
}

function normalizePath(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

function dirnameOf(p: string): string {
  const norm = normalizePath(p);
  const idx = norm.lastIndexOf('/');
  return idx > 0 ? norm.slice(0, idx) : '';
}

/**
 * Group `deleted` local-history snapshots into recoverable deleted folders
 * (deduplicating multiple deleted snapshots of the same path by keeping the latest).
 */
export function discoverDeletedFoldersFromHistory(
  deletedEntries: readonly DeletedHistorySnapshot[],
  existingPathsOnDisk: ReadonlySet<string>,
): DeletedFolderGroup[] {
  const latestByPath = new Map<string, DeletedHistorySnapshot>();
  for (const e of deletedEntries) {
    const key = normalizePath(e.path);
    const prev = latestByPath.get(key);
    if (!prev || e.timestampMs > prev.timestampMs) {
      latestByPath.set(key, e);
    }
  }

  const byTopFolder = new Map<string, { abs: string; files: DeletedHistorySnapshot[] }>();
  for (const entry of latestByPath.values()) {
    const relDir = dirnameOf(entry.relPath);
    if (!relDir) continue;
    // Group under the highest missing directory prefix (or immediate parent).
    const parts = relDir.split('/').filter(Boolean);
    const topRel = parts[0] ?? relDir;
    const absNorm = normalizePath(entry.path);
    const suffix = `/${entry.relPath.replace(/^\/+/, '')}`;
    const rootAbs = absNorm.endsWith(suffix) ? absNorm.slice(0, absNorm.length - suffix.length) : dirnameOf(absNorm);
    const folderAbs = `${rootAbs}/${topRel}`;
    if (existingPathsOnDisk.has(normalizePath(entry.path))) {
      // Still include in folder group so conflict check surfaces existing files!
    }
    const bucket = byTopFolder.get(topRel) ?? { abs: folderAbs, files: [] };
    bucket.files.push(entry);
    byTopFolder.set(topRel, bucket);
  }

  const groups: DeletedFolderGroup[] = [];
  for (const [folderRelPath, bucket] of byTopFolder.entries()) {
    bucket.files.sort((a, b) => a.relPath.localeCompare(b.relPath));
    const deletedAtMs = bucket.files.reduce((m, f) => Math.max(m, f.timestampMs), 0);
    const totalBytes = bucket.files.reduce((s, f) => s + f.sizeBytes, 0);
    groups.push({
      folderRelPath,
      folderAbsPath: bucket.abs,
      deletedAtMs,
      files: bucket.files,
      totalBytes,
    });
  }
  return groups.sort((a, b) => b.deletedAtMs - a.deletedAtMs);
}

/**
 * Build a selective recovery plan for a deleted folder, flagging collisions with
 * existing disk files, dirty open tabs, or conflicting external disk edits.
 */
export function buildDeletedFolderRecoveryPlan(opts: {
  folder: DeletedFolderGroup;
  selectedRelPaths: ReadonlySet<string>;
  existingDiskFiles: ReadonlyMap<string, string>;
  dirtyOpenTabs: ReadonlyMap<string, { content: string; baseContent: string }>;
}): DeletedFolderRecoveryPlan {
  const items: FolderRecoveryPlanItem[] = opts.folder.files.map((snapshot) => {
    const normPath = normalizePath(snapshot.path);
    const selected = opts.selectedRelPaths.has(snapshot.relPath);
    const dirtyTab = opts.dirtyOpenTabs.get(normPath);
    const diskContent = opts.existingDiskFiles.get(normPath);

    if (dirtyTab) {
      return {
        snapshot,
        selected,
        status: 'open_tab_unsaved_conflict',
        conflictDetail: `${snapshot.relPath} has unsaved edits in an open tab; restore will skip unless forced.`,
        willOverwriteExisting: true,
      };
    }
    if (diskContent !== undefined) {
      const differsFromSnapshot = diskContent !== snapshot.content;
      return {
        snapshot,
        selected,
        status: differsFromSnapshot ? 'external_edit_conflict' : 'disk_exists_conflict',
        conflictDetail: differsFromSnapshot
          ? `${snapshot.relPath} was recreated or edited externally on disk; preserved by default.`
          : `${snapshot.relPath} already exists on disk with identical content.`,
        willOverwriteExisting: true,
      };
    }
    return {
      snapshot,
      selected,
      status: 'clean_restore',
      conflictDetail: null,
      willOverwriteExisting: false,
    };
  });

  const selectedItems = items.filter((i) => i.selected);
  const cleanCount = selectedItems.filter((i) => i.status === 'clean_restore').length;
  const conflictCount = selectedItems.filter((i) => i.status !== 'clean_restore').length;

  return {
    folderRelPath: opts.folder.folderRelPath,
    items,
    selectedCount: selectedItems.length,
    cleanCount,
    conflictCount,
    canApplyWithoutForce: conflictCount === 0,
  };
}

/**
 * Produce the exact file writes for a selective folder recovery plan.
 * Cancelling writes nothing; conflicts are skipped unless explicitly listed in `forceOverwriteRelPaths`.
 */
export function executeDeletedFolderRecoveryPlan(
  plan: DeletedFolderRecoveryPlan,
  opts: { forceOverwriteRelPaths?: ReadonlySet<string>; cancelled?: boolean } = {},
): {
  applied: boolean;
  writes: FolderRecoveryWriteIntent[];
  skippedConflicts: string[];
} {
  if (opts.cancelled) {
    return { applied: false, writes: [], skippedConflicts: [] };
  }
  const force = opts.forceOverwriteRelPaths ?? new Set<string>();
  const writes: FolderRecoveryWriteIntent[] = [];
  const skippedConflicts: string[] = [];

  for (const item of plan.items) {
    if (!item.selected) continue;
    if (item.status !== 'clean_restore' && !force.has(item.snapshot.relPath)) {
      skippedConflicts.push(item.snapshot.relPath);
      continue;
    }
    writes.push({
      path: item.snapshot.path,
      relPath: item.snapshot.relPath,
      content: item.snapshot.content,
      snapshotId: item.snapshot.id,
      overwroteExisting: item.willOverwriteExisting,
    });
  }

  return {
    applied: writes.length > 0,
    writes,
    skippedConflicts,
  };
}

export interface DeletedFolderPrefixOption {
  prefix: string;
  fileCount: number;
  latestTimestampMs: number;
}

/**
 * Discover recoverable deleted folder prefixes from Local History entries recorded
 * under a surviving parent (including the project root where `scopeRelPrefix === ''`)
 * so a deleted top-level folder like `old-pkg` is selectable even after it disappeared
 * from the file tree (OT-16.12).
 */
export function extractDeletedFolderPrefixes(
  entries: readonly {
    rel_path?: string | null;
    event_kind?: string | null;
    timestamp_ms?: number | null;
  }[],
  scopeRelPrefix = '',
): DeletedFolderPrefixOption[] {
  const cleanScope = scopeRelPrefix.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
  const scopePrefix = cleanScope ? `${cleanScope}/` : '';
  const byPrefix = new Map<string, { files: Set<string>; latestTimestampMs: number }>();

  const record = (prefix: string, relPath: string, ts: number): void => {
    if (!prefix || prefix.split('/').includes('..')) return;
    let bucket = byPrefix.get(prefix);
    if (!bucket) {
      bucket = { files: new Set<string>(), latestTimestampMs: ts };
      byPrefix.set(prefix, bucket);
    }
    bucket.files.add(relPath);
    if (ts > bucket.latestTimestampMs) bucket.latestTimestampMs = ts;
  };

  for (const e of entries) {
    const rel = (e.rel_path ?? '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (!rel || !rel.includes('/')) continue;
    if (scopePrefix && !rel.startsWith(scopePrefix)) continue;
    const isDelete = (e.event_kind ?? '').toLowerCase() === 'delete';
    if (!isDelete) continue;
    const ts = typeof e.timestamp_ms === 'number' ? e.timestamp_ms : 0;
    const parts = rel.split('/');
    // Record every ancestor folder from the immediate child under `cleanScope` down to the file's parent.
    const startDepth = cleanScope ? cleanScope.split('/').length + 1 : 1;
    for (let d = startDepth; d < parts.length; d++) {
      record(parts.slice(0, d).join('/'), rel, ts);
    }
  }

  return [...byPrefix.entries()]
    .map(([prefix, info]) => ({
      prefix,
      fileCount: info.files.size,
      latestTimestampMs: info.latestTimestampMs,
    }))
    .sort((a, b) => b.latestTimestampMs - a.latestTimestampMs || b.fileCount - a.fileCount || a.prefix.localeCompare(b.prefix));
}

// ── OT-16.17: Expose symlink destinations before editing outside the project ─

export interface SymlinkInspectionInput {
  requestedPath: string;
  projectRoot: string;
  additionalWorkspaceRoots?: readonly string[];
  isSymlink: boolean;
  /** Canonical resolved destination path on disk, or null if broken/circular. */
  resolvedTargetPath: string | null;
  /** Intermediate symlink chain hops (`[link, hop1, finalTarget]`). */
  chainHops?: readonly string[];
  isBroken?: boolean;
  isCircular?: boolean;
}

export type SymlinkEditRisk = 'safe_regular' | 'safe_inside_project' | 'outside_project_target' | 'broken_or_circular';

export interface SymlinkExposureReport {
  requestedPath: string;
  projectRoot: string;
  isSymlink: boolean;
  resolvedTargetPath: string | null;
  chainHops: string[];
  escapesProjectRoot: boolean;
  risk: SymlinkEditRisk;
  requiresExplicitConfirmation: boolean;
  bannerTitle: string;
  bannerDetail: string;
  warningTone: 'neutral' | 'warning' | 'danger';
}

export interface SymlinkEditDecision {
  allowedToEdit: boolean;
  readOnly: boolean;
  targetPathToWrite: string | null;
  reason: string;
}

function isWithinRoot(target: string, root: string): boolean {
  const t = normalizePath(target);
  const r = normalizePath(root);
  if (!root.trim() || !target.trim() || t.split('/').includes('..') || r.split('/').includes('..')) return false;
  return t === r || t.startsWith(r === '/' ? '/' : `${r}/`);
}

/**
 * Inspect whether opening or editing `requestedPath` follows a symlink to a
 * destination outside the active project root and expose the full destination chain.
 */
export function inspectSymlinkTarget(input: SymlinkInspectionInput): SymlinkExposureReport {
  const reqNorm = normalizePath(input.requestedPath);
  const rootNorm = normalizePath(input.projectRoot);
  const targetNorm = input.resolvedTargetPath ? normalizePath(input.resolvedTargetPath) : null;
  const hops = (input.chainHops && input.chainHops.length > 0
    ? input.chainHops
    : targetNorm
      ? [reqNorm, targetNorm]
      : [reqNorm]
  ).map(normalizePath);

  if (!input.isSymlink) {
    return {
      requestedPath: reqNorm,
      projectRoot: rootNorm,
      isSymlink: false,
      resolvedTargetPath: targetNorm ?? reqNorm,
      chainHops: [reqNorm],
      escapesProjectRoot: false,
      risk: 'safe_regular',
      requiresExplicitConfirmation: false,
      bannerTitle: 'Regular project file',
      bannerDetail: `${reqNorm} is a regular file inside ${rootNorm}.`,
      warningTone: 'neutral',
    };
  }

  if (input.isBroken || input.isCircular || !targetNorm) {
    return {
      requestedPath: reqNorm,
      projectRoot: rootNorm,
      isSymlink: true,
      resolvedTargetPath: targetNorm,
      chainHops: hops,
      escapesProjectRoot: true,
      risk: 'broken_or_circular',
      requiresExplicitConfirmation: true,
      bannerTitle: input.isCircular ? 'Circular symlink cannot be edited' : 'Broken symlink target',
      bannerDetail: `${reqNorm} points to an unresolved or circular target (${hops.join(' -> ')}).`,
      warningTone: 'danger',
    };
  }

  const allowedRoots = [input.projectRoot, ...(input.additionalWorkspaceRoots ?? [])];
  const inside = allowedRoots.some((r) => isWithinRoot(targetNorm, r));
  if (inside) {
    return {
      requestedPath: reqNorm,
      projectRoot: rootNorm,
      isSymlink: true,
      resolvedTargetPath: targetNorm,
      chainHops: hops,
      escapesProjectRoot: false,
      risk: 'safe_inside_project',
      requiresExplicitConfirmation: false,
      bannerTitle: 'Symlink inside project',
      bannerDetail: `${reqNorm} resolves inside the workspace to ${targetNorm}.`,
      warningTone: 'neutral',
    };
  }

  return {
    requestedPath: reqNorm,
    projectRoot: rootNorm,
    isSymlink: true,
    resolvedTargetPath: targetNorm,
    chainHops: hops,
    escapesProjectRoot: true,
    risk: 'outside_project_target',
    requiresExplicitConfirmation: true,
    bannerTitle: 'Symlink points outside this project',
    bannerDetail: `Editing ${reqNorm} will modify external file ${targetNorm} (outside ${rootNorm}).`,
    warningTone: 'warning',
  };
}

/**
 * Gate editing/writing an outside-project symlink behind explicit confirmation.
 * Cancelling keeps the file read-only and leaves both link and target unchanged.
 */
export function resolveOutsideProjectSymlinkDecision(
  report: SymlinkExposureReport,
  action: 'confirm_edit_external' | 'cancel_keep_readonly',
): SymlinkEditDecision {
  if (report.risk === 'broken_or_circular') {
    return {
      allowedToEdit: false,
      readOnly: true,
      targetPathToWrite: null,
      reason: 'Broken or circular symlinks are always blocked from editing.',
    };
  }
  if (!report.requiresExplicitConfirmation) {
    return {
      allowedToEdit: true,
      readOnly: false,
      targetPathToWrite: report.resolvedTargetPath,
      reason: 'File resolves within the active project root.',
    };
  }
  if (action === 'cancel_keep_readonly') {
    return {
      allowedToEdit: false,
      readOnly: true,
      targetPathToWrite: null,
      reason: `Edit canceled; ${report.resolvedTargetPath} remains untouched and read-only.`,
    };
  }
  return {
    allowedToEdit: true,
    readOnly: false,
    targetPathToWrite: report.resolvedTargetPath,
    reason: `Explicitly confirmed editing external symlink target ${report.resolvedTargetPath}.`,
  };
}
