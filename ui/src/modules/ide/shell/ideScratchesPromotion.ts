// Scratch promotion to a project file with copy/move preview, import rewrites,
// and collision checks (OT-16.25), plus one-time idempotent legacy Workbench
// revision import into scratch history preserving original dates (OT-16.27).
// Pure TypeScript (no Svelte runes) so both the IDE UI and `node --test` share it.

import { extractChangedRegions, type FileDiffPreview } from './ideTextEdits.ts';
import { threeWayMergeLines, type ThreeWayMergeResult } from '../store/ideConflictMerge.ts';

// ── OT-16.25: Promote a scratch to a project file ───────────────────────────

export type ScratchPromotionMode = 'copy' | 'move';

export type ScratchCollisionKind =
  | 'none'
  | 'destination_exists'
  | 'destination_open_unsaved'
  | 'destination_external_conflict'
  | 'symlink_escape'
  | 'invalid_destination';

export interface ScratchImportRewrite {
  lineNumber: number;
  beforeLine: string;
  afterLine: string;
  fromSpecifier: string;
  toSpecifier: string;
}

export interface ScratchPromotionPlanInput {
  scratchPath: string;
  scratchContent: string;
  scratchDirty?: boolean;
  targetProjectRoot: string;
  targetRelPath: string;
  mode: ScratchPromotionMode;
  /** Optional mapping of project module specifiers when promoting into a nested dir. */
  projectFiles?: readonly string[];
  existingDestinationContent?: string | null;
  destinationOpenTab?: { content: string; baseContent: string; dirty: boolean } | null;
  destinationExternalDiskContent?: string | null;
  destinationEscapesProjectViaSymlink?: boolean;
}

export interface ScratchPromotionPlan {
  mode: ScratchPromotionMode;
  scratchPath: string;
  destinationPath: string;
  targetRelPath: string;
  collision: ScratchCollisionKind;
  collisionDetail: string | null;
  canApplyWithoutOverwrite: boolean;
  importRewrites: ScratchImportRewrite[];
  promotedContent: string;
  importDiff: FileDiffPreview;
  externalConflict: ThreeWayMergeResult | null;
  /** True when `mode === 'move'` and promotion deletes/removes the original scratch after write. */
  removesOriginalScratch: boolean;
}

export interface ScratchPromotionExecution {
  applied: boolean;
  cancelled: boolean;
  destinationPath: string;
  writtenContent: string | null;
  removedScratchPath: string | null;
  preservedScratchContent: string;
  error: string | null;
}

