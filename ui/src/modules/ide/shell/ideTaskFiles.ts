import { router } from '../../../lib/router.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { taskTargets, type EditorSnapshot } from '../../../lib/taskTargets.svelte';
import { toasts } from '../../../lib/toast.svelte';
import type { EditorLink } from '../../../lib/workspaceTasks';
import { withinTaskRoot } from '../../../lib/taskPaths';
import type { ide as store } from '../ideStore.svelte';

// An SSH path has no local meaning. A shared editor also belongs to its room.
// Leave both out until their owners provide a read-only restoration contract.
export function installTaskFileReader(ide: typeof store) {
  const capture = (workspace: string): EditorLink[] => {
    const target = ide.target;
    if (target.kind !== 'local' || ide.collabRoom || ide.collabIsGuest ||
      target.workspace_id && target.workspace_id !== workspace) return [];
    const file = ide.focusedPath;
    const project = ide.activeProject?.id ?? null;
    const roots = project ? ide.projectRoots.map(r => r.path) : [target.root];
    const eligible = ide.tabs.filter(t => !t.external && !t.error && roots.some(root => withinTaskRoot(t.path, root)));
    const first = eligible.find(t => t.path === file);
    if (!first) return [];
    return [first, ...eligible.filter(t => t !== first)].map(t => ({
      kind: 'ide', project, root: target.root, file: t.path, label: t.name,
      line: t === first ? ide.cursorInfo.line : 1,
      col: t === first ? ide.cursorInfo.col : 1,
    }));
  };
  // The global command surfaces can read an existing local outline. They
  // never open a file or start a language service to collect search hits.
  const search = (workspace: string): EditorSnapshot | undefined => {
    const owner = auth.me?.id;
    const valid = () => !!owner && auth.me?.id === owner && ws.currentId === workspace &&
      router.module.split('?')[0] === 'ide' && taskTargets.editorSearch === search && auth.can('agents', 'view');
    if (!valid()) return;
    return {
      files: capture(workspace), symbols: ide.symbolsByPath,
      open: (target, line) => {
        if (!valid() || !capture(workspace).some(f => f.file === target.file && f.project === target.project && f.root === target.root)) return;
        return ide.openFile(target.file, line ? { line, col: 1 } : {});
      },
    };
  };
  taskTargets.ide = capture;
  taskTargets.editorSearch = search;
  return () => {
    if (taskTargets.ide === capture) delete taskTargets.ide;
    if (taskTargets.editorSearch === search) delete taskTargets.editorSearch;
  };
}

// History retains only a random per-link id. Resolve it afresh under the
// current user and workspace on Back/Forward, reload or regular navigation.
export function restoreTaskFiles(ide: typeof store, reveal: () => void) {
  const [mod, route, uid] = router.parts;
  if (mod !== 'ide' || route !== 'task' || !uid) return;
  const user = auth.me?.id, workspace = ws.current?.id;
  if (!user || !workspace) return;
  let canceled = false;
  const active = () => !canceled && window.location.hash === '#/ide/task/' + uid &&
    auth.me?.id === user && ws.current?.id === workspace;
  void import('./restoreEditorTabs').then(({ restoreEditorTabs }) => {
    if (active()) restoreEditorTabs(ide, uid, { user, workspace }, () => { if (active()) reveal(); });
  }, () => {
    if (!active()) return;
    toasts.info('Couldn’t load the saved editor tabs', 'Open Workspace tasks to retry.');
    router.replace('ide');
    ide.attachDefaultWorkspace();
  });
  return () => { canceled = true; };
}
