// Unified multi-file refactor undo planner and executor (OT-16.02).
// Before undoing ANY file, inspects every open buffer and disk file in a
// refactor receipt, classifies each path as `clean_revert`,
// `created_file_revert`, `external_edit_conflict`, or `already_reverted`,
// presents ONE unified undo plan preview that preserves later external edits
// by default unless explicitly overridden, and re-verifies freshness before
// mutating anything.

import { api, ApiError } from '../../../lib/api/client';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { plural } from '../../../lib/plural.ts';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ideEditPreview } from './ideEditPreview.svelte';
import { EMPTY_FILE_SHA256 } from './ideProjectHelpers';
import {
  closeOpenIdeTabState, conflictUndoItem, diskMatchesRecorded, EMPTY_UNDO_DIFF,
  getLastRefactorReceipt, ideFileTargetOf, isEditableIdeTab, readIdeDiskFile,
  removeRefactorReceipt, renameOpenIdeTabState, type IdeUndoEditHost, type RefactorFileRecord,
  type RefactorReceipt, type RefactorUndoConflictReason, type RefactorUndoConflictResolution,
  type RefactorUndoPlan, type RefactorUndoPlanItem, type RefactorUndoResult,
} from './ideRefactorReceipts';
import { extractChangedRegions, refactorUndoSummaryNote } from './ideTextEdits';
import type { IdeBufferPerfController } from '../store/ideBufferPerf';
import { ideBasename, ideTargetKey, normalizeEditorLf, sha256HexOfText, type IdeOpenTab } from '../store/ideTypes';

export {
  buildAndRecordRefactorReceipt, clearRefactorReceipts, closeOpenIdeTabState, getLastRefactorReceipt,
  getRefactorReceipts, ideFileTargetOf, isEditableIdeTab, nextRefactorReceiptId, readIdeDiskFile,
  recordRefactorReceipt, removeRefactorReceipt, renameOpenIdeTabState,
  type IdeUndoEditHost, type RefactorFileKind, type RefactorFileRecord, type RefactorOverwrittenDest,
  type RefactorReceipt, type RefactorReceiptSnapshotInput, type RefactorUndoClassification,
  type RefactorUndoConflictReason, type RefactorUndoConflictResolution, type RefactorUndoPlan,
  type RefactorUndoPlanItem, type RefactorUndoResult,
} from './ideRefactorReceipts';

const EMPTY_DIFF = EMPTY_UNDO_DIFF;
const conflictItem = conflictUndoItem;

