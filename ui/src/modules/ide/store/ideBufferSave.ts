// Serialize writes by path and share save and conflict notifications with the buffer controller.
import { api, ApiError } from '../../../lib/api/client';
import { removeIdeUndoDraft } from '../../../lib/components/cm-ide-drafts';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { confirmer } from '../../../lib/confirm.svelte';
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import type { IdeBufferHost, IdeBufferPerfController } from './ideBufferPerf';
import {
  detectTextEol, diskEolsOf, normalizeEditorLf, serializeTabDiskContent, sha256HexOfText,
  type IdeFileReadResp, type IdeOpenTab,
} from './ideTypes';

type FileSavedListener = (path: string, content: string) => void;
const fileSavedListeners = new Set<FileSavedListener>();

/** Subscribe to completed disk/collab saves so LSP `didSave` and post-save hooks fire reliably. */
export function subscribeIdeFileSaved(fn: FileSavedListener): () => void {
  fileSavedListeners.add(fn);
  return () => fileSavedListeners.delete(fn);
}

const diskConflictListeners = new Set<(path: string) => void>();
/** An autosave found the disk copy changed (409): the editor's "changed on disk" banner
 *  takes it from there (re-reads, offers Compare / Reload / Keep mine) instead of a toast. */
export function subscribeIdeDiskConflict(fn: (path: string) => void): () => void {
  diskConflictListeners.add(fn);
  return () => diskConflictListeners.delete(fn);
}

export function notifySaved(path: string, content: string): void {
  for (const fn of fileSavedListeners) fn(path, content);
}

export function performSaveFile(
  host: IdeBufferHost,
  perf: IdeBufferPerfController,
  path?: string,
  forceOverwrite = false,
  opts: { silent?: boolean } = {},
): Promise<boolean> {
  const key = (path ? host.resolvePath(path) : host.activePath) ?? '';
  const tab = host.tabs.find((t) => t.path === key);
  return tab ? perf.enqueuePathOp(key, () => saveFileNow(host, perf, tab, forceOverwrite, opts)) : Promise.resolve(false);
}

