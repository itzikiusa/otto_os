// Applying a language server's edits: quick fixes, and the WorkspaceEdits of
// refactors and source actions (several files, new files, file renames).
// Incomplete or unsupported WorkspaceEdits, existing destinations without
// `overwrite: true`, or stale document revisions block the entire apply before
// touching any file. An edit to more than one file, a closed/new file, or any
// file create/rename is shown in the preview modal first; cancellation writes
// nothing. An open tab takes its edits as ONE undo step; a closed file goes
// through the IDE's write path; either way Local History keeps the file as it was.

import { api } from '../../../lib/api/client';
import type { PooledLspAction } from '../../../lib/components/cm-ide-lsp-actions';
import { workspaceEditFromTextEdits, type LspWorkspaceEditOp, type ParsedLspWorkspaceEdit } from '../../../lib/components/cm-ide-lsp-workspace-edit';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { plural } from '../../../lib/plural.ts';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ideEditPreview, type IdePreviewOperation } from './ideEditPreview.svelte';
import { EMPTY_FILE_SHA256 } from './ideProjectHelpers';
import { buildAndRecordRefactorReceipt, ideFileTargetOf, isEditableIdeTab, readIdeDiskFile, renameOpenIdeTabState, runUndoRefactor, type IdeUndoEditHost, type RefactorOverwrittenDest } from './ideRefactorUndo';
import { applyTextEditsToString, changedLines, diskWriteNote, extractChangedRegions, textEditToOffsets } from './ideTextEdits';
import type { IdeBufferHost, IdeBufferPerfController } from '../store/ideBufferPerf';
import { detectTextEol, diskEolsOf, ideBasename, normalizeEditorLf, serializeTabDiskContent, sha256HexOfText, type IdeFileReadResp, type IdeOpenTab, type IdeRenameEdit, type IdeTextEdit } from '../store/ideTypes';

export {
  clearRefactorReceipts, executeRefactorUndo, getLastRefactorReceipt, getRefactorReceipts, planRefactorUndo, runUndoRefactor,
  type RefactorFileKind, type RefactorFileRecord, type RefactorReceipt, type RefactorUndoClassification,
  type RefactorUndoConflictReason, type RefactorUndoConflictResolution, type RefactorUndoPlan, type RefactorUndoPlanItem, type RefactorUndoResult,
} from './ideRefactorUndo';

export type IdeServerEditHost = IdeUndoEditHost;

interface PathSnapshot {
  path: string;
  tab?: IdeOpenTab;
  disk: IdeFileReadResp | null;
  exists: boolean;
  before: string;
  /** Tracked LSP version at snapshot time (`undefined` if host does not expose versions). */
  lspVersion: number | null | undefined;
  /** First non-null LSP revision demanded by an edit operation for this path. */
  expectedVersion?: number;
  /** Must remain absent on disk before apply (non-overwrite create/rename destination). */
  mustStayAbsent?: boolean;
}

type PreparedStep =
  | {
      id: string;
      step: number;
      kind: 'create';
      path: string;
      overwrite: boolean;
      skipped: boolean;
      existedBeforeStep: boolean;
    }
  | {
      id: string;
      step: number;
      kind: 'rename';
      oldPath: string;
      newPath: string;
      overwrite: boolean;
      skipped: boolean;
      destExistedBeforeStep: boolean;
    }
  | {
      id: string;
      step: number;
      kind: 'edit';
      path: string;
      version: number | null;
      edits: IdeTextEdit[];
      preview: Extract<IdePreviewOperation, { kind: 'edit' }>;
      implicitCreate: boolean;
    };

function normalizePlanOps(host: IdeBufferHost, ops: readonly LspWorkspaceEditOp[]): LspWorkspaceEditOp[] {
  return ops.map((op) => {
    if (op.kind === 'create') return { ...op, path: host.resolvePath(op.path) };
    if (op.kind === 'rename') return { ...op, oldPath: host.resolvePath(op.oldPath), newPath: host.resolvePath(op.newPath) };
    const p = host.resolvePath(op.path);
    return { ...op, path: p, edits: op.edits.map((e) => ({ ...e, path: p })) };
  });
}

