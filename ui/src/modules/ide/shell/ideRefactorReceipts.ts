// Refactor undo receipt store, types, and shared IDE file/tab helpers (OT-16.02).

import { api, ApiError } from '../../../lib/api/client';
import { EMPTY_FILE_SHA256, findContainingRoot } from './ideProjectHelpers';
import type { FileDiffPreview } from './ideTextEdits';
import type { IdeBufferHost, IdeBufferPerfController } from '../store/ideBufferPerf';
import {
  ideBasename,
  ideTargetKey,
  normalizeEditorLf,
  sha256HexOfText,
  type IdeFileReadResp,
  type IdeOpenTab,
} from '../store/ideTypes';

export interface IdeUndoEditHost extends IdeBufferHost {
  applyAgentEdit(path: string, nextContent: string, range?: { from: number; to: number }): Promise<boolean>;
  /** Latest LSP document version synced for `path` (`null` if not open on an LSP server). */
  lspDocumentVersion?(path: string): number | null;
  /** Refresh file tree after create / rename / delete resource operations. */
  loadTree?(dirPath?: string): Promise<void>;
}

export type RefactorFileKind = 'modified' | 'created' | 'renamed';

export interface RefactorOverwrittenDest {
  path: string;
  beforeText: string;
  beforeRawDisk: string | null;
  beforeSha256: string | null;
}

export interface RefactorFileRecord {
  /** Final path after the refactor completed. */
  path: string;
  /** Original path before a rename (`kind === 'renamed'`). */
  originalPath?: string;
  kind: RefactorFileKind;
  /** Whether the file was open in a tab when the refactor ran. */
  wasOpenTab: boolean;
  existedBefore: boolean;
  /** LF-normalized text before the refactor. */
  beforeText: string;
  /** Raw disk bytes before the refactor (preserves CRLF/mixed EOL when reverting on disk). */
  beforeRawDisk: string | null;
  /** SHA-256 of pre-refactor bytes/text. */
  beforeSha256: string | null;
  /** Saved disk SHA-256 of an open tab at refactor time, when known. */
  beforeDiskSha256?: string | null;
  /** LF-normalized text after the refactor. */
  afterText: string;
  /** Raw disk bytes written by the refactor (null when applied only to an open buffer). */
  afterRawDisk: string | null;
  /** SHA-256 of post-refactor bytes/text. */
  afterSha256: string | null;
  /** Destination overwritten during a `rename` with `overwrite: true`. */
  overwroteDest?: RefactorOverwrittenDest;
}

export interface RefactorReceipt {
  id: string;
  title: string;
  targetKey: string;
  appliedAt: number;
  entries: RefactorFileRecord[];
}

export type RefactorUndoClassification =
  | 'clean_revert'
  | 'created_file_revert'
  | 'external_edit_conflict'
  | 'already_reverted';

export type RefactorUndoConflictReason =
  | 'modified_on_disk'
  | 'modified_in_tab'
  | 'created_modified_on_disk'
  | 'created_modified_in_tab'
  | 'deleted_externally'
  | 'rename_origin_occupied'
  | 'uneditable';

export type RefactorUndoConflictResolution = 'keep_external' | 'force_revert';

export interface RefactorUndoPlanItem {
  id: string;
  path: string;
  originalPath?: string;
  entry: RefactorFileRecord;
  classification: RefactorUndoClassification;
  /** Where the path currently lives when inspected. */
  location: 'tab' | 'disk' | 'missing';
  /** Exact open tab reference reviewed when planning undo (`null` when not open). */
  reviewedTab?: IdeOpenTab | null;
  conflictReason?: RefactorUndoConflictReason;
  conflictDetail?: string;
  /** Always `'keep_external'` for conflicts so later external edits are preserved unless explicitly overridden. */
  defaultResolution?: RefactorUndoConflictResolution;
  currentText: string | null;
  currentRawDisk: string | null;
  currentSha256: string | null;
  originOccupiedTab?: IdeOpenTab | null;
  originOccupiedText?: string | null;
  originOccupiedSha256?: string | null;
  /** Diff showing what reverting this path changes (`current -> before`). */
  revertDiff: FileDiffPreview;
  /** For external-edit conflicts, diff showing what changed AFTER the refactor (`after -> current`). */
  externalDiff?: FileDiffPreview;
}

