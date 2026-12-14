import { router } from '../../../lib/router.svelte';
import { normalizeProjectPath } from '../../../lib/ideProjectsModel';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { withinTaskRoot, readTasks, type EditorLink, type TaskScope } from '../../../lib/workspaceTasks';
import { readHistory } from '../../../lib/recentHistory';
import type { ide as store } from '../ideStore.svelte';

export function restoreEditorTabs(ide: typeof store, uid: string, scope: TaskScope, reveal: () => void) {
  const task = readTasks(scope)?.tasks.find(t => t.links.some(l => l.uid === uid));
  const primary = task?.links.find(link => link.uid === uid) ?? readHistory(scope).entries.find(e => e.id === uid)?.visit;
  if (primary?.kind !== 'ide') {
    toasts.info('This file link is unavailable', 'Check the current workspace or choose another link in Workspace tasks.');
    router.replace('ide');
    ide.attachDefaultWorkspace();
    return;
  }
  const files = (task?.links ?? []).filter((l): l is EditorLink => l.kind === 'ide' &&
    l.project === primary.project && l.root === primary.root && l.file !== primary.file);
  void openFiles(ide, 'ide/task/' + uid, scope, primary, files).then(ok => { if (ok) reveal(); });
}

async function openFiles(ide: typeof store, path: string, scope: TaskScope, primary: EditorLink, files: EditorLink[]): Promise<boolean> {
  const current = () => auth.me?.id === scope.user && ws.current?.id === scope.workspace &&
    auth.can('agents', 'view') && !ide.collabIsGuest && !ide.collabRoom && window.location.hash === '#/' + path;
  if (!current()) return false;
  const local = () => ide.target.kind === 'local' &&
    normalizeProjectPath(ide.target.root) === normalizeProjectPath(primary.root);
  const matches = () => current() && local() && (!primary.project || ide.activeProjectId === primary.project);
  const belongs = (file: string) => ide.projectRoots.some(r => withinTaskRoot(file, r.path));
  try {
    if (primary.project) {
      if (!ide.namedProjects.some(p => p.id === primary.project &&
        normalizeProjectPath(p.primary_root) === normalizeProjectPath(primary.root))) {
        toasts.info('Project unavailable', 'Open the project and update its task link.');
        return false;
      }
      await ide.activateProject(primary.project);
    } else if (!local() && !await ide.setLocalTarget(primary.root, null, { skipAutoOpen: true })) {
      return false;
    }
    if (!matches() || !belongs(primary.file)) {
      if (current()) toasts.info('File unavailable', 'Check the project folders and save the link again.');
      return false;
    }
    await ide.openFile(primary.file, { line: primary.line, col: primary.col, preview: false });
    // Keep the active file focused. Existing buffers keep their contents and
    // undo history, and background files read from disk only when selected.
    const open = new Set(ide.tabs.map(t => t.path));
    const failedSiblings: string[] = [];
    for (const link of files) {
      if (!matches()) return false;
      if (belongs(link.file) && !open.has(link.file)) {
        try {
          await ide.openFile(link.file, { background: true, defer: true, preview: false });
        } catch {
          failedSiblings.push(link.label);
        }
      }
    }
    if (failedSiblings.length && current()) {
      toasts.info('Some task files couldn’t reopen', failedSiblings.join(', '));
    }
    return matches();
  } catch {
    if (current()) toasts.info('Couldn’t reopen the file', 'Check the project folders, then retry from Workspace tasks.');
    return false;
  }
}