function normalizePath(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

function computeRelativeModulePath(fromFileRel: string, toFileRel: string): string {
  const fromParts = fromFileRel.replace(/^\/+/, '').split('/').slice(0, -1);
  const toParts = toFileRel.replace(/^\/+/, '').split('/');
  let common = 0;
  while (common < fromParts.length && common < toParts.length - 1 && fromParts[common] === toParts[common]) {
    common++;
  }
  const ups = new Array(fromParts.length - common).fill('..');
  const rest = toParts.slice(common);
  const joined = [...ups, ...rest].join('/');
  return joined.startsWith('.') ? joined : `./${joined}`;
}

function stripTsExtension(spec: string): string {
  return spec.replace(/\.(?:ts|tsx|js|jsx|mts|cts|mjs|cjs)$/i, '');
}

/**
 * Rewrite scratch-local or project-root-relative imports so promoted code
 * resolves cleanly from `targetRelPath`.
 */
function rewriteImportsForPromotion(
  content: string,
  targetRelPath: string,
  projectFiles: readonly string[],
): { promotedContent: string; rewrites: ScratchImportRewrite[] } {
  const lines = content.replace(/\r\n?/g, '\n').split('\n');
  const rewrites: ScratchImportRewrite[] = [];
  const normProjectFiles = projectFiles.map((p) => p.replace(/\\/g, '/').replace(/^\/+/, ''));

  const resolveProjectTarget = (rawSpec: string): string | null => {
    const cleaned = rawSpec.replace(/^\.\/+/, '').replace(/^@project\//, '');
    const exact = normProjectFiles.find(
      (f) => f === cleaned || stripTsExtension(f) === stripTsExtension(cleaned),
    );
    if (!exact) return null;
    const rel = computeRelativeModulePath(targetRelPath, exact);
    return /\.[a-z0-9]+$/i.test(rawSpec) ? rel : stripTsExtension(rel);
  };

  const nextLines = lines.map((line, idx) => {
    // 1. JS/TS `import ... from '...'` / `export ... from '...'`
    const esm = /^(\s*(?:import|export)\b[^'"]*?\bfrom\s+['"])([^'"]+)(['"][^]*)$/.exec(line);
    if (esm) {
      const spec = esm[2];
      if (spec.startsWith('@project/') || spec.startsWith('./') || spec.startsWith('../')) {
        const rewritten = resolveProjectTarget(spec);
        if (rewritten && rewritten !== spec) {
          const afterLine = `${esm[1]}${rewritten}${esm[3]}`;
          rewrites.push({
            lineNumber: idx + 1,
            beforeLine: line,
            afterLine,
            fromSpecifier: spec,
            toSpecifier: rewritten,
          });
          return afterLine;
        }
      }
    }

    // 2. Go package header alignment when moving into a named subfolder
    if (targetRelPath.endsWith('.go')) {
      const goPkg = /^(\s*package\s+)main(\s*)$/.exec(line);
      const parts = targetRelPath.replace(/^\/+/, '').split('/');
      if (goPkg && parts.length >= 2) {
        const pkgName = parts[parts.length - 2].replace(/[^a-zA-Z0-9_]/g, '').toLowerCase();
        if (pkgName && pkgName !== 'cmd' && pkgName !== 'main') {
          const afterLine = `${goPkg[1]}${pkgName}${goPkg[2]}`;
          rewrites.push({
            lineNumber: idx + 1,
            beforeLine: line,
            afterLine,
            fromSpecifier: 'package main',
            toSpecifier: `package ${pkgName}`,
          });
          return afterLine;
        }
      }
    }

    return line;
  });

  return {
    promotedContent: nextLines.join('\n'),
    rewrites,
  };
}

export function validScratchDestination(root: string, relativePath: string): boolean {
  const invalid = (part: string) => !part || part === '..' || part === '.';
  return root.startsWith('/') && !root.slice(1).split('/').some(invalid) &&
    !relativePath.split('/').some(invalid) && !/[\\\0]/.test(root + relativePath);
}

const PROMOTE_IMPORT_SPEC_RE = /^\s*(?:import|export)\b[^'"]*?\bfrom\s+['"]([^'"]+)['"]/;
const CANDIDATE_MODULE_EXTS = ['', '.ts', '.tsx', '.js', '.jsx', '.mts', '.cts', '.mjs', '.cjs', '/index.ts', '/index.tsx', '/index.js', '/index.jsx'] as const;

/** Extract all `@project/...` and relative module specifiers referenced by a scratch buffer (OT-16.25). */
export function extractReferencedProjectSpecifiers(scratchContent: string): string[] {
  const specs = new Set<string>();
  for (const line of scratchContent.replace(/\r\n?/g, '\n').split('\n')) {
    const m = PROMOTE_IMPORT_SPEC_RE.exec(line);
    if (!m) continue;
    const spec = m[1].trim();
    if (spec.startsWith('@project/') || spec.startsWith('./') || spec.startsWith('../')) {
      specs.add(spec);
    }
  }
  return [...specs];
}

/**
 * Resolve referenced module files inside the selected destination project independently
 * of open tabs so closed destination files (e.g. `src/utils/money.ts`) are found and
 * rewritten to relative imports before copy or move (OT-16.25).
 */
export async function resolveDestinationProjectFiles(opts: {
  scratchContent: string;
  targetProjectRoot: string;
  openTabPaths?: readonly string[];
  fileExists: (absPath: string) => Promise<boolean>;
}): Promise<string[]> {
  const normRoot = normalizePath(opts.targetProjectRoot);
  const found = new Set<string>();
  const prefix = normRoot === '/' ? '/' : `${normRoot}/`;

  for (const tabPath of opts.openTabPaths ?? []) {
    const norm = tabPath.replace(/\\/g, '/');
    if (norm.startsWith(prefix)) {
      found.add(norm.slice(prefix.length));
    }
  }

  const specs = extractReferencedProjectSpecifiers(opts.scratchContent);
  for (const rawSpec of specs) {
    const cleaned = rawSpec.replace(/^@project\//, '').replace(/^\.\/+/, '').replace(/^\/+/, '');
    if (!cleaned || cleaned.split('/').includes('..')) continue;
    // Skip probing if an open tab already resolved this specifier.
    if ([...found].some((f) => f === cleaned || stripTsExtension(f) === stripTsExtension(cleaned))) {
      continue;
    }
    const candidates = /\.[a-z0-9]+$/i.test(cleaned)
      ? [cleaned]
      : CANDIDATE_MODULE_EXTS.map((ext) => `${cleaned}${ext}`);
    for (const relCand of candidates) {
      if (!validScratchDestination(normRoot, relCand)) continue;
      const absCand = `${normRoot}/${relCand}`;
      const exists = await opts.fileExists(absCand).catch(() => false);
      if (exists) {
        found.add(relCand);
        break;
      }
    }
  }

  return [...found].sort();
}

/**
 * Preview promoting a scratch file into a target project path in `copy` or `move`
 * mode, checking collisions, rewriting imports, and preserving unrelated files.
 */
export function buildScratchPromotionPlan(input: ScratchPromotionPlanInput): ScratchPromotionPlan {
  const normRoot = normalizePath(input.targetProjectRoot);
  const cleanRel = input.targetRelPath.replace(/\\/g, '/').replace(/^\/+/, '');
  const destinationPath = `${normRoot}/${cleanRel}`;
  const invalid = !validScratchDestination(normRoot, input.targetRelPath) || destinationPath === normalizePath(input.scratchPath);

  const { promotedContent, rewrites } = rewriteImportsForPromotion(
    input.scratchContent,
    cleanRel,
    input.projectFiles ?? [],
  );
  const importDiff = extractChangedRegions(
    input.scratchContent.replace(/\r\n?/g, '\n'),
    promotedContent.replace(/\r\n?/g, '\n'),
  );

  let collision: ScratchCollisionKind = 'none';
  let collisionDetail: string | null = null;
  let externalConflict: ThreeWayMergeResult | null = null;

  if (invalid) {
    collision = 'invalid_destination';
    collisionDetail = 'Destination path must be a valid relative path inside the target project.';
  } else if (input.destinationEscapesProjectViaSymlink) {
    collision = 'symlink_escape';
    collisionDetail = `Destination ${destinationPath} resolves outside ${normRoot} via a symlink.`;
  } else if (input.destinationOpenTab?.dirty) {
    collision = 'destination_open_unsaved';
    collisionDetail = `${cleanRel} is currently open with unsaved edits; promotion is blocked until resolved.`;
    if (
      input.destinationExternalDiskContent != null &&
      input.destinationExternalDiskContent !== input.destinationOpenTab.baseContent
    ) {
      externalConflict = threeWayMergeLines(
        input.destinationOpenTab.baseContent,
        input.destinationOpenTab.content,
        input.destinationExternalDiskContent,
        'External disk edit',
      );
    }
  } else if (
    input.destinationOpenTab &&
    input.destinationExternalDiskContent != null &&
    input.destinationExternalDiskContent !== input.destinationOpenTab.baseContent
  ) {
    collision = 'destination_external_conflict';
    collisionDetail = `${cleanRel} was modified externally on disk.`;
    externalConflict = threeWayMergeLines(
      input.destinationOpenTab.baseContent,
      promotedContent,
      input.destinationExternalDiskContent,
      'External disk edit',
    );
  } else if (input.existingDestinationContent != null) {
    collision = 'destination_exists';
    collisionDetail = `${cleanRel} already exists in the target project.`;
  }

  return {
    mode: input.mode,
    scratchPath: normalizePath(input.scratchPath),
    destinationPath,
    targetRelPath: cleanRel,
    collision,
    collisionDetail,
    canApplyWithoutOverwrite: collision === 'none',
    importRewrites: rewrites,
    promotedContent,
    importDiff,
    externalConflict,
    removesOriginalScratch: input.mode === 'move',
  };
}

/**
 * Execute a scratch promotion plan (or cancel cleanly leaving both scratch and
 * project files completely untouched).
 */
export function executeScratchPromotionPlan(
  plan: ScratchPromotionPlan,
  originalScratchContent: string,
  opts: { allowOverwriteExisting?: boolean; cancelled?: boolean } = {},
): ScratchPromotionExecution {
  if (opts.cancelled) {
    return {
      applied: false,
      cancelled: true,
      destinationPath: plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: originalScratchContent,
      error: null,
    };
  }
  if (plan.collision !== 'none' && plan.collision !== 'destination_exists') {
    return {
      applied: false,
      cancelled: false,
      destinationPath: plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: originalScratchContent,
      error: plan.collisionDetail,
    };
  }
  if (plan.collision !== 'none' && !opts.allowOverwriteExisting) {
    return {
      applied: false,
      cancelled: false,
      destinationPath: plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: originalScratchContent,
      error: plan.collisionDetail ?? 'Destination collision blocked promotion.',
    };
  }

  return {
    applied: true,
    cancelled: false,
    destinationPath: plan.destinationPath,
    writtenContent: plan.promotedContent,
    removedScratchPath: plan.mode === 'move' ? plan.scratchPath : null,
    preservedScratchContent: originalScratchContent,
    error: null,
  };
}

export interface ScratchPromotionIo {
  /** Re-read destination immediately before commit to catch concurrent creation/modification. */
  readDestination: (destinationPath: string) => Promise<{ exists: boolean; content: string | null; sha256?: string | null }>;
  /** Commit the promoted file to the target project. Must run BEFORE deleting a moved scratch. */
  writeDestination: (destinationPath: string, content: string, expectedSha256?: string | null) => Promise<void>;
  /** Delete the original scratch file (called ONLY after `writeDestination` succeeds in `move` mode). */
  deleteScratch: (scratchPath: string) => Promise<void>;
}

/**
 * End-to-end scratch promotion workflow (OT-16.25): rechecks destination collisions
 * and concurrent changes right before writing, commits the destination first, and
 * removes the original scratch ONLY after destination commit succeeds in `move` mode.
 */
export async function executeScratchPromotionWorkflow(opts: {
  plan: ScratchPromotionPlan;
  originalScratchContent: string;
  observedDestinationSha256?: string | null;
  observedDestinationContent?: string | null;
  allowOverwriteExisting?: boolean;
  cancelled?: boolean;
  io: ScratchPromotionIo;
}): Promise<ScratchPromotionExecution> {
  const precheck = executeScratchPromotionPlan(opts.plan, opts.originalScratchContent, {
    allowOverwriteExisting: opts.allowOverwriteExisting,
    cancelled: opts.cancelled,
  });
  if (!precheck.applied || precheck.writtenContent === null) {
    return precheck;
  }

  // Recheck live destination state right before writing to catch concurrent creation or edits.
  const liveDest = await opts.io.readDestination(opts.plan.destinationPath);
  const expectedExisted =
    opts.observedDestinationContent != null || Boolean(opts.observedDestinationSha256);
  if (liveDest.exists !== expectedExisted) {
    return {
      applied: false,
      cancelled: false,
      destinationPath: opts.plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: opts.originalScratchContent,
      error: `Destination '${opts.plan.targetRelPath}' changed since preview. Review the destination again.`,
    };
  }
  if (
    liveDest.exists &&
    opts.observedDestinationSha256 &&
    liveDest.sha256 &&
    liveDest.sha256 !== opts.observedDestinationSha256
  ) {
    return {
      applied: false,
      cancelled: false,
      destinationPath: opts.plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: opts.originalScratchContent,
      error: `Destination '${opts.plan.targetRelPath}' changed on disk since preview; re-preview before promoting.`,
    };
  }
  if (
    liveDest.exists &&
    opts.observedDestinationContent != null &&
    liveDest.content != null &&
    liveDest.content !== opts.observedDestinationContent
  ) {
    return {
      applied: false,
      cancelled: false,
      destinationPath: opts.plan.destinationPath,
      writtenContent: null,
      removedScratchPath: null,
      preservedScratchContent: opts.originalScratchContent,
      error: `Destination '${opts.plan.targetRelPath}' changed on disk since preview; re-preview before promoting.`,
    };
  }

  // Commit destination FIRST; if this throws, the original scratch is untouched.
  await opts.io.writeDestination(
    opts.plan.destinationPath,
    precheck.writtenContent,
    liveDest.exists ? (liveDest.sha256 ?? opts.observedDestinationSha256 ?? undefined) : undefined,
  );

  // Only remove the scratch after the destination commit succeeded.
  let removedScratchPath: string | null = null;
  if (opts.plan.mode === 'move') {
    await opts.io.deleteScratch(opts.plan.scratchPath);
    removedScratchPath = opts.plan.scratchPath;
  }

  return {
    applied: true,
    cancelled: false,
    destinationPath: opts.plan.destinationPath,
    writtenContent: precheck.writtenContent,
    removedScratchPath,
    preservedScratchContent: opts.originalScratchContent,
    error: null,
  };
}

// ── OT-16.27: Import legacy Workbench revisions into scratch history once ───

export interface LegacyWorkbenchRevision {
  legacyId: string;
  scratchRelPath: string;
  /** Original creation/save timestamp in epoch milliseconds. */
  timestampMs: number;
  label?: string | null;
  content: string;
  sha256: string;
}

export interface ScratchHistoryRecord {
  id: string;
  relPath: string;
  timestampMs: number;
  label: string;
  eventKind: string;
  sha256: string;
  content: string;
  legacyImportKey?: string | null;
}

export interface LegacyImportPlanItem {
  revision: LegacyWorkbenchRevision;
  importKey: string;
  action: 'import' | 'skip_already_imported' | 'skip_duplicate_snapshot';
  reason: string;
}

export interface LegacyWorkbenchImportPlan {
  items: LegacyImportPlanItem[];
  toImportCount: number;
  skippedDuplicateCount: number;
  preservedOriginalDates: true;
}

export interface LegacyWorkbenchImportResult {
  applied: boolean;
  cancelled: boolean;
  importedCount: number;
  skippedDuplicateCount: number;
  nextHistory: ScratchHistoryRecord[];
  importedKeys: Set<string>;
}

/** Deterministic deduplication key for a legacy Workbench revision. */
export function legacyWorkbenchImportKey(rev: Pick<LegacyWorkbenchRevision, 'legacyId' | 'scratchRelPath' | 'timestampMs' | 'sha256'>): string {
  const normRel = rev.scratchRelPath.replace(/\\/g, '/').replace(/^\/+/, '');
  return `wb::${rev.legacyId}::${normRel}::${rev.timestampMs}::${rev.sha256}`;
}

/**
 * Plan a one-time idempotent import of legacy Workbench revisions into scratch
 * local history, preserving exact original timestamps and flagging duplicates.
 */
export function planLegacyWorkbenchImport(opts: {
  legacyRevisions: readonly LegacyWorkbenchRevision[];
  existingHistory: readonly ScratchHistoryRecord[];
  alreadyImportedKeys?: ReadonlySet<string>;
}): LegacyWorkbenchImportPlan {
  const seenKeys = new Set<string>(opts.alreadyImportedKeys ?? []);
  const seenContentAtTime = new Set<string>();
  for (const h of opts.existingHistory) {
    if (h.legacyImportKey) seenKeys.add(h.legacyImportKey);
    const normRel = h.relPath.replace(/\\/g, '/').replace(/^\/+/, '');
    seenContentAtTime.add(`${normRel}::${h.timestampMs}::${h.sha256}`);
  }

  const batchSeenKeys = new Set<string>();
  const items: LegacyImportPlanItem[] = [];
  let toImportCount = 0;
  let skippedDuplicateCount = 0;

  // Preserve chronological order (oldest first) so history timeline stays monotonic.
  const ordered = [...opts.legacyRevisions].sort(
    (a, b) => a.timestampMs - b.timestampMs || a.legacyId.localeCompare(b.legacyId),
  );

  for (const rev of ordered) {
    const key = legacyWorkbenchImportKey(rev);
    const normRel = rev.scratchRelPath.replace(/\\/g, '/').replace(/^\/+/, '');
    const snapSig = `${normRel}::${rev.timestampMs}::${rev.sha256}`;

    if (seenKeys.has(key) || batchSeenKeys.has(key)) {
      skippedDuplicateCount++;
      items.push({
        revision: rev,
        importKey: key,
        action: 'skip_already_imported',
        reason: 'Legacy Workbench revision was already imported previously.',
      });
      continue;
    }

    if (seenContentAtTime.has(snapSig)) {
      skippedDuplicateCount++;
      items.push({
        revision: rev,
        importKey: key,
        action: 'skip_duplicate_snapshot',
        reason: 'Matching snapshot with identical path, timestamp, and content already exists.',
      });
      continue;
    }

    batchSeenKeys.add(key);
    seenContentAtTime.add(snapSig);
    toImportCount++;
    items.push({
      revision: rev,
      importKey: key,
      action: 'import',
      reason: `Import preserving original timestamp (${new Date(rev.timestampMs).toISOString()}).`,
    });
  }

  return {
    items,
    toImportCount,
    skippedDuplicateCount,
    preservedOriginalDates: true,
  };
}

/**
 * Execute the one-time legacy Workbench revision import (or cancel safely with
 * zero history mutations). Re-running on the resulting history & importedKeys
 * imports 0 entries and creates 0 duplicates.
 */
export function executeLegacyWorkbenchImport(opts: {
  plan: LegacyWorkbenchImportPlan;
  existingHistory: readonly ScratchHistoryRecord[];
  alreadyImportedKeys?: ReadonlySet<string>;
  cancelled?: boolean;
}): LegacyWorkbenchImportResult {
  const importedKeys = new Set<string>(opts.alreadyImportedKeys ?? []);
  if (opts.cancelled) {
    return {
      applied: false,
      cancelled: true,
      importedCount: 0,
      skippedDuplicateCount: opts.plan.skippedDuplicateCount,
      nextHistory: [...opts.existingHistory],
      importedKeys,
    };
  }

  const added: ScratchHistoryRecord[] = [];
  for (const item of opts.plan.items) {
    if (item.action !== 'import') continue;
    importedKeys.add(item.importKey);
    added.push({
      id: `wb_imp_${item.revision.legacyId}`,
      relPath: item.revision.scratchRelPath.replace(/\\/g, '/').replace(/^\/+/, ''),
      timestampMs: item.revision.timestampMs,
      label: item.revision.label?.trim() || 'Imported from Workbench',
      eventKind: 'legacy_workbench_import',
      sha256: item.revision.sha256,
      content: item.revision.content,
      legacyImportKey: item.importKey,
    });
  }

  const nextHistory = [...opts.existingHistory, ...added].sort((a, b) => b.timestampMs - a.timestampMs);
  return {
    applied: added.length > 0,
    cancelled: false,
    importedCount: added.length,
    skippedDuplicateCount: opts.plan.skippedDuplicateCount,
    nextHistory,
    importedKeys,
  };
}