export interface RefactorUndoPlan {
  receiptId: string;
  title: string;
  targetKey: string;
  items: RefactorUndoPlanItem[];
  cleanCount: number;
  createdRemoveCount: number;
  conflictCount: number;
  alreadyRevertedCount: number;
  summaryNote: string;
  hasConflicts: boolean;
  canUndoAnyByDefault: boolean;
}

export interface RefactorUndoResult {
  ok: boolean;
  revertedPaths: string[];
  removedPaths: string[];
  renamedBackPaths: Array<{ from: string; to: string }>;
  preservedPaths: string[];
  alreadyRevertedPaths: string[];
  stalePaths?: string[];
  abortedReason?: string;
}

export interface RefactorReceiptSnapshotInput {
  exists: boolean;
  before: string;
  tab?: Pick<IdeOpenTab, 'sha256'>;
  disk: Pick<IdeFileReadResp, 'content' | 'sha256'> | null;
}

const MAX_RECEIPTS_PER_TARGET = 20;
let receiptSeq = 1;
const receiptsByTarget = new Map<string, RefactorReceipt[]>();

export function nextRefactorReceiptId(): string {
  receiptSeq += 1;
  return `refactor-${Date.now()}-${receiptSeq}`;
}

export function recordRefactorReceipt(receipt: RefactorReceipt): RefactorReceipt {
  if (receipt.entries.length === 0) return receipt;
  const list = receiptsByTarget.get(receipt.targetKey) ?? [];
  const next = [...list, receipt];
  if (next.length > MAX_RECEIPTS_PER_TARGET) next.splice(0, next.length - MAX_RECEIPTS_PER_TARGET);
  receiptsByTarget.set(receipt.targetKey, next);
  return receipt;
}

export function getRefactorReceipts(target?: IdeBufferHost['target'] | string): RefactorReceipt[] {
  if (target === undefined) {
    const all: RefactorReceipt[] = [];
    for (const list of receiptsByTarget.values()) all.push(...list);
    return all;
  }
  const key = typeof target === 'string' ? target : ideTargetKey(target);
  return [...(receiptsByTarget.get(key) ?? [])];
}

export function getLastRefactorReceipt(target?: IdeBufferHost['target'] | string): RefactorReceipt | null {
  const list = getRefactorReceipts(target);
  return list.length > 0 ? list[list.length - 1] : null;
}

export function removeRefactorReceipt(targetKey: string, receiptId: string): void {
  const list = receiptsByTarget.get(targetKey);
  if (!list) return;
  const filtered = list.filter((r) => r.id !== receiptId);
  if (filtered.length === 0) receiptsByTarget.delete(targetKey);
  else receiptsByTarget.set(targetKey, filtered);
}

export function clearRefactorReceipts(target?: IdeBufferHost['target'] | string): void {
  if (target === undefined) {
    receiptsByTarget.clear();
    return;
  }
  const key = typeof target === 'string' ? target : ideTargetKey(target);
  receiptsByTarget.delete(key);
}