async function saveFileNow(
  host: IdeBufferHost,
  perf: IdeBufferPerfController,
  tab: IdeOpenTab,
  forceOverwrite: boolean,
  opts: { silent?: boolean; mergeAttempt?: number },
): Promise<boolean> {
  const targetPath = tab.path;
  if (!host.tabs.includes(tab)) return false;
  if (tab.deferred) await host.openFile(targetPath, { background: true });
  await perf.reads.get(targetPath);
  if (!host.tabs.includes(tab) || tab.loading || tab.error) return false;
  if (tab.crashRecovery && perf.getBuffer(host, targetPath) === tab.savedContent) return false;
  const rawFlushed = perf.flush(host, targetPath);
  const contentToSave = normalizeEditorLf(rawFlushed);
  if (tab.readOnly || tab.truncated || !host.canEditCollab) return false;
  if (host.collabIsGuest) {
    const ok = await host.sendCollabEdit(targetPath, contentToSave, true);
    if (!ok || !host.tabs.includes(tab)) return false;
    tab.savedContent = contentToSave; tab.dirty = perf.getBuffer(host, targetPath) !== contentToSave;
    perf.conflictedPaths.delete(targetPath);
    if (tab.dirty) { perf.flush(host, targetPath); perf.scheduleAutoSave(host, targetPath); }
    else if (!tab.crashRecovery) removeIdeUndoDraft(tab.historyKey ?? targetPath);
    notifySaved(targetPath, contentToSave);
    if (!opts.silent) toasts.success('Saved to shared session', tab.name);
    return true;
  }
  try {
    const prefs = readIdePreferences();
    const folders = host.targetPayload.project_folders ?? [];
    const inProject = folders.some((r) => targetPath === r || targetPath.startsWith(`${r}/`));
    const parentDir = targetPath.lastIndexOf('/') > 0 ? targetPath.slice(0, targetPath.lastIndexOf('/')) : host.target.root;
    const saveTarget = !inProject && host.target.kind === 'local'
      ? { ...host.targetPayload, additional_roots: [...(host.targetPayload.additional_roots ?? []), parentDir] }
      : host.targetPayload;
    const diskContent = serializeTabDiskContent(tab, contentToSave);
    const expected_sha256 = forceOverwrite ? undefined : await expectedDiskSha(tab);
    if (!host.tabs.includes(tab)) return false;
    if (host.target.kind === 'ssh' && host.target.connection_id) {
      const hostGuard = host.isRemoteWriteBlocked?.(targetPath);
      const guard = hostGuard?.blocked ? hostGuard : (await import('./ideRemoteRecoveryState.svelte').catch(() => null))?.ideRemoteRecovery.isRemoteWriteBlocked(host.target.connection_id, targetPath);
      if (guard?.blocked) { if (!opts.silent) toasts.error('Remote save blocked', guard.reason ?? 'Verify SSH host identity before overwriting.'); return false; }
    }
    const writeStartMs = host.target.kind === 'ssh' && typeof performance !== 'undefined' ? performance.now() : 0;
    const resp = await api.put<{ path: string; size: number; sha256: string }>('/ide/fs/file', {
      target: saveTarget, path: targetPath, content: diskContent, expected_sha256,
      local_history_enabled: prefs.localHistoryEnabled, local_history_retention_days: prefs.localHistoryRetentionDays,
    });
    if (writeStartMs > 0 && typeof performance !== 'undefined') {
      const elapsedMs = Math.max(0, performance.now() - writeStartMs);
      void import('../editor/ideEditingInsightsState.svelte').then((m) => m.ideEditingInsights.recordRemoteFsSample('write', elapsedMs, targetPath)).catch(() => {});
    }
    if (!host.tabs.includes(tab)) return false;
    tab.savedContent = contentToSave; tab.sha256 = resp.sha256; tab.diskEols = diskEolsOf(diskContent);
    tab.savedEol = tab.eol ?? detectTextEol(diskContent); tab.savedDiskEols = tab.diskEols ? [...tab.diskEols] : undefined;
    perf.conflictedPaths.delete(targetPath); perf.conflictDetails.delete(targetPath);
    const latest = perf.getBuffer(host, targetPath);
    tab.dirty = latest !== tab.savedContent;
    if (tab.dirty) { perf.flush(host, targetPath); perf.scheduleAutoSave(host, targetPath); } else if (!tab.crashRecovery) removeIdeUndoDraft(tab.historyKey ?? targetPath);
    notifySaved(targetPath, contentToSave); void host.loadGutter(targetPath, latest); void host.loadSymbols(targetPath, latest);
    return true;
  } catch (e) {
    if (!host.tabs.includes(tab)) return false;
    if (e instanceof ApiError && e.status === 409) {
      perf.conflictedPaths.add(targetPath);
      const conflictMod = await import('./ideConflictMerge').catch(() => null);
      if (conflictMod) return conflictMod.resolveSaveConflict409({ host, perf, tab, targetPath, opts, api, confirmer, toasts, loadErrorText, normalizeEditorLf, detectTextEol, diskEolsOf, diskConflictListeners, retrySave: (force, nextOpts) => saveFileNow(host, perf, tab, force, nextOpts) });
      if (opts.silent) { if (diskConflictListeners.size) for (const fn of diskConflictListeners) fn(targetPath); else toasts.error(`Conflict on disk for ${tab.name}`, 'Save manually to overwrite or reload from disk.'); return false; }
      let conflictMsg = `“${tab.name}” changed on disk since you opened it.`;
      while (true) {
        const choice = await confirmer.choose(conflictMsg, { title: 'File conflict on disk', options: [{ label: 'Compare with disk', value: 'compare', kind: 'normal' }, { label: 'Reload from disk', value: 'reload', kind: 'normal' }, { label: 'Overwrite disk', value: 'overwrite', kind: 'danger' }] });
        if (!host.tabs.includes(tab)) return false;
        if (choice.value === 'overwrite') return saveFileNow(host, perf, tab, true, {});
        if (choice.value === 'reload') { await host.openFile(targetPath, { reload: true }); return false; }
        if (choice.value === 'compare' && typeof window !== 'undefined') {
          try { const disk = await api.get<IdeFileReadResp>(`/ide/fs/file?${host.targetQuery({ path: targetPath })}`); window.dispatchEvent(new CustomEvent('otto:ide-open-compare', { detail: { mode: 'clipboard', path: targetPath, clipboardText: normalizeEditorLf(disk.content), leftLabel: 'On disk', baseText: tab.savedContent, baseLabel: 'Last shared revision (base)' } })); return false; }
          catch (compareErr) { conflictMsg = `Couldn’t read “${tab.name}” (${loadErrorText(compareErr)}). Retry Compare, Reload, or Overwrite.`; continue; }
        }
        return false;
      }
    }
    if (host.target.kind === 'ssh' && host.target.connection_id) {
      await import('./ideRemoteRecoveryState.svelte').then((m) => m.ideRemoteRecovery.notePossibleSshError(host as never, e, e instanceof ApiError ? e.status : null)).catch(() => {});
    }
    if (!opts.silent) toastError(`Couldn’t save ${tab.name}`, e);
    return false;
  }
}

/** The precondition for overwriting an existing file: the sha the tab was read with, or
 *  (a tab whose sha a collab save cleared) the hash of what the tab believes is on disk.
 *  Without one the daemon writes unconditionally, so this only gives up where WebCrypto
 *  is missing. */
export async function expectedDiskSha(tab: IdeOpenTab): Promise<string | undefined> {
  if (tab.sha256) return tab.sha256;
  return sha256HexOfText(serializeTabDiskContent(tab, tab.savedContent));
}
