import type { SecurityFinding } from '../../../lib/api/types';
import type { IdeFileReadResp, IdeOpenTab } from '../store/ideTypes';
import type { IdeOpenFileOpts } from '../store/ideBufferPerf';
import { api } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import { applyRepoMoveMapping, loadRepoMoveMappings } from './reportQualityStore.ts';

type Editor = {
  readonly activeProjectId: string | null;
  readonly projectRoots: readonly { path: string }[];
  readonly tabs: readonly IdeOpenTab[];
  readonly activeTab: IdeOpenTab | null;
  resolvePath(path: string): string;
  openFile(path: string, options: IdeOpenFileOpts): Promise<void>;
};

export type OpenReportFile = (finding: SecurityFinding, signal: AbortSignal, remember: () => void) => Promise<string | undefined>;
export interface ReportView { active: () => boolean; finish: () => void }

// Keep file resolution with the lazy report view. Remember the origin only
// after a successful read so Retry stays at the failed location.
export function reportOpener(editor: Editor, view: ReportView): OpenReportFile {
  return (finding, signal, remember) => openReportFile(editor, finding, signal, view.active, () => {
    remember();
    view.finish();
  });
}


// A report can reference a file which disappeared after it was saved. Check
// before creating a tab, and pass the successful read to the editor once.
// Existing tabs own their buffers, including any edits made after the report.
export async function openReportFile(
  editor: Editor, finding: SecurityFinding, signal: AbortSignal, isReportActive: () => boolean, finish: () => void,
): Promise<string | undefined> {
  const id = editor.activeProjectId;
  // Reports can use /private/var while the same IDE root is /var on macOS,
  // or a repository may have been relocated since the report was saved (OT-18.21).
  // Apply persisted repo move mappings before resolving the editor's spelling.
  const moveMappings = id ? loadRepoMoveMappings(id) : [];
  const relocated = applyRepoMoveMapping(finding.root, moveMappings);
  const root = editor.resolvePath(relocated.replace(/\/+$/, '') || '/');
  const available = () => editor.projectRoots.some(r => (r.path.replace(/\/+$/, '') || '/') === root);
  const current = () => !signal.aborted && isReportActive() && editor.activeProjectId === id;
  if (!current()) return;
  if (!id || !finding.root.startsWith('/') || !available()) return 'This repository is no longer in the project. The original location remains in the report.';
  if (!finding.path || finding.path.startsWith('/') || finding.path.split('/').includes('..')) {
    return 'This report has no relative file location in the selected repository.';
  }
  const path = (root === '/' ? '' : root) + '/' + finding.path;
  const tab = editor.tabs.find(tab => tab.path === path);
  try {
    if (tab?.loading && !tab.deferred) return 'The editor is still loading this file. Retry when it finishes.';
    let prefetched: IdeFileReadResp | undefined;
    if (!tab || tab.deferred || tab.error) {
      const query = new URLSearchParams({ kind: 'local', root, path, include: 'warm_lsp' });
      prefetched = await api.get<IdeFileReadResp>('/ide/fs/file?' + query, signal);
      if (!current()) return;
      if (!available()) return 'The repository changed while opening this file. Check the project and retry.';
    }
    const line = finding.line ?? 1;
    const col = finding.sarif_source?.start_column ?? 1;
    const file = prefetched ?? tab;
    if (!file || file.binary) return 'The current file has no text available for this location.';
    if (finding.line && !positionExists(file.content, line, col)) {
      return 'The reported position is unavailable in the current file. The file may have changed or the editor preview may be incomplete.';
    }
    await editor.openFile(path, { line, col, preview: false, prefetched });
    if (!current()) return;
    const active = editor.activeTab;
    if (!active || active.path !== path || active.loading || active.error) {
      return 'The editor could not open this location. Check the current checkout and retry.';
    }
    finish();
  } catch (error) {
    if (!current()) return;
    if (error && typeof error === 'object' && 'status' in error) {
      if (error.status === 404) return 'The current checkout has no file at this path. It may have moved, been renamed or been deleted.';
      if (error.status === 403) return 'You don’t have permission to open this file. Check access to the project and retry.';
    }
    return loadErrorText(error);
  }
}

// Avoid splitting large files into individual strings for a single jump.
function positionExists(content: string, line: number, column: number) {
  if (!Number.isSafeInteger(line) || !Number.isSafeInteger(column) || line < 1 || column < 1) return false;
  let start = 0;
  for (let n = 1; n < line; n++) {
    const newline = content.indexOf('\n', start);
    if (newline < 0) return false;
    start = newline + 1;
  }
  const end = content.indexOf('\n', start);
  const limit = end < 0 ? content.length : end;
  return start + column - 1 <= (content[limit - 1] === '\r' ? limit - 1 : limit);
}