export async function buildAndRecordRefactorReceipt(opts: {
  title: string;
  target: IdeBufferHost['target'];
  touchedFinalPaths: ReadonlySet<string>;
  originOf: ReadonlyMap<string, string>;
  snapshots: ReadonlyMap<string, RefactorReceiptSnapshotInput>;
  liveContent: ReadonlyMap<string, string>;
  liveRawDisk: ReadonlyMap<string, string | null>;
  liveSha: ReadonlyMap<string, string>;
  overwroteDestByPath: ReadonlyMap<string, RefactorOverwrittenDest>;
}): Promise<RefactorReceipt | null> {
  const entries: RefactorFileRecord[] = [];
  for (const finalPath of opts.touchedFinalPaths) {
    const originPath = opts.originOf.get(finalPath) ?? finalPath;
    const originSnap = opts.snapshots.get(originPath);
    const existedBefore = Boolean(originSnap?.exists);
    const afterText = opts.liveContent.get(finalPath) ?? '';
    const afterRawDisk = opts.liveRawDisk.get(finalPath) ?? null;
    const afterSha256 = afterRawDisk !== null
      ? (opts.liveSha.get(finalPath) ?? (await sha256HexOfText(afterRawDisk)) ?? null)
      : ((await sha256HexOfText(afterText)) ?? null);
    const beforeText = originSnap?.before ?? '';
    const beforeRawDisk = originSnap?.disk?.content ?? null;
    const beforeSha256 = originSnap?.disk?.sha256
      ?? (existedBefore ? ((await sha256HexOfText(beforeText)) ?? null) : EMPTY_FILE_SHA256);
    const beforeDiskSha256 = originSnap?.tab?.sha256 ?? originSnap?.disk?.sha256 ?? null;

    if (!existedBefore) {
      entries.push({
        path: finalPath,
        kind: 'created',
        wasOpenTab: Boolean(originSnap?.tab),
        existedBefore: false,
        beforeText: '',
        beforeRawDisk: null,
        beforeSha256: EMPTY_FILE_SHA256,
        afterText,
        afterRawDisk,
        afterSha256,
      });
    } else if (originPath !== finalPath) {
      entries.push({
        path: finalPath,
        originalPath: originPath,
        kind: 'renamed',
        wasOpenTab: Boolean(originSnap?.tab),
        existedBefore: true,
        beforeText,
        beforeRawDisk,
        beforeSha256,
        beforeDiskSha256,
        afterText,
        afterRawDisk,
        afterSha256,
        overwroteDest: opts.overwroteDestByPath.get(finalPath),
      });
    } else if (beforeText !== afterText || beforeRawDisk !== afterRawDisk) {
      entries.push({
        path: finalPath,
        kind: 'modified',
        wasOpenTab: Boolean(originSnap?.tab),
        existedBefore: true,
        beforeText,
        beforeRawDisk,
        beforeSha256,
        beforeDiskSha256,
        afterText,
        afterRawDisk,
        afterSha256,
      });
    }
  }
  if (entries.length === 0) return null;
  return recordRefactorReceipt({
    id: nextRefactorReceiptId(),
    title: opts.title,
    targetKey: ideTargetKey(opts.target),
    appliedAt: Date.now(),
    entries,
  });
}

export function ideFileTargetOf(host: IdeBufferHost, filePath: string): { query: string; target: IdeBufferHost['targetPayload'] } {
  const containing = host.target.kind === 'local' && host.projectRoots ? findContainingRoot(filePath, host.projectRoots) : null;
  return containing && !containing.isPrimary && host.target.kind === 'local'
    ? { query: host.targetQuery({ root: containing.path, path: filePath }), target: { ...host.targetPayload, root: containing.path } }
    : { query: host.targetQuery({ path: filePath }), target: host.targetPayload };
}

/** The file on disk; `null` when it does not exist yet (or was deleted). */
export async function readIdeDiskFile(host: IdeBufferHost, filePath: string): Promise<IdeFileReadResp | null> {
  try {
    return await api.get<IdeFileReadResp>(`/ide/fs/file?${ideFileTargetOf(host, filePath).query}`);
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null;
    throw e;
  }
}

export function isEditableIdeTab(tab: IdeOpenTab): boolean {
  return !tab.loading && !tab.error && !tab.readOnly && !tab.truncated && !tab.binary && !tab.crashRecovery;
}

