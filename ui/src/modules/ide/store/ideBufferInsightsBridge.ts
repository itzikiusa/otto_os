// Lazy buffer-level bridges for symlink disclosure (OT-16.17), semantic fold
// capture & remapping across external reloads (OT-16.22), and remote FS / symbol
// latency instrumentation (OT-16.24). Dynamically imported by `ideBufferPerf.ts`
// so `ideBufferPerf.ts` stays compact and `loadSource` harnesses stay unaffected.

import {
  captureSemanticFolds,
  remapFoldsAfterExternalSave,
} from '../editor/ideSelectionsAndFolds';
import {
  inspectSymlinkTarget,
  resolveOutsideProjectSymlinkDecision,
} from '../history/ideHistoryRecoveryAndSymlinks';
import type { IdeOpenTab } from './ideTypes';

export function recordRemoteFsLatency(op: 'read' | 'write', startMs: number, path: string): void {
  if (startMs <= 0 || typeof performance === 'undefined') return;
  const elapsed = Math.max(0, performance.now() - startMs);
  void import('../editor/ideEditingInsightsState.svelte').then(m => m.ideEditingInsights.recordRemoteFsSample(op, elapsed, path)).catch(() => {});
}

export function recordAnalysisLatency(
  op: 'diagnostics' | 'completion' | 'hover' | 'indexing' | 'semantic_tokens',
  startMs: number,
  path: string,
): void {
  if (startMs <= 0 || typeof performance === 'undefined') return;
  const elapsed = Math.max(0, performance.now() - startMs);
  void import('../editor/ideEditingInsightsState.svelte').then(m => m.ideEditingInsights.recordAnalysisSample(op, elapsed, path)).catch(() => {});
}

export function evaluateOpenedSymlink(opts: {
  projectRoot: string;
  additionalWorkspaceRoots?: readonly string[];
  requestedPath: string;
  returnedPath: string;
  baseReadOnly: boolean;
  previousDisclosure?: IdeOpenTab['symlinkDisclosure'];
}): { readOnly: boolean; disclosure: IdeOpenTab['symlinkDisclosure'] } {
  if (!opts.projectRoot || !opts.returnedPath.trim()) return { readOnly: true, disclosure: null };
  if (opts.returnedPath === opts.requestedPath) {
    return { readOnly: opts.baseReadOnly, disclosure: null };
  }
  const info = inspectSymlinkTarget({
    projectRoot: opts.projectRoot,
    additionalWorkspaceRoots: opts.additionalWorkspaceRoots,
    requestedPath: opts.requestedPath,
    resolvedTargetPath: opts.returnedPath,
    isSymlink: true,
  });
  if (!info.resolvedTargetPath) return { readOnly: true, disclosure: null };
  if (!info.escapesProjectRoot) return { readOnly: opts.baseReadOnly, disclosure: null };
  const allowed = opts.previousDisclosure?.allowedByUser &&
    opts.previousDisclosure.linkPath === info.requestedPath &&
    opts.previousDisclosure.resolvedTargetPath === info.resolvedTargetPath;
  const decision = resolveOutsideProjectSymlinkDecision(info, allowed ? 'confirm_edit_external' : 'cancel_keep_readonly');
  const readOnly = opts.baseReadOnly || decision.readOnly;
  return {
    readOnly,
    disclosure: {
      linkPath: info.requestedPath,
      resolvedTargetPath: info.resolvedTargetPath,
      escapesProject: true,
      baseReadOnly: opts.baseReadOnly,
      hopCount: info.chainHops.length - 1,
      readOnly,
      allowedByUser: !readOnly,
      warning: info.bannerDetail,
    },
  };
}

export function applySymlinkDisclosureChoice(
  projectRoot: string,
  tab: IdeOpenTab,
  action: 'allow_edit' | 'keep_read_only',
): void {
  const disc = tab.symlinkDisclosure;
  if (!disc) return;
  const next = evaluateOpenedSymlink({
    projectRoot,
    requestedPath: disc.linkPath,
    returnedPath: disc.resolvedTargetPath,
    baseReadOnly: disc.baseReadOnly || Boolean(tab.truncated || tab.binary),
    previousDisclosure: { ...disc, allowedByUser: action === 'allow_edit' },
  });
  tab.readOnly = next.readOnly;
  tab.symlinkDisclosure = next.disclosure;
}

export async function queryMountedFoldLines(
  path: string,
): Promise<Array<{ startLine: number; endLine: number }>> {
  if (typeof window === 'undefined') return [];
  const folds: Array<{ startLine: number; endLine: number }> = [];
  const pending: Promise<void>[] = [];
  window.dispatchEvent(new CustomEvent('otto:ide-query-folds', { detail: { path, folds, pending } }));
  if (pending.length > 0) await Promise.allSettled(pending);
  return folds;
}

export function restoreSemanticFoldsAfterReload(
  path: string,
  oldContent: string,
  newContent: string,
  foldedRanges: Array<{ startLine: number; endLine: number }>,
): void {
  if (foldedRanges.length === 0 || typeof window === 'undefined') return;
  const anchors = captureSemanticFolds(oldContent, foldedRanges);
  if (anchors.length === 0) return;
  const plan = remapFoldsAfterExternalSave(anchors, newContent);
  if (plan.preservedFolds.length === 0) return;
  window.dispatchEvent(
    new CustomEvent('otto:ide-restore-folds', {
      detail: {
        path,
        ranges: plan.preservedFolds.map((r) => ({ startLine: r.startLine, endLine: r.endLine })),
      },
    }),
  );
}