async function inspectEntryForUndo(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  entry: RefactorFileRecord,
  index: number,
): Promise<RefactorUndoPlanItem> {
  const id = `undo-${index + 1}-${entry.path}`;
  const tab = host.tabs.find((t) => t.path === entry.path);
  if (tab?.loading) await host.openFile(entry.path, { background: true });
  const liveTab = host.tabs.find((t) => t.path === entry.path);

  // ── Created file ──────────────────────────────────────────────────────────
  if (entry.kind === 'created') {
    const disk = await readIdeDiskFile(host, entry.path);
    if (liveTab) {
      if (!isEditableIdeTab(liveTab)) {
        return conflictItem(id, entry, 'tab', 'uneditable', {
          currentText: null, currentRawDisk: disk?.content ?? null, currentSha256: disk?.sha256 ?? null, revertDiff: EMPTY_DIFF,
        });
      }
      const tabText = bufPerf.flush(host, entry.path);
      const tabSha = (await sha256HexOfText(tabText)) ?? null;
      const tabMatches = tabText === entry.afterText;
      const diskMatches = !disk || diskMatchesRecorded(disk, entry.afterText, entry.afterRawDisk, entry.afterSha256);
      if (tabMatches && diskMatches) {
        return {
          id, path: entry.path, entry, classification: 'created_file_revert', location: 'tab',
          currentText: tabText, currentRawDisk: disk?.content ?? null, currentSha256: disk?.sha256 ?? tabSha,
          revertDiff: extractChangedRegions(tabText, ''),
        };
      }
      const reason: RefactorUndoConflictReason = !tabMatches ? 'created_modified_in_tab' : 'created_modified_on_disk';
      const observed = !tabMatches ? tabText : normalizeEditorLf(disk!.content);
      return conflictItem(id, entry, !tabMatches ? 'tab' : 'disk', reason, {
        currentText: observed, currentRawDisk: disk?.content ?? null, currentSha256: disk?.sha256 ?? tabSha,
        revertDiff: extractChangedRegions(observed, ''),
        externalDiff: extractChangedRegions(entry.afterText, observed),
      });
    }

    if (!disk) {
      return {
        id, path: entry.path, entry, classification: 'already_reverted', location: 'missing',
        currentText: null, currentRawDisk: null, currentSha256: null, revertDiff: EMPTY_DIFF,
      };
    }
    if (disk.read_only || disk.binary || disk.truncated || !disk.sha256) {
      return conflictItem(id, entry, 'disk', 'uneditable', {
        currentText: null, currentRawDisk: disk.content, currentSha256: disk.sha256 || null, revertDiff: EMPTY_DIFF,
      });
    }
    const diskLf = normalizeEditorLf(disk.content);
    if (diskMatchesRecorded(disk, entry.afterText, entry.afterRawDisk, entry.afterSha256)) {
      return {
        id, path: entry.path, entry, classification: 'created_file_revert', location: 'disk',
        currentText: diskLf, currentRawDisk: disk.content, currentSha256: disk.sha256,
        revertDiff: extractChangedRegions(diskLf, ''),
      };
    }
    return conflictItem(id, entry, 'disk', 'created_modified_on_disk', {
      currentText: diskLf, currentRawDisk: disk.content, currentSha256: disk.sha256,
      revertDiff: extractChangedRegions(diskLf, ''),
      externalDiff: extractChangedRegions(entry.afterText, diskLf),
    });
  }

  // ── Renamed file ──────────────────────────────────────────────────────────
  if (entry.kind === 'renamed' && entry.originalPath) {
    const initialOriginTab = host.tabs.find((t) => t.path === entry.originalPath);
    if (initialOriginTab?.loading) await host.openFile(entry.originalPath, { background: true });
    const [destDisk, originDisk] = await Promise.all([
      liveTab ? Promise.resolve(null) : readIdeDiskFile(host, entry.path),
      readIdeDiskFile(host, entry.originalPath),
    ]);
    const originTab = host.tabs.find((t) => t.path === entry.originalPath) ?? null;
    const destExists = Boolean(liveTab || destDisk);
    const originExists = Boolean(originTab || originDisk);

    if (!destExists) {
      if (originExists) {
        const originText = originTab ? bufPerf.flush(host, entry.originalPath) : normalizeEditorLf(originDisk!.content);
        if (originText === entry.beforeText) {
          return {
            id, path: entry.path, originalPath: entry.originalPath, entry,
            classification: 'already_reverted', location: 'missing',
            currentText: originText, currentRawDisk: originDisk?.content ?? null,
            currentSha256: originDisk?.sha256 ?? null, revertDiff: EMPTY_DIFF,
          };
        }
      }
      return conflictItem(id, entry, 'missing', 'deleted_externally', {
        currentText: null, currentRawDisk: null, currentSha256: null,
        revertDiff: extractChangedRegions('', entry.beforeText),
      });
    }

    if (liveTab && !isEditableIdeTab(liveTab)) {
      return conflictItem(id, entry, 'tab', 'uneditable', {
        currentText: null, currentRawDisk: null, currentSha256: null, revertDiff: EMPTY_DIFF,
      });
    }
    if (!liveTab && destDisk && (destDisk.read_only || destDisk.binary || destDisk.truncated || !destDisk.sha256)) {
      return conflictItem(id, entry, 'disk', 'uneditable', {
        currentText: null, currentRawDisk: destDisk.content, currentSha256: destDisk.sha256 || null, revertDiff: EMPTY_DIFF,
      });
    }

    const currentText = liveTab ? bufPerf.flush(host, entry.path) : normalizeEditorLf(destDisk!.content);
    const currentSha256 = liveTab ? ((await sha256HexOfText(currentText)) ?? null) : destDisk!.sha256;
    const location: 'tab' | 'disk' = liveTab ? 'tab' : 'disk';

    if (originExists) {
      const originOccupiedText = originTab
        ? (isEditableIdeTab(originTab) ? bufPerf.flush(host, entry.originalPath) : null)
        : normalizeEditorLf(originDisk!.content);
      return conflictItem(id, entry, location, 'rename_origin_occupied', {
        currentText, currentRawDisk: destDisk?.content ?? null, currentSha256,
        originOccupiedTab: originTab,
        originOccupiedText,
        originOccupiedSha256: originDisk?.sha256 ?? null,
        revertDiff: extractChangedRegions(currentText, entry.beforeText),
        externalDiff: currentText !== entry.afterText ? extractChangedRegions(entry.afterText, currentText) : undefined,
      });
    }

    const matchesAfter = liveTab
      ? currentText === entry.afterText
      : diskMatchesRecorded(destDisk!, entry.afterText, entry.afterRawDisk, entry.afterSha256);
    if (matchesAfter) {
      return {
        id, path: entry.path, originalPath: entry.originalPath, entry,
        classification: 'clean_revert', location,
        currentText, currentRawDisk: destDisk?.content ?? null, currentSha256,
        revertDiff: extractChangedRegions(currentText, entry.beforeText),
      };
    }
    return conflictItem(id, entry, location, liveTab ? 'modified_in_tab' : 'modified_on_disk', {
      currentText, currentRawDisk: destDisk?.content ?? null, currentSha256,
      revertDiff: extractChangedRegions(currentText, entry.beforeText),
      externalDiff: extractChangedRegions(entry.afterText, currentText),
    });
  }

  // ── Modified existing file ────────────────────────────────────────────────
  if (liveTab) {
    if (!isEditableIdeTab(liveTab)) {
      return conflictItem(id, entry, 'tab', 'uneditable', {
        currentText: null, currentRawDisk: null, currentSha256: null, revertDiff: EMPTY_DIFF,
      });
    }
    const tabText = bufPerf.flush(host, entry.path);
    const tabSha = (await sha256HexOfText(tabText)) ?? null;
    if (tabText === entry.afterText) {
      // Detect an external disk edit made behind an open tab to a third state.
      const disk = await readIdeDiskFile(host, entry.path);
      if (disk && entry.beforeDiskSha256) {
        const diskLf = normalizeEditorLf(disk.content);
        const matchesBeforeDisk = disk.sha256 === entry.beforeDiskSha256 || diskLf === entry.beforeText;
        const matchesAfterDisk = (entry.afterSha256 ? disk.sha256 === entry.afterSha256 : false) || diskLf === entry.afterText;
        if (!matchesBeforeDisk && !matchesAfterDisk) {
          return conflictItem(id, entry, 'tab', 'modified_on_disk', {
            currentText: tabText, currentRawDisk: disk.content, currentSha256: disk.sha256,
            revertDiff: extractChangedRegions(diskLf, entry.beforeText),
            externalDiff: extractChangedRegions(entry.afterText, diskLf),
          });
        }
      }
      return {
        id, path: entry.path, entry, classification: 'clean_revert', location: 'tab',
        currentText: tabText, currentRawDisk: null, currentSha256: tabSha,
        revertDiff: extractChangedRegions(tabText, entry.beforeText),
      };
    }
    if (tabText === entry.beforeText) {
      return {
        id, path: entry.path, entry, classification: 'already_reverted', location: 'tab',
        currentText: tabText, currentRawDisk: null, currentSha256: tabSha, revertDiff: EMPTY_DIFF,
      };
    }
    return conflictItem(id, entry, 'tab', 'modified_in_tab', {
      currentText: tabText, currentRawDisk: null, currentSha256: tabSha,
      revertDiff: extractChangedRegions(tabText, entry.beforeText),
      externalDiff: extractChangedRegions(entry.afterText, tabText),
    });
  }

  // Closed file on disk
  const disk = await readIdeDiskFile(host, entry.path);
  if (!disk) {
    return conflictItem(id, entry, 'missing', 'deleted_externally', {
      currentText: null, currentRawDisk: null, currentSha256: null,
      revertDiff: extractChangedRegions('', entry.beforeText),
    });
  }
  if (disk.read_only || disk.binary || disk.truncated || !disk.sha256) {
    return conflictItem(id, entry, 'disk', 'uneditable', {
      currentText: null, currentRawDisk: disk.content, currentSha256: disk.sha256 || null, revertDiff: EMPTY_DIFF,
    });
  }
  const diskLf = normalizeEditorLf(disk.content);
  if (diskMatchesRecorded(disk, entry.afterText, entry.afterRawDisk, entry.afterSha256)) {
    return {
      id, path: entry.path, entry, classification: 'clean_revert', location: 'disk',
      currentText: diskLf, currentRawDisk: disk.content, currentSha256: disk.sha256,
      revertDiff: extractChangedRegions(diskLf, entry.beforeText),
    };
  }
  if (diskMatchesRecorded(disk, entry.beforeText, entry.beforeRawDisk, entry.beforeSha256)) {
    return {
      id, path: entry.path, entry, classification: 'already_reverted', location: 'disk',
      currentText: diskLf, currentRawDisk: disk.content, currentSha256: disk.sha256,
      revertDiff: EMPTY_DIFF,
    };
  }
  return conflictItem(id, entry, 'disk', 'modified_on_disk', {
    currentText: diskLf, currentRawDisk: disk.content, currentSha256: disk.sha256,
    revertDiff: extractChangedRegions(diskLf, entry.beforeText),
    externalDiff: extractChangedRegions(entry.afterText, diskLf),
  });
}