export function renameOpenIdeTabState(
  host: IdeBufferHost,
  bufPerf: IdeBufferPerfController,
  oldPath: string,
  newPath: string,
): void {
  const idx = host.tabs.findIndex((t) => t.path === oldPath);
  if (idx < 0) return;
  const content = bufPerf.flush(host, oldPath);
  bufPerf.liveBuffers.delete(oldPath);
  const oldTab = host.tabs[idx];
  const updated: IdeOpenTab = { ...oldTab, path: newPath, name: ideBasename(newPath), content };
  host.tabs = host.tabs.map((t, i) => (i === idx ? updated : t));
  if (host.activePath === oldPath) host.activePath = newPath;
  if (host.splitPath === oldPath) host.splitPath = newPath;
}

export function closeOpenIdeTabState(
  host: IdeBufferHost,
  bufPerf: IdeBufferPerfController,
  path: string,
): void {
  const idx = host.tabs.findIndex((t) => t.path === path);
  if (idx < 0) return;
  bufPerf.liveBuffers.delete(path);
  const nextTabs = host.tabs.filter((t) => t.path !== path);
  host.tabs = nextTabs;
  if (host.activePath === path) {
    host.activePath = nextTabs[Math.min(idx, nextTabs.length - 1)]?.path ?? null;
  }
  if (host.splitPath === path) host.splitPath = null;
}

export const EMPTY_UNDO_DIFF: FileDiffPreview = {
  regions: [],
  previewRegions: [],
  hiddenRegionCount: 0,
  hiddenLineCount: 0,
  truncated: false,
};

export function diskMatchesRecorded(
  disk: IdeFileReadResp,
  expectedText: string,
  expectedRaw: string | null,
  expectedSha: string | null,
): boolean {
  const lf = normalizeEditorLf(disk.content);
  if (expectedRaw !== null) {
    const shaOk = expectedSha ? disk.sha256 === expectedSha : true;
    return shaOk && disk.content === expectedRaw;
  }
  if (expectedSha && disk.sha256 === expectedSha) return true;
  return lf === expectedText;
}

export function conflictMessageFor(reason: RefactorUndoConflictReason, path: string, originalPath?: string): string {
  const name = ideBasename(path);
  switch (reason) {
    case 'modified_on_disk':
      return `${name} was edited on disk after this refactor. Later edit is preserved by default.`;
    case 'modified_in_tab':
      return `${name} was edited in its open tab after this refactor. Later edit is preserved by default.`;
    case 'created_modified_on_disk':
      return `${name} was created by this refactor and then edited on disk. Keeping the file preserves that later edit.`;
    case 'created_modified_in_tab':
      return `${name} was created by this refactor and then edited in its open tab. Keeping the file preserves that later edit.`;
    case 'deleted_externally':
      return `${name} was deleted externally after this refactor.`;
    case 'rename_origin_occupied':
      return `Cannot move ${name} back: ${ideBasename(originalPath ?? path)} already exists on disk.`;
    case 'uneditable':
      return `${name} is currently read-only, binary, or unavailable and cannot be reverted automatically.`;
  }
}

export function conflictUndoItem(
  id: string,
  entry: RefactorFileRecord,
  location: 'tab' | 'disk' | 'missing',
  conflictReason: RefactorUndoConflictReason,
  opts: {
    currentText: string | null;
    currentRawDisk: string | null;
    currentSha256: string | null;
    revertDiff: FileDiffPreview;
    externalDiff?: FileDiffPreview;
    originOccupiedTab?: IdeOpenTab | null;
    originOccupiedText?: string | null;
    originOccupiedSha256?: string | null;
  },
): RefactorUndoPlanItem {
  return {
    id,
    path: entry.path,
    originalPath: entry.originalPath,
    entry,
    classification: 'external_edit_conflict',
    location,
    conflictReason,
    conflictDetail: conflictMessageFor(conflictReason, entry.path, entry.originalPath),
    defaultResolution: 'keep_external',
    ...opts,
  };
}