function uniquePathsOf(ops: readonly LspWorkspaceEditOp[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const add = (p: string) => { if (!seen.has(p)) { seen.add(p); out.push(p); } };
  for (let i = 0; i < ops.length; i++) {
    const op = ops[i];
    if (op.kind === 'create' || op.kind === 'edit') add(op.path);
    else { add(op.oldPath); add(op.newPath); }
  }
  return out;
}

function simulatePlan(
  ops: readonly LspWorkspaceEditOp[],
  snapshots: Map<string, PathSnapshot>,
): { steps: PreparedStep[]; error?: string } {
  const vfiles = new Map<string, { exists: boolean; content: string; mutated: boolean }>();
  for (const [path, snap] of snapshots) {
    vfiles.set(path, { exists: snap.exists, content: snap.before, mutated: false });
  }

  const steps: PreparedStep[] = [];
  for (let i = 0; i < ops.length; i++) {
    const op = ops[i];
    const step = i + 1;

    if (op.kind === 'create') {
      const snap = snapshots.get(op.path)!;
      const v = vfiles.get(op.path)!;
      if (v.exists) {
        if (op.overwrite) {
          steps.push({ id: `op-${step}`, step, kind: 'create', path: op.path, overwrite: true, skipped: false, existedBeforeStep: true });
          v.exists = true;
          v.content = '';
          v.mutated = true;
        } else if (op.ignoreIfExists) {
          steps.push({ id: `op-${step}`, step, kind: 'create', path: op.path, overwrite: false, skipped: true, existedBeforeStep: true });
        } else {
          return { steps: [], error: `Cannot create ${ideBasename(op.path)}: destination already exists.` };
        }
      } else {
        if (!v.mutated) snap.mustStayAbsent = true;
        steps.push({ id: `op-${step}`, step, kind: 'create', path: op.path, overwrite: Boolean(op.overwrite), skipped: false, existedBeforeStep: false });
        v.exists = true;
        v.content = '';
        v.mutated = true;
      }
      continue;
    }

    if (op.kind === 'rename') {
      const src = vfiles.get(op.oldPath)!;
      const dst = vfiles.get(op.newPath)!;
      const dstSnap = snapshots.get(op.newPath)!;
      if (!src.exists) {
        return { steps: [], error: `Cannot rename ${ideBasename(op.oldPath)}: source file does not exist.` };
      }
      if (op.oldPath === op.newPath) {
        steps.push({ id: `op-${step}`, step, kind: 'rename', oldPath: op.oldPath, newPath: op.newPath, overwrite: false, skipped: true, destExistedBeforeStep: true });
        continue;
      }
      if (dst.exists) {
        if (op.overwrite) {
          steps.push({ id: `op-${step}`, step, kind: 'rename', oldPath: op.oldPath, newPath: op.newPath, overwrite: true, skipped: false, destExistedBeforeStep: true });
          dst.exists = true;
          dst.content = src.content;
          dst.mutated = true;
          src.exists = false;
          src.content = '';
          src.mutated = true;
        } else if (op.ignoreIfExists) {
          steps.push({ id: `op-${step}`, step, kind: 'rename', oldPath: op.oldPath, newPath: op.newPath, overwrite: false, skipped: true, destExistedBeforeStep: true });
        } else {
          return { steps: [], error: `Cannot rename ${ideBasename(op.oldPath)} to ${ideBasename(op.newPath)}: destination already exists.` };
        }
      } else {
        if (!dst.mutated) dstSnap.mustStayAbsent = true;
        steps.push({ id: `op-${step}`, step, kind: 'rename', oldPath: op.oldPath, newPath: op.newPath, overwrite: Boolean(op.overwrite), skipped: false, destExistedBeforeStep: false });
        dst.exists = true;
        dst.content = src.content;
        dst.mutated = true;
        src.exists = false;
        src.content = '';
        src.mutated = true;
      }
      continue;
    }

    // op.kind === 'edit'
    const snap = snapshots.get(op.path)!;
    const v = vfiles.get(op.path)!;
    if (typeof op.version === 'number') {
      const checkVersion = !v.mutated || snap.exists;
      if (checkVersion && snap.lspVersion !== undefined && snap.lspVersion !== op.version) {
        const currentText = snap.lspVersion === null ? 'not open in language server' : `revision ${snap.lspVersion}`;
        return {
          steps: [],
          error: `${ideBasename(op.path)} changed (expected revision ${op.version}, ${currentText}). Run the action again.`,
        };
      }
      if (snap.expectedVersion === undefined) snap.expectedVersion = op.version;
    }
    const implicitCreate = !v.exists;
    const before = v.exists ? v.content : '';
    const after = applyTextEditsToString(before, op.edits);
    const diff = extractChangedRegions(before, after, { contextLines: 0 });
    const preview_lines = changedLines(before, after);
    steps.push({
      id: `op-${step}`,
      step,
      kind: 'edit',
      path: op.path,
      version: op.version,
      edits: op.edits,
      implicitCreate,
      preview: {
        id: `op-${step}`,
        step,
        kind: 'edit',
        path: op.path,
        occurrences: op.edits.length,
        preview_lines,
        diff,
      },
    });
    v.exists = true;
    v.content = after;
  }

  return { steps };
}

function buildPreview(
  host: IdeServerEditHost,
  steps: readonly PreparedStep[],
  snapshots: Map<string, PathSnapshot>,
): { files: IdeRenameEdit[]; operations: IdePreviewOperation[]; note?: string } {
  const written = new Set<string>();
  const created = new Set<string>();
  const renamed = new Set<string>();
  const files: IdeRenameEdit[] = [];
  const operations: IdePreviewOperation[] = [];

  for (let i = 0; i < steps.length; i++) {
    const s = steps[i];
    if (s.kind === 'create') {
      operations.push({ id: s.id, step: s.step, kind: 'create', path: s.path, overwrite: s.overwrite, skipped: s.skipped });
      if (!s.skipped) {
        if (s.existedBeforeStep && !snapshots.get(s.path)?.tab) written.add(s.path);
        else if (!s.existedBeforeStep) created.add(s.path);
      }
      continue;
    }
    if (s.kind === 'rename') {
      operations.push({
        id: s.id,
        step: s.step,
        kind: 'rename',
        path: s.newPath,
        oldPath: s.oldPath,
        newPath: s.newPath,
        overwrite: s.overwrite,
        skipped: s.skipped,
      });
      if (!s.skipped) renamed.add(`${ideBasename(s.oldPath)} → ${ideBasename(s.newPath)}`);
      continue;
    }
    operations.push(s.preview);
    const snap = snapshots.get(s.path);
    if (!snap?.tab) {
      // typescript-language-server creates a moved-to file empty before it sends the edit.
      if (s.implicitCreate || (snap?.disk && !snap.disk.content && !written.has(s.path))) created.add(s.path);
      else if (!created.has(s.path)) written.add(s.path);
    }
    files.push({
      path: s.path,
      occurrences: s.preview.occurrences,
      preview_lines: s.preview.preview_lines,
      diff: s.preview.diff,
    });
  }

  // Ensure `files` always lists touched paths even for pure create/rename plans.
  if (files.length === 0) {
    for (let i = 0; i < operations.length; i++) {
      const op = operations[i];
      if (op.kind === 'create') files.push({ path: op.path, occurrences: 1, preview_lines: [] });
      else if (op.kind === 'rename') files.push({ path: op.newPath, occurrences: 1, preview_lines: [] });
    }
  }

  const note = diskWriteNote(
    [...written],
    [...created],
    readIdePreferences().localHistoryEnabled && host.target.kind === 'local',
    [...renamed],
  );
  return { files, operations, note };
}

function checkOpenTabsAndVersionsFresh(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  owner: IdeServerEditHost['target'],
  snapshots: Map<string, PathSnapshot>,
): string | null {
  if (host.target !== owner) return 'Target changed';
  for (const snap of snapshots.values()) {
    const curTab = host.tabs.find((t) => t.path === snap.path);
    if (curTab !== snap.tab) return 'The files changed. Run the action again to review the new changes.';
    if (snap.tab) {
      if (!isEditableIdeTab(snap.tab) || bufPerf.getBuffer(host, snap.path) !== snap.before) {
        return 'The files changed. Run the action again to review the new changes.';
      }
    }
    if (snap.expectedVersion !== undefined && host.lspDocumentVersion) {
      const nowVer = host.lspDocumentVersion(snap.path);
      if (nowVer !== snap.expectedVersion) {
        return `${ideBasename(snap.path)} changed (expected revision ${snap.expectedVersion}). Run the action again.`;
      }
    }
  }
  return null;
}

async function verifyFreshBeforeApply(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  owner: IdeServerEditHost['target'],
  snapshots: Map<string, PathSnapshot>,
): Promise<string | null> {
  const preErr = checkOpenTabsAndVersionsFresh(host, bufPerf, owner, snapshots);
  if (preErr) return preErr;
  const diskChecks = [...snapshots.values()].filter((s) => !s.tab);
  if (diskChecks.length > 0) {
    const freshList = await Promise.all(diskChecks.map((s) => readIdeDiskFile(host, s.path)));
    // Revalidate all open buffers, tab identities, and LSP revisions synchronously
    // after all awaited disk reads complete and before any mutation begins.
    const postErr = checkOpenTabsAndVersionsFresh(host, bufPerf, owner, snapshots);
    if (postErr) return postErr;
    for (let i = 0; i < diskChecks.length; i++) {
      const snap = diskChecks[i];
      const fresh = freshList[i];
      if (!snap.disk) {
        if (fresh !== null && (snap.mustStayAbsent || fresh.sha256 !== EMPTY_FILE_SHA256)) {
          return `${ideBasename(snap.path)} already exists on disk. Run the action again.`;
        }
      } else if (!fresh || fresh.sha256 !== snap.disk.sha256) {
        return `${ideBasename(snap.path)} changed on disk. Run the action again.`;
      }
    }
  }
  return null;
}

async function applyStepsNow(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  steps: readonly PreparedStep[],
  snapshots: Map<string, PathSnapshot>,
  title: string,
  owner: IdeServerEditHost['target'],
  skipDiskRecheck: boolean,
): Promise<boolean> {
  const origin = host.activePath;
  const prefs = readIdePreferences();
  const staleMsg = skipDiskRecheck
    ? checkOpenTabsAndVersionsFresh(host, bufPerf, owner, snapshots)
    : await verifyFreshBeforeApply(host, bufPerf, owner, snapshots);
  if (staleMsg) {
    if (host.target === owner) toasts.info(staleMsg);
    return false;
  }

  const applied: string[] = [];
  const stopped = (reason?: string) => {
    if (applied.length) toasts.error(`Changes stopped after updating ${applied.join(', ')}`, reason ?? 'Review these files before running the action again.');
    else if (reason && host.target === owner) toasts.info(reason);
    return false;
  };

  // Track live disk state, tab identity, and rename lineage across ordered steps.
  const liveContent = new Map<string, string>();
  const liveRawDisk = new Map<string, string | null>();
  const liveSha = new Map<string, string>();
  const liveExists = new Map<string, boolean>();
  const liveTab = new Map<string, IdeOpenTab | undefined>();
  const mutatedPaths = new Set<string>();
  const snapshotted = new Set<string>();
  const originOf = new Map<string, string>();
  const overwroteDestByPath = new Map<string, RefactorOverwrittenDest>();
  const touchedFinalPaths = new Set<string>();
  let currentOrigin = origin;
  let hadResourceOp = false;

  for (const [path, snap] of snapshots) {
    liveContent.set(path, snap.before);
    liveRawDisk.set(path, snap.disk?.content ?? null);
    liveSha.set(path, snap.disk?.sha256 ?? EMPTY_FILE_SHA256);
    liveExists.set(path, snap.exists);
    liveTab.set(path, snap.tab);
  }

  const checkStepTabFresh = (path: string, expectedVersion?: number | null): string | null => {
    if (host.target !== owner) return 'Target changed';
    const expectedTab = liveTab.get(path);
    const curTab = host.tabs.find((t) => t.path === path);
    if (curTab !== expectedTab) {
      return `${ideBasename(path)} changed while applying edits. Run the action again.`;
    }
    if (curTab) {
      if (!isEditableIdeTab(curTab) || bufPerf.getBuffer(host, path) !== liveContent.get(path)) {
        return `${ideBasename(path)} changed while applying edits. Run the action again.`;
      }
    }
    if (
      typeof expectedVersion === 'number'
      && !mutatedPaths.has(path)
      && host.lspDocumentVersion
      && host.lspDocumentVersion(path) !== expectedVersion
    ) {
      return `${ideBasename(path)} changed (expected revision ${expectedVersion}). Run the action again.`;
    }
    return null;
  };

  for (let i = 0; i < steps.length; i++) {
    if (host.target !== owner) return stopped();
    const s = steps[i];

    if (s.kind === 'create') {
      if (s.skipped) continue;
      const createErr = checkStepTabFresh(s.path);
      if (createErr) return stopped(createErr);
      hadResourceOp = true;
      const openTab = host.tabs.find((t) => t.path === s.path);
      if (openTab) {
        if (!isEditableIdeTab(openTab)) return stopped();
        const current = bufPerf.getBuffer(host, s.path);
        bufPerf.pushHistorySnapshot(host, s.path, current, `Before ${title}`);
        if (!(await host.applyAgentEdit(s.path, '')) || host.target !== owner) return stopped();
        liveContent.set(s.path, '');
        liveExists.set(s.path, true);
        mutatedPaths.add(s.path);
        touchedFinalPaths.add(s.path);
        applied.push(s.path);
        continue;
      }
      try {
        const { target } = ideFileTargetOf(host, s.path);
        const existed = liveExists.get(s.path) === true;
        const rawPrev = liveRawDisk.get(s.path);
        if (existed && rawPrev !== null && rawPrev !== undefined && !snapshotted.has(s.path) && prefs.localHistoryEnabled && host.target.kind === 'local') {
          snapshotted.add(s.path);
          void api.post('/ide/history/snapshot', { target, path: s.path, content: rawPrev, label: `Before ${title}` }).catch(() => {});
        }
        const resp = await api.put<{ sha256?: string } | undefined>('/ide/fs/file', {
          target,
          path: s.path,
          content: '',
          expected_sha256: existed ? (liveSha.get(s.path) ?? EMPTY_FILE_SHA256) : EMPTY_FILE_SHA256,
          create_dirs: !existed,
          local_history_enabled: prefs.localHistoryEnabled,
          local_history_retention_days: prefs.localHistoryRetentionDays,
        });
        if (host.target !== owner) return false;
        liveContent.set(s.path, '');
        liveRawDisk.set(s.path, '');
        liveSha.set(s.path, resp?.sha256 ?? EMPTY_FILE_SHA256);
        liveExists.set(s.path, true);
        mutatedPaths.add(s.path);
        touchedFinalPaths.add(s.path);
        applied.push(s.path);
      } catch (e) {
        toastError(`Couldn’t create ${s.path}`, e);
        return stopped();
      }
      continue;
    }

    if (s.kind === 'rename') {
      if (s.skipped) continue;
      const preErr = checkStepTabFresh(s.oldPath) ?? checkStepTabFresh(s.newPath);
      if (preErr) return stopped(preErr);
      hadResourceOp = true;
      try {
        const { target: oldTarget } = ideFileTargetOf(host, s.oldPath);
        let overwroteDest = false;
        if (s.overwrite && liveExists.get(s.newPath)) {
          overwroteDest = true;
          const destSnap = snapshots.get(s.newPath);
          const beforeSha = destSnap?.disk?.sha256 ?? (destSnap?.exists ? (await sha256HexOfText(destSnap.before)) : null) ?? null;
          if (host.target !== owner) return false;
          const postHashErr = checkStepTabFresh(s.newPath) ?? checkStepTabFresh(s.oldPath);
          if (postHashErr) return stopped(postHashErr);
          if (!liveTab.get(s.newPath)) {
            const freshDest = await readIdeDiskFile(host, s.newPath);
            if (host.target !== owner) return false;
            const postReadErr = checkStepTabFresh(s.newPath) ?? checkStepTabFresh(s.oldPath);
            if (postReadErr) return stopped(postReadErr);
            if (!freshDest || freshDest.sha256 !== liveSha.get(s.newPath)) {
              return stopped(`${ideBasename(s.newPath)} changed on disk before overwrite. Run the action again.`);
            }
          }
          if (destSnap?.exists && !overwroteDestByPath.has(s.newPath)) {
            overwroteDestByPath.set(s.newPath, {
              path: s.newPath,
              beforeText: destSnap.before,
              beforeRawDisk: destSnap.disk?.content ?? null,
              beforeSha256: beforeSha,
            });
          }
          const expectedDestSha = liveTab.get(s.newPath)?.sha256 || liveSha.get(s.newPath) || beforeSha || undefined;
          const { target: newTarget } = ideFileTargetOf(host, s.newPath);
          await api.post('/ide/fs/mutate', {
            target: newTarget,
            op: 'delete',
            path: s.newPath,
            ...(expectedDestSha ? { expected_sha256: expectedDestSha } : {}),
            local_history_enabled: prefs.localHistoryEnabled,
            local_history_retention_days: prefs.localHistoryRetentionDays,
          });
          if (host.target !== owner) return false;
          const afterDelErr = checkStepTabFresh(s.newPath) ?? checkStepTabFresh(s.oldPath);
          if (afterDelErr) {
            const keptDest = host.tabs.find((t) => t.path === s.newPath);
            if (keptDest) { keptDest.dirty = true; keptDest.sha256 = ''; }
            return stopped(afterDelErr);
          }
        }
        await api.post('/ide/fs/mutate', {
          target: oldTarget,
          op: 'rename',
          path: s.oldPath,
          dest_path: s.newPath,
          local_history_enabled: prefs.localHistoryEnabled,
          local_history_retention_days: prefs.localHistoryRetentionDays,
        });
        if (host.target !== owner) return false;
        const afterRenameErr = checkStepTabFresh(s.newPath) ?? checkStepTabFresh(s.oldPath);
        if (afterRenameErr) {
          const keptDest = host.tabs.find((t) => t.path === s.newPath);
          if (keptDest) { keptDest.dirty = true; keptDest.sha256 = ''; }
          return stopped(afterRenameErr);
        }
        if (overwroteDest) {
          const destTab = host.tabs.find((t) => t.path === s.newPath);
          if (destTab) {
            host.tabs = host.tabs.filter((t) => t.path !== s.newPath);
            bufPerf.liveBuffers.delete(s.newPath);
          }
          liveTab.set(s.newPath, undefined);
        }
        renameOpenIdeTabState(host, bufPerf, s.oldPath, s.newPath);
        void import('../editor/ideEditingInsightsState.svelte').then((m) => m.ideEditingInsights.rebindSelectionsOnRename(s.oldPath, s.newPath)).catch(() => {});
        liveTab.set(s.newPath, host.tabs.find((t) => t.path === s.newPath));
        liveTab.set(s.oldPath, undefined);
        if (currentOrigin === s.oldPath) currentOrigin = s.newPath;
        const orig = originOf.get(s.oldPath) ?? s.oldPath;
        originOf.set(s.newPath, orig);
        originOf.delete(s.oldPath);
        touchedFinalPaths.delete(s.oldPath);
        touchedFinalPaths.add(s.newPath);
        liveContent.set(s.newPath, liveContent.get(s.oldPath) ?? '');
        liveRawDisk.set(s.newPath, liveRawDisk.get(s.oldPath) ?? null);
        liveSha.set(s.newPath, liveSha.get(s.oldPath) ?? EMPTY_FILE_SHA256);
        liveExists.set(s.newPath, true);
        liveContent.set(s.oldPath, '');
        liveRawDisk.set(s.oldPath, null);
        liveSha.set(s.oldPath, EMPTY_FILE_SHA256);
        liveExists.set(s.oldPath, false);
        mutatedPaths.add(s.oldPath);
        mutatedPaths.add(s.newPath);
        applied.push(`${s.oldPath} → ${s.newPath}`);
      } catch (e) {
        toastError(`Couldn’t rename ${s.oldPath} to ${s.newPath}`, e);
        return stopped();
      }
      continue;
    }

    // s.kind === 'edit'
    const filePath = s.path;
    const fileEdits = s.edits;
    const stepErr = checkStepTabFresh(filePath, s.version);
    if (stepErr) return stopped(stepErr);
    const editedLines = new Set(fileEdits.map((e) => e.start_line));
    const tab = host.tabs.find((t) => t.path === filePath);
    if (tab) {
      if (!isEditableIdeTab(tab)) return stopped();
      const current = bufPerf.getBuffer(host, filePath);
      const next = applyTextEditsToString(current, fileEdits);
      // One change over the span the edits cover: one undo step, folds and marks elsewhere kept.
      const spans = fileEdits.map((e) => textEditToOffsets(current, e));
      let from = Infinity;
      let to = -Infinity;
      for (let j = 0; j < spans.length; j++) {
        if (spans[j].from < from) from = spans[j].from;
        if (spans[j].to > to) to = spans[j].to;
      }
      if (!Number.isFinite(from) || !Number.isFinite(to)) continue;
      bufPerf.pushHistorySnapshot(host, filePath, current, `Before ${title}`);
      if (!(await host.applyAgentEdit(filePath, next.slice(from, next.length - (current.length - to)), { from, to })) || host.target !== owner) return stopped();
      liveContent.set(filePath, next);
      mutatedPaths.add(filePath);
      touchedFinalPaths.add(filePath);
      applied.push(filePath);
      host.problems = host.problems.filter((d) => !(host.resolvePath(d.path) === filePath && editedLines.has(d.line)));
      continue;
    }

    try {
      const { target } = ideFileTargetOf(host, filePath);
      const existedBefore = liveExists.get(filePath) === true;
      const rawPrev = liveRawDisk.get(filePath);
      const prevLf = liveContent.get(filePath) ?? normalizeEditorLf(rawPrev ?? '');
      if (existedBefore && rawPrev !== null && rawPrev !== undefined && !snapshotted.has(filePath) && prefs.localHistoryEnabled && host.target.kind === 'local') {
        snapshotted.add(filePath);
        void api.post('/ide/history/snapshot', { target, path: filePath, content: rawPrev, label: `Before ${title}` }).catch(() => {});
      }
      const nextLf = applyTextEditsToString(prevLf, fileEdits);
      const nextDisk = rawPrev !== null && rawPrev !== undefined
        ? serializeTabDiskContent({ eol: detectTextEol(rawPrev), diskEols: diskEolsOf(rawPrev), savedContent: prevLf }, nextLf)
        : nextLf;
      const resp = await api.put<{ sha256?: string } | undefined>('/ide/fs/file', {
        target,
        path: filePath,
        content: nextDisk,
        expected_sha256: liveSha.get(filePath) ?? EMPTY_FILE_SHA256,
        create_dirs: !existedBefore,
        local_history_enabled: prefs.localHistoryEnabled,
        local_history_retention_days: prefs.localHistoryRetentionDays,
      });
      if (host.target !== owner) return false;
      liveContent.set(filePath, nextLf);
      liveRawDisk.set(filePath, nextDisk);
      liveExists.set(filePath, true);
      const nextSha = resp?.sha256 ?? (await sha256HexOfText(nextDisk)) ?? liveSha.get(filePath) ?? EMPTY_FILE_SHA256;
      liveSha.set(filePath, nextSha);
      mutatedPaths.add(filePath);
      touchedFinalPaths.add(filePath);
      applied.push(filePath);
      host.problems = host.problems.filter((d) => !(host.resolvePath(d.path) === filePath && editedLines.has(d.line)));
    } catch (e) {
      toastError(`Couldn’t apply the change to ${filePath}`, e);
      return stopped();
    }
  }

  const receipt = await buildAndRecordRefactorReceipt({
    title,
    target: owner,
    touchedFinalPaths,
    originOf,
    snapshots,
    liveContent,
    liveRawDisk,
    liveSha,
    overwroteDestByPath,
  });

  if (hadResourceOp && host.loadTree) void host.loadTree().catch(() => {});
  // Editing another open tab switches to it; come back to where the action started.
  if (currentOrigin && host.activePath !== currentOrigin && host.tabs.some((t) => t.path === currentOrigin)) {
    await host.openFile(currentOrigin, { preview: false });
  }
  const needsUnifiedUndo = receipt !== null && (
    receipt.entries.length > 1 || receipt.entries.some((e) => !e.wasOpenTab || e.kind !== 'modified')
  );
  if (needsUnifiedUndo && receipt && typeof toasts.push === 'function') {
    toasts.push('info', title, `Updated ${plural(receipt.entries.length, 'file')}.`, 10000, {
      action: {
        label: 'Undo…',
        run: () => { void runUndoRefactor(host, bufPerf, receipt); },
      },
    });
  } else {
    toasts.info(title);
  }
  return true;
}

/**
 * Validate, preview, and apply an ordered LSP `ParsedLspWorkspaceEdit` (`create`,
 * `edit` with revision check, `rename`). Any unsupported operation, existing
 * destination without `overwrite: true`, or stale revision rejects the entire
 * apply before touching any file. Cancellation writes zero bytes.
 */
export async function runApplyWorkspaceEdit(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  plan: ParsedLspWorkspaceEdit,
  title = 'Applied quick fix',
  closedSource?: { path: string; content: string },
): Promise<boolean> {
  if (plan.error || plan.unsupported.length > 0) {
    toasts.error(`Couldn’t apply “${title}”`, plan.error ?? 'Language server returned an unsupported edit operation.');
    return false;
  }
  if (plan.operations.length === 0) return false;

  const owner = host.target;
  const ops = normalizePlanOps(host, plan.operations);
  const paths = uniquePathsOf(ops);
  const snapshots = new Map<string, PathSnapshot>();

  try {
    const tabByPath = new Map(host.tabs.map((t) => [t.path, t] as const));
    const list = await Promise.all(paths.map(async (path): Promise<PathSnapshot> => {
      const tab = tabByPath.get(path);
      if (tab?.loading) await host.openFile(path, { background: true });
      const disk = tab ? null : await readIdeDiskFile(host, path);
      if (owner !== host.target || (tab && (!host.tabs.includes(tab) || !isEditableIdeTab(tab))) ||
          (disk && (disk.truncated || disk.read_only || disk.binary || !disk.sha256))) {
        throw new Error('Open the affected files and check that they can be edited.');
      }
      const before = tab ? bufPerf.flush(host, path) : normalizeEditorLf(disk?.content ?? '');
      const lspVersion = host.lspDocumentVersion ? host.lspDocumentVersion(path) : undefined;
      return { path, tab, disk, exists: Boolean(tab || disk !== null), before, lspVersion };
    }));
    for (let i = 0; i < list.length; i++) {
      const snap = list[i];
      if (snap.tab) {
        const curTab = host.tabs.find((t) => t.path === snap.path);
        if (curTab !== snap.tab || !isEditableIdeTab(curTab)) {
          throw new Error('Open the affected files and check that they can be edited.');
        }
        snap.before = bufPerf.flush(host, snap.path);
        snap.lspVersion = host.lspDocumentVersion ? host.lspDocumentVersion(snap.path) : undefined;
      }
      snapshots.set(snap.path, snap);
    }
  } catch (e) {
    if (host.target === owner) toastError('Couldn’t preview the change', e);
    return false;
  }

  if (host.target !== owner) return false;
  if (closedSource) {
    const cs = snapshots.get(host.resolvePath(closedSource.path));
    if (cs && (!cs.disk || cs.before !== closedSource.content)) {
      toasts.info('The file changed. Run the action again.');
      return false;
    }
  }

  const simulated = simulatePlan(ops, snapshots);
  if (simulated.error) {
    toasts.error(`Couldn’t apply “${title}”`, simulated.error);
    return false;
  }
  const { steps } = simulated;

  // Only a single text edit on one already-open tab applies directly without the preview modal.
  if (steps.length === 1 && steps[0].kind === 'edit' && snapshots.get(steps[0].path)?.tab) {
    return applyStepsNow(host, bufPerf, steps, snapshots, title, owner, true);
  }

  const preview = buildPreview(host, steps, snapshots);
  ideEditPreview.current?.decide(false);
  const decision = new Promise<boolean>((resolve) => {
    ideEditPreview.current = { title, ...preview, decide: resolve };
  });
  const dialog = ideEditPreview.current;
  const apply = await decision;
  if (ideEditPreview.current !== dialog) return false;
  ideEditPreview.current = null;
  if (!apply || host.target !== owner) return false;
  return applyStepsNow(host, bufPerf, steps, snapshots, title, owner, false);
}

/**
 * Apply quick-fix or code-action edits: one open file directly, anything else
 * (several files, a closed or new file) after the preview modal. `false` when
 * nothing applied (cancelled, or the edits could not be written).
 */
export async function runApplyQuickFixEdits(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  edits: IdeTextEdit[],
  title = 'Applied quick fix',
  closedSource?: { path: string; content: string },
): Promise<boolean> {
  if (!edits || edits.length === 0) return false;
  return runApplyWorkspaceEdit(host, bufPerf, workspaceEditFromTextEdits(edits), title, closedSource);
}

/** Run a server code action chosen in ⌥⏎ or Refactor ▸. */
export async function runLspAction(host: IdeServerEditHost, bufPerf: IdeBufferPerfController, action: PooledLspAction, stillCurrent?: () => boolean): Promise<boolean> {
  try {
    // A command's edit comes back through `workspace/applyEdit` (the IDE's sink applies it here too).
    if (action.execute) { await action.execute(); return true; }
    const owner = host.target;
    if (action.workspaceEdit) {
      const plan = await action.workspaceEdit();
      if (host.target !== owner || (stillCurrent && !stillCurrent())) return false;
      if (plan.error || plan.unsupported.length > 0) {
        return await runApplyWorkspaceEdit(host, bufPerf, plan, action.title);
      }
      if (plan.operations.length === 0) {
        toasts.info(`“${action.title}” has nothing to change here`);
        return false;
      }
      return await runApplyWorkspaceEdit(host, bufPerf, plan, action.title);
    }
    const edits = (await action.edits?.()) ?? [];
    if (host.target !== owner || (stillCurrent && !stillCurrent())) return false;
    if (edits.length === 0) { toasts.info(`“${action.title}” has nothing to change here`); return false; }
    return await runApplyQuickFixEdits(host, bufPerf, edits, action.title);
  } catch (e) {
    toastError(`Couldn’t run “${action.title}”`, e);
    return false;
  }
}