/**
 * Inspect EVERY open buffer and disk file in `receipt` BEFORE undoing anything,
 * returning one unified undo plan with exact per-path classifications.
 */
export async function planRefactorUndo(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  receipt: RefactorReceipt,
): Promise<RefactorUndoPlan> {
  if (ideTargetKey(host.target) !== receipt.targetKey) {
    throw new Error('Cannot undo refactor: the active workspace target changed.');
  }
  const items = await Promise.all(
    receipt.entries.map(async (entry, idx) => {
      const item = await inspectEntryForUndo(host, bufPerf, entry, idx);
      const tab = host.tabs.find((t) => t.path === item.path) ?? null;
      return { ...item, reviewedTab: item.location === 'tab' ? tab : null };
    }),
  );
  let cleanCount = 0;
  let createdRemoveCount = 0;
  let conflictCount = 0;
  let alreadyRevertedCount = 0;
  for (let i = 0; i < items.length; i++) {
    const cls = items[i].classification;
    if (cls === 'clean_revert') cleanCount += 1;
    else if (cls === 'created_file_revert') createdRemoveCount += 1;
    else if (cls === 'external_edit_conflict') conflictCount += 1;
    else alreadyRevertedCount += 1;
  }
  return {
    receiptId: receipt.id,
    title: receipt.title,
    targetKey: receipt.targetKey,
    items,
    cleanCount,
    createdRemoveCount,
    conflictCount,
    alreadyRevertedCount,
    summaryNote: refactorUndoSummaryNote({
      cleanReverts: cleanCount,
      createdRemoves: createdRemoveCount,
      conflicts: conflictCount,
      alreadyReverted: alreadyRevertedCount,
    }),
    hasConflicts: conflictCount > 0,
    canUndoAnyByDefault: cleanCount + createdRemoveCount > 0,
  };
}

