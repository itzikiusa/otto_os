// A save/format request belongs to a specific tab, even when the command omits
// its path and a formatter, ESLint, or an earlier write keeps it waiting.
import { idePreferences } from '../../../lib/idePreferences.svelte';
import type { IdeTextEdit } from '../../../lib/api/types';
import type { IdeLspSearchHost } from '../shell/ideLspAndSearchHelpers';
import { performSaveFile, type IdeBufferPerfController } from '../store/ideBufferPerf';
import { loadLspMod } from '../store/ideLazyModules';

interface IdeSavePrepHost extends IdeLspSearchHost {
  readonly formatOnSave: boolean;
  applyQuickFixEdits(edits: IdeTextEdit[], title?: string): Promise<boolean>;
  formatActiveFile(path?: string): Promise<void>;
  syncWorkspacePort(): void;
}

function requestedTab(host: IdeLspSearchHost, path?: string) {
  const key = path ? host.resolvePath(path) : host.activePath;
  return host.tabs.find((t) => t.path === key);
}

export function queueFormat(host: IdeLspSearchHost, perf: IdeBufferPerfController, path?: string, organizeImports = false): Promise<void> {
  const tab = requestedTab(host, path);
  if (!tab) return Promise.resolve();
  return perf.enqueuePathOp(tab.path, async () => {
    const lsp = await loadLspMod();
    if (host.tabs.includes(tab)) await lsp.runFormatActiveFile(host, perf, { path: tab.path, organizeImports });
  });
}

export async function saveEditorFile(
  host: IdeSavePrepHost, perf: IdeBufferPerfController, path: string | undefined, forceOverwrite: boolean, opts: { silent?: boolean },
): Promise<boolean> {
  const tab = requestedTab(host, path);
  if (!tab) return false;
  if (host.target.kind === 'ssh' && host.target.connection_id) {
    const recMod = await import('../store/ideRemoteRecoveryState.svelte').catch(() => null);
    const guard = recMod?.ideRemoteRecovery.isRemoteWriteBlocked(host.target.connection_id, tab.path);
    if (guard?.blocked) {
      if (!opts.silent) {
        const toastMod = await import('../../../lib/toast.svelte').catch(() => null);
        toastMod?.toasts.error('Remote save blocked', guard.reason ?? 'Verify SSH host identity before overwriting.');
        recMod?.ideRemoteRecovery.openModalForPlan(tab.path);
      }
      return false;
    }
  }
  if (!opts.silent && tab.path === host.activePath && !tab.loading && !tab.readOnly && !tab.error && !tab.crashRecovery) {
    const active = () => host.activePath === tab.path && host.tabs.includes(tab);
    if (idePreferences.current.eslintFixOnSave) {
      const { eslintFixAllEdits } = await import('../../../lib/components/cm-ide-eslint');
      if (active()) {
        const before = perf.getBuffer(host, tab.path);
        const edits = await eslintFixAllEdits(tab.path);
        if (edits?.length && active() && perf.getBuffer(host, tab.path) === before) {
          await host.applyQuickFixEdits(edits, 'Fixed ESLint problems');
        }
      }
    }
    if (host.formatOnSave && active()) await host.formatActiveFile(tab.path);
  }
  if (!host.tabs.includes(tab)) return false;
  const ok = await performSaveFile(host, perf, tab.path, forceOverwrite, opts);
  host.syncWorkspacePort();
  return ok;
}