/** Returns the first stale path (`item.path` or `entry.originalPath`), or `null` if fresh. */
function findStaleUndoItemTab(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  item: RefactorUndoPlanItem,
  expectedTabRef?: IdeOpenTab | null,
  originAlreadyCleared = false,
): string | null {
  const tab = host.tabs.find((t) => t.path === item.path) ?? null;
  const reviewed = expectedTabRef !== undefined ? expectedTabRef : item.reviewedTab;
  if (item.location === 'tab') {
    if (!tab || (reviewed !== undefined && tab !== reviewed) || !isEditableIdeTab(tab) || bufPerf.getBuffer(host, item.path) !== item.currentText) {
      return item.path;
    }
  } else if (tab !== null) {
    return item.path;
  }
  if (item.entry.kind === 'renamed' && item.entry.originalPath) {
    const originPath = item.entry.originalPath;
    const curOriginTab = host.tabs.find((t) => t.path === originPath) ?? null;
    if (item.conflictReason === 'rename_origin_occupied' && !originAlreadyCleared) {
      if (item.originOccupiedTab !== undefined && curOriginTab !== item.originOccupiedTab) return originPath;
      if (curOriginTab) {
        if (!isEditableIdeTab(curOriginTab) || bufPerf.getBuffer(host, originPath) !== item.originOccupiedText) {
          return originPath;
        }
      }
    } else if (curOriginTab !== null) {
      return originPath;
    }
  }
  return null;
}

async function verifyUndoFreshness(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  toExecute: readonly RefactorUndoPlanItem[],
): Promise<string[]> {
  const stale = new Set<string>();
  for (let i = 0; i < toExecute.length; i++) {
    const bad = findStaleUndoItemTab(host, bufPerf, toExecute[i]);
    if (bad) stale.add(bad);
  }
  if (stale.size > 0) return [...stale];

  await Promise.all(toExecute.map(async (item) => {
    if (item.location === 'tab') {
      if (item.currentRawDisk !== null) {
        const disk = await readIdeDiskFile(host, item.path);
        if (!disk || disk.sha256 !== item.currentSha256) stale.add(item.path);
      }
    } else if (item.location === 'disk') {
      const disk = await readIdeDiskFile(host, item.path);
      if (!disk || disk.sha256 !== item.currentSha256) stale.add(item.path);
    } else {
      const disk = await readIdeDiskFile(host, item.path);
      if (disk !== null) stale.add(item.path);
    }
    if (item.entry.kind === 'renamed' && item.entry.originalPath) {
      const originDisk = await readIdeDiskFile(host, item.entry.originalPath);
      if (item.conflictReason === 'rename_origin_occupied') {
        if (item.originOccupiedSha256) {
          if (!originDisk || originDisk.sha256 !== item.originOccupiedSha256) stale.add(item.entry.originalPath);
        } else if (originDisk !== null) {
          stale.add(item.entry.originalPath);
        }
      } else if (originDisk !== null) {
        stale.add(item.entry.originalPath);
      }
    }
  }));

  for (let i = 0; i < toExecute.length; i++) {
    const bad = findStaleUndoItemTab(host, bufPerf, toExecute[i]);
    if (bad) stale.add(bad);
  }
  return [...stale];
}

/**
 * Execute a previously planned multi-file refactor undo.
 * Conflicting paths default to `'keep_external'` (preserving later external
 * edits) unless `resolutions[path] === 'force_revert'`. Re-verifies every
 * affected path BEFORE mutating ANY file so concurrent edits never clobber data.
 */
export async function executeRefactorUndo(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  plan: RefactorUndoPlan,
  resolutions: Readonly<Record<string, RefactorUndoConflictResolution>> = {},
): Promise<RefactorUndoResult> {
  const owner = host.target;
  const fail = (
    abortedReason: string,
    extra: Partial<RefactorUndoResult> = {},
  ): RefactorUndoResult => ({
    ok: false,
    revertedPaths: [],
    removedPaths: [],
    renamedBackPaths: [],
    preservedPaths: [],
    alreadyRevertedPaths: [],
    abortedReason,
    ...extra,
  });
  if (ideTargetKey(host.target) !== plan.targetKey) return fail('Target changed');

  const toExecute: RefactorUndoPlanItem[] = [];
  const preservedPaths: string[] = [];
  const alreadyRevertedPaths: string[] = [];

  for (let i = 0; i < plan.items.length; i++) {
    const item = plan.items[i];
    if (item.classification === 'already_reverted') {
      alreadyRevertedPaths.push(item.path);
    } else if (item.classification === 'external_edit_conflict') {
      const choice = resolutions[item.path] ?? resolutions[item.id] ?? item.defaultResolution ?? 'keep_external';
      if (choice === 'force_revert' && item.conflictReason !== 'uneditable') toExecute.push(item);
      else preservedPaths.push(item.path);
    } else {
      toExecute.push(item);
    }
  }

  if (toExecute.length === 0) {
    return { ok: true, revertedPaths: [], removedPaths: [], renamedBackPaths: [], preservedPaths, alreadyRevertedPaths };
  }

  const stalePaths = await verifyUndoFreshness(host, bufPerf, toExecute);
  if (host.target !== owner) return fail('Target changed');
  if (stalePaths.length > 0) {
    const names = stalePaths.map((p) => ideBasename(p)).join(', ');
    const reason = `${names} changed while reviewing the undo plan. Review the undo plan again.`;
    toasts.info(reason);
    return fail(reason, { preservedPaths, alreadyRevertedPaths, stalePaths });
  }

  const origin = host.activePath;
  const prefs = readIdePreferences();
  const revertedPaths: string[] = [];
  const removedPaths: string[] = [];
  const renamedBackPaths: Array<{ from: string; to: string }> = [];
  const partial = (): Partial<RefactorUndoResult> => ({
    revertedPaths, removedPaths, renamedBackPaths, preservedPaths, alreadyRevertedPaths,
  });
  const snapDisk = (path: string, content: string | null): void => {
    if (content === null || !prefs.localHistoryEnabled || host.target.kind !== 'local') return;
    const { target } = ideFileTargetOf(host, path);
    void api.post('/ide/history/snapshot', { target, path, content, label: `Before Undo: ${plan.title}` }).catch(() => {});
  };
  const putDisk = (path: string, content: string, expectedSha: string, createDirs: boolean) =>
    api.put('/ide/fs/file', {
      target: ideFileTargetOf(host, path).target,
      path,
      content,
      expected_sha256: expectedSha,
      create_dirs: createDirs,
      local_history_enabled: prefs.localHistoryEnabled,
      local_history_retention_days: prefs.localHistoryRetentionDays,
    });
  const mutateDisk = (op: 'delete' | 'rename', path: string, destPath?: string, expectedSha256?: string | null) =>
    api.post('/ide/fs/mutate', {
      target: ideFileTargetOf(host, path).target,
      op,
      path,
      ...(destPath ? { dest_path: destPath } : {}),
      ...(expectedSha256 ? { expected_sha256: expectedSha256 } : {}),
      local_history_enabled: prefs.localHistoryEnabled,
      local_history_retention_days: prefs.localHistoryRetentionDays,
    });

  const verifiedTabById = new Map<string, IdeOpenTab | null>(
    toExecute.map((item) => [item.id, host.tabs.find((t) => t.path === item.path) ?? null]),
  );
  const staleAbort = (stalePath: string): RefactorUndoResult => {
    const reason = `${ideBasename(stalePath)} changed while undoing. Preserved the newer edit.`;
    toasts.info(reason);
    return fail(reason, { ...partial(), stalePaths: [stalePath] });
  };
  const abortIfStale = (item: RefactorUndoPlanItem, originAlreadyCleared = false): RefactorUndoResult | null => {
    const badPath = findStaleUndoItemTab(host, bufPerf, item, verifiedTabById.get(item.id), originAlreadyCleared);
    return badPath ? staleAbort(badPath) : null;
  };

  let hadResourceOp = false;
  for (let i = toExecute.length - 1; i >= 0; i--) {
    if (host.target !== owner) return fail('Target changed', partial());
    const item = toExecute[i];
    const { entry } = item;
    const preStepAbort = abortIfStale(item);
    if (preStepAbort) return preStepAbort;

    if (entry.kind === 'created') {
      try {
        if (item.currentRawDisk !== null || item.location === 'disk') {
          const freshDisk = await readIdeDiskFile(host, item.path);
          if (host.target !== owner) return fail('Target changed', partial());
          const postReadAbort = abortIfStale(item);
          if (postReadAbort) return postReadAbort;
          if (!freshDisk) {
            if (item.location === 'disk') return staleAbort(item.path);
          } else if (item.currentSha256 && freshDisk.sha256 !== item.currentSha256) {
            return staleAbort(item.path);
          } else {
            await mutateDisk('delete', item.path, undefined, item.currentSha256);
            if (host.target !== owner) return fail('Target changed', partial());
            hadResourceOp = true;
          }
        }
        const afterDelAbort = abortIfStale(item);
        if (afterDelAbort) {
          const live = host.tabs.find((t) => t.path === item.path);
          if (live) { live.dirty = true; live.sha256 = ''; }
          return afterDelAbort;
        }
        const openTab = host.tabs.find((t) => t.path === item.path);
        if (openTab) {
          bufPerf.pushHistorySnapshot(host, item.path, bufPerf.getBuffer(host, item.path), `Before Undo: ${plan.title}`);
          closeOpenIdeTabState(host, bufPerf, item.path);
        }
        removedPaths.push(item.path);
      } catch (e) {
        if (e instanceof ApiError && e.status === 409) return staleAbort(item.path);
        toastError(`Couldn’t remove ${item.path}`, e);
        return fail(`Couldn’t remove ${ideBasename(item.path)}`, partial());
      }
      continue;
    }

    if (entry.kind === 'renamed' && entry.originalPath) {
      try {
        hadResourceOp = true;
        if (item.conflictReason === 'deleted_externally') {
          await putDisk(entry.originalPath, entry.beforeRawDisk ?? entry.beforeText, EMPTY_FILE_SHA256, true);
          if (host.target !== owner) return fail('Target changed', partial());
          renamedBackPaths.push({ from: item.path, to: entry.originalPath });
          revertedPaths.push(entry.originalPath);
          continue;
        }
        if (item.location === 'disk') {
          const freshDest = await readIdeDiskFile(host, item.path);
          if (host.target !== owner) return fail('Target changed', partial());
          const postDestAbort = abortIfStale(item);
          if (postDestAbort) return postDestAbort;
          if (!freshDest || (item.currentSha256 && freshDest.sha256 !== item.currentSha256)) {
            return staleAbort(item.path);
          }
        }
        if (item.conflictReason === 'rename_origin_occupied') {
          const freshOrigin = await readIdeDiskFile(host, entry.originalPath);
          if (host.target !== owner) return fail('Target changed', partial());
          const preOriginDelAbort = abortIfStale(item);
          if (preOriginDelAbort) return preOriginDelAbort;
          if (item.originOccupiedSha256 ? (!freshOrigin || freshOrigin.sha256 !== item.originOccupiedSha256) : freshOrigin !== null) {
            return staleAbort(entry.originalPath);
          }
          if (freshOrigin !== null) {
            await mutateDisk('delete', entry.originalPath, undefined, item.originOccupiedSha256);
            if (host.target !== owner) return fail('Target changed', partial());
          }
          const afterDelAbort = abortIfStale(item);
          if (afterDelAbort) {
            const liveOrigin = host.tabs.find((t) => t.path === entry.originalPath);
            if (liveOrigin && freshOrigin !== null) { liveOrigin.dirty = true; liveOrigin.sha256 = ''; }
            return afterDelAbort;
          }
          closeOpenIdeTabState(host, bufPerf, entry.originalPath);
        }
        await mutateDisk('rename', item.path, entry.originalPath);
        if (host.target !== owner) return fail('Target changed', partial());
        const afterRenameAbort = abortIfStale(item, true);
        if (afterRenameAbort) return afterRenameAbort;
        renameOpenIdeTabState(host, bufPerf, item.path, entry.originalPath);
        renamedBackPaths.push({ from: item.path, to: entry.originalPath });

        if (item.currentText !== entry.beforeText) {
          const movedTab = host.tabs.find((t) => t.path === entry.originalPath);
          if (movedTab) {
            if (!isEditableIdeTab(movedTab) || bufPerf.getBuffer(host, entry.originalPath) !== item.currentText) {
              const reason = `${ideBasename(entry.originalPath)} changed while undoing. Preserved the newer edit.`;
              toasts.info(reason);
              return fail(reason, { ...partial(), stalePaths: [entry.originalPath] });
            }
            bufPerf.pushHistorySnapshot(host, entry.originalPath, bufPerf.getBuffer(host, entry.originalPath), `Before Undo: ${plan.title}`);
            if (!(await host.applyAgentEdit(entry.originalPath, entry.beforeText)) || host.target !== owner) {
              return fail(`Couldn’t revert ${ideBasename(entry.originalPath)}`, partial());
            }
          } else {
            snapDisk(entry.originalPath, item.currentRawDisk);
            await putDisk(entry.originalPath, entry.beforeRawDisk ?? entry.beforeText, item.currentSha256 ?? EMPTY_FILE_SHA256, false);
            if (host.target !== owner) return fail('Target changed', partial());
          }
        }
        if (entry.overwroteDest) {
          await putDisk(entry.overwroteDest.path, entry.overwroteDest.beforeRawDisk ?? entry.overwroteDest.beforeText, EMPTY_FILE_SHA256, true);
          if (host.target !== owner) return fail('Target changed', partial());
        }
        revertedPaths.push(entry.originalPath);
      } catch (e) {
        if (e instanceof ApiError && e.status === 409) return staleAbort(entry.originalPath);
        toastError(`Couldn’t revert rename ${item.path} → ${entry.originalPath}`, e);
        return fail(`Couldn’t revert ${ideBasename(item.path)}`, partial());
      }
      continue;
    }

    // Modified existing file
    const openTab = host.tabs.find((t) => t.path === item.path);
    if (openTab) {
      if (item.conflictReason === 'modified_on_disk' && item.currentRawDisk !== null) {
        try {
          snapDisk(item.path, item.currentRawDisk);
          await putDisk(item.path, entry.beforeRawDisk ?? entry.beforeText, item.currentSha256 ?? EMPTY_FILE_SHA256, false);
          if (host.target !== owner) return fail('Target changed', partial());
        } catch (e) {
          toastError(`Couldn’t revert ${item.path}`, e);
          return fail(`Couldn’t revert ${ideBasename(item.path)}`, partial());
        }
        // Revalidate tab identity & buffer again after awaiting the disk revert.
        const postPutAbort = abortIfStale(item);
        if (postPutAbort) return postPutAbort;
      }
      bufPerf.pushHistorySnapshot(host, item.path, bufPerf.getBuffer(host, item.path), `Before Undo: ${plan.title}`);
      if (!(await host.applyAgentEdit(item.path, entry.beforeText)) || host.target !== owner) {
        return fail(`Couldn’t revert ${ideBasename(item.path)}`, partial());
      }
      revertedPaths.push(item.path);
      continue;
    }

    try {
      snapDisk(item.path, item.currentRawDisk);
      await putDisk(item.path, entry.beforeRawDisk ?? entry.beforeText, item.currentSha256 ?? EMPTY_FILE_SHA256, item.currentSha256 === null);
      if (host.target !== owner) return fail('Target changed', partial());
      revertedPaths.push(item.path);
    } catch (e) {
      toastError(`Couldn’t revert ${item.path}`, e);
      return fail(`Couldn’t revert ${ideBasename(item.path)}`, partial());
    }
  }

  if (hadResourceOp && host.loadTree) void host.loadTree().catch(() => {});
  if (origin && host.activePath !== origin && host.tabs.some((t) => t.path === origin)) {
    await host.openFile(origin, { preview: false });
  }
  return { ok: true, revertedPaths, removedPaths, renamedBackPaths, preservedPaths, alreadyRevertedPaths };
}

/**
 * Inspect the last (or given) refactor receipt, open ONE unified undo plan
 * preview modal, preserve later external edits unless explicitly overridden,
 * and apply the confirmed undo plan consistently across open tabs and disk.
 */
export async function runUndoRefactor(
  host: IdeUndoEditHost,
  bufPerf: IdeBufferPerfController,
  receipt?: RefactorReceipt | null,
): Promise<RefactorUndoResult | null> {
  const targetReceipt = receipt ?? getLastRefactorReceipt(host.target);
  if (!targetReceipt) {
    toasts.info('No recent refactor to undo');
    return null;
  }
  const owner = host.target;
  let plan: RefactorUndoPlan;
  try {
    plan = await planRefactorUndo(host, bufPerf, targetReceipt);
  } catch (e) {
    if (host.target === owner) toastError(`Couldn’t prepare undo for “${targetReceipt.title}”`, e);
    return null;
  }
  if (host.target !== owner) return null;

  if (plan.items.every((item) => item.classification === 'already_reverted')) {
    removeRefactorReceipt(targetReceipt.targetKey, targetReceipt.id);
    toasts.info(`“${targetReceipt.title}” is already reverted`);
    return {
      ok: true,
      revertedPaths: [],
      removedPaths: [],
      renamedBackPaths: [],
      preservedPaths: [],
      alreadyRevertedPaths: plan.items.map((i) => i.path),
    };
  }

  ideEditPreview.current?.decide(false);
  const decision = new Promise<Record<string, RefactorUndoConflictResolution> | null>((resolve) => {
    let settled = false;
    const finish = (val: Record<string, RefactorUndoConflictResolution> | null): void => {
      if (settled) return;
      settled = true;
      resolve(val);
    };
    ideEditPreview.current = {
      title: `Undo “${plan.title}”`,
      files: [],
      note: plan.summaryNote,
      decide: (apply) => finish(apply ? {} : null),
      undo: { plan, decide: finish },
    };
  });
  const dialog = ideEditPreview.current;
  const resolutions = await decision;
  if (ideEditPreview.current !== dialog) return null;
  ideEditPreview.current = null;
  if (resolutions === null || host.target !== owner) return null;

  const result = await executeRefactorUndo(host, bufPerf, plan, resolutions);
  if (!result.ok) return result;

  removeRefactorReceipt(targetReceipt.targetKey, targetReceipt.id);
  const changed = result.revertedPaths.length + result.removedPaths.length;
  if (changed > 0 && result.preservedPaths.length > 0) {
    toasts.info(
      `Undid “${plan.title}”`,
      `Reverted ${plural(changed, 'file')}; preserved ${plural(result.preservedPaths.length, 'later external edit')}.`,
    );
  } else if (changed > 0) {
    toasts.info(`Undid “${plan.title}”`, `Reverted ${plural(changed, 'file')}.`);
  } else if (result.preservedPaths.length > 0) {
    toasts.info(
      `Kept later edits for “${plan.title}”`,
      `Preserved ${plural(result.preservedPaths.length, 'conflicting file')}.`,
    );
  }
  return result;
}
