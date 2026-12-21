import { getIdeViewPosition } from '../../../lib/components/cm-editor-view-position';
import { router } from '../../../lib/router.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import {
  taskTargets,
  type EditorCaptureReport,
  type EditorExcludedTab,
  type EditorSnapshot,
} from '../../../lib/taskTargets.svelte';
import { toasts } from '../../../lib/toast.svelte';
import type { EditorLink } from '../../../lib/workspaceTasks';
import { withinTaskRoot } from '../../../lib/taskPaths';
import type { ide as store } from '../ideStore.svelte';

export interface TaskCaptureTabLike {
  path: string;
  name: string;
  content?: string;
  external?: boolean;
  error?: string | null;
  deferred?: boolean;
  loading?: boolean;
  cursor?: { line: number; col: number } | null;
  pendingCursor?: { line: number; col: number } | null;
  /** Optional per-tab remote metadata when inspecting mixed local + remote inventories. */
  targetKind?: 'local' | 'ssh';
  connectionId?: string | null;
  connectionName?: string | null;
}

export interface TaskCaptureIdeLike {
  target: {
    kind: 'local' | 'ssh';
    workspace_id?: string | null;
    root: string;
    connection_id?: string | null;
    connection_name?: string | null;
  };
  collabRoom: unknown;
  collabIsGuest: boolean;
  focusedPath: string | null;
  activeProject: { id: string } | null;
  projectRoots: readonly { path: string }[];
  tabs: readonly TaskCaptureTabLike[];
  cursorInfo: { line: number; col: number };
}

/** Convert a 0-based character offset into 1-based `{ line, col }` coordinates. */
export function offsetToLineCol(text: string, offset: number): { line: number; col: number } {
  const clamped = Math.max(0, Math.min(text.length, Math.trunc(offset || 0)));
  let line = 1;
  let lastNl = -1;
  for (let i = 0; i < clamped; i++) {
    if (text.charCodeAt(i) === 10) {
      line += 1;
      lastNl = i;
    }
  }
  return { line, col: clamped - lastNl };
}

function normalizePos(pos: { line: number; col: number } | null | undefined): { line: number; col: number } | null {
  if (!pos || !Number.isFinite(pos.line) || pos.line < 1) return null;
  const line = Math.max(1, Math.trunc(pos.line));
  const col = Number.isFinite(pos.col) && pos.col >= 1 ? Math.trunc(pos.col) : 1;
  return { line, col };
}

/** Resolve the exact 1-based `(line, col)` for either the focused tab or any background tab. */
export function resolveTabTaskCursor(
  tab: TaskCaptureTabLike,
  isFocused: boolean,
  cursorInfo: { line: number; col: number },
  getViewPos?: (filePath: string) => { head: number } | null,
): { line: number; col: number } {
  if (isFocused) {
    const live = normalizePos(cursorInfo);
    if (live && (live.line > 1 || live.col > 1 || !tab.cursor)) return live;
  }
  const tracked = normalizePos(tab.cursor);
  if (tracked) return tracked;
  const pending = normalizePos(tab.pendingCursor);
  if (pending) return pending;
  if (!tab.deferred && !tab.loading && typeof tab.content === 'string' && tab.content.length > 0 && getViewPos) {
    const viewPos = getViewPos(tab.path);
    if (viewPos && viewPos.head > 0) return offsetToLineCol(tab.content, viewPos.head);
  }
  return { line: 1, col: 1 };
}

function isRemoteTab(tab: TaskCaptureTabLike, targetKind: 'local' | 'ssh'): boolean {
  return targetKind === 'ssh' || tab.targetKind === 'ssh' || /^ssh:\/\//i.test(tab.path) || Boolean(tab.connectionId);
}

/**
 * Preview which open IDE tabs qualify for a Workspace task and explain every omission.
 * Never copies file contents or reinterprets an SSH path as a local file, and exposes
 * the owning SSH connection when remote tabs were excluded so the UI can link back.
 */
export function buildEditorCaptureReport(
  ide: TaskCaptureIdeLike,
  workspace: string,
  getViewPos?: (root: string, filePath: string) => { head: number } | null,
): EditorCaptureReport {
  const target = ide.target;
  const excluded: EditorExcludedTab[] = [];
  let owningConnection: EditorCaptureReport['owningConnection'] = null;

  const noteRemoteConnection = (id: string | null | undefined, name: string | null | undefined, root: string) => {
    if (!owningConnection && id) {
      owningConnection = { id, name: (name || id).trim(), root };
    }
  };

  // Remote SSH target: never reinterpret SSH paths as local files, explain every omitted tab.
  if (target.kind === 'ssh') {
    const connName = (target.connection_name || target.connection_id || 'SSH host').trim();
    noteRemoteConnection(target.connection_id, connName, target.root);
    if (ide.tabs.length > 0) {
      for (const t of ide.tabs) {
        excluded.push({
          file: t.path,
          label: t.name,
          reason: 'remote-ssh',
          explanation: `Remote SSH file on ${connName} — SSH paths aren’t saved as local task files.`,
          targetKind: 'ssh',
          connectionId: target.connection_id ?? null,
          connectionName: connName,
        });
      }
    } else if (target.root) {
      excluded.push({
        file: target.root,
        label: connName,
        reason: 'remote-ssh',
        explanation: `Remote SSH folder on ${connName} — SSH paths aren’t saved as local task files.`,
        targetKind: 'ssh',
        connectionId: target.connection_id ?? null,
        connectionName: connName,
      });
    }
    return { included: [], excluded, owningConnection };
  }

  // Shared editor rooms belong to the live room rather than a device-local task link.
  if (ide.collabRoom || ide.collabIsGuest) {
    for (const t of ide.tabs) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'collab-room',
        explanation: 'Shared editor room — files belong to the active room and aren’t saved to local tasks.',
        targetKind: 'local',
      });
    }
    return { included: [], excluded, owningConnection: null };
  }

  // Different workspace target: keep tasks workspace-scoped and explain why tabs were omitted.
  if (target.workspace_id && target.workspace_id !== workspace) {
    for (const t of ide.tabs) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'workspace-mismatch',
        explanation: 'Open in a different workspace — switch the IDE to this workspace’s folder to link it.',
        targetKind: 'local',
      });
    }
    return { included: [], excluded, owningConnection: null };
  }

  const project = ide.activeProject?.id ?? null;
  const roots = project ? ide.projectRoots.map((r) => r.path) : [target.root];
  const eligibleTabs: TaskCaptureTabLike[] = [];

  for (const t of ide.tabs) {
    if (isRemoteTab(t, target.kind)) {
      const connId = t.connectionId ?? target.connection_id ?? null;
      const connName = (t.connectionName || connId || 'SSH host').trim();
      noteRemoteConnection(connId, connName, target.root);
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'remote-ssh',
        explanation: `Remote SSH file on ${connName} — SSH paths aren’t saved as local task files.`,
        targetKind: 'ssh',
        connectionId: connId,
        connectionName: connName,
      });
      continue;
    }
    if (t.path.startsWith('untitled:')) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'unsaved',
        explanation: 'Unsaved scratch buffer — save the file to disk before linking it to a task.',
        targetKind: 'local',
      });
      continue;
    }
    if (/^(?:jdt|jar):/i.test(t.path)) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'virtual',
        explanation: 'Read-only library/archive entry — virtual paths aren’t saved as task files.',
        targetKind: 'local',
      });
      continue;
    }
    if (t.error) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'unavailable',
        explanation: `Couldn’t load this file (${t.error}) — reload the tab before linking.`,
        targetKind: 'local',
      });
      continue;
    }
    if (t.external || !roots.some((root) => withinTaskRoot(t.path, root))) {
      excluded.push({
        file: t.path,
        label: t.name,
        reason: 'outside-root',
        explanation: 'Outside the active project folders — only files under the workspace or project root qualify.',
        targetKind: 'local',
      });
      continue;
    }
    eligibleTabs.push(t);
  }

  if (eligibleTabs.length === 0) {
    return { included: [], excluded, owningConnection };
  }

  const focusedPath = ide.focusedPath;
  const first = eligibleTabs.find((t) => t.path === focusedPath) ?? eligibleTabs[0];
  const ordered = [first, ...eligibleTabs.filter((t) => t !== first)];
  const readPos = getViewPos ? (filePath: string) => getViewPos(target.root, filePath) : undefined;

  const included: EditorLink[] = ordered.map((t) => {
    const pos = resolveTabTaskCursor(t, t.path === focusedPath, ide.cursorInfo, readPos);
    return {
      kind: 'ide',
      project,
      root: target.root,
      file: t.path,
      label: t.name,
      line: pos.line,
      col: pos.col,
    };
  });

  return { included, excluded, owningConnection };
}

// An SSH path has no local meaning. A shared editor also belongs to its room.
// Leave both out of saved local links and surface explicit omission explanations.
export function installTaskFileReader(ide: typeof store) {
  const captureReport = (workspace: string): EditorCaptureReport =>
    buildEditorCaptureReport(ide, workspace, (root, filePath) => getIdeViewPosition(root, filePath));
  const capture = (workspace: string): EditorLink[] => captureReport(workspace).included;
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
        if (!valid() || !capture(workspace).some((f) => f.file === target.file && f.project === target.project && f.root === target.root)) return;
        return ide.openFile(target.file, line ? { line, col: 1 } : {});
      },
    };
  };
  taskTargets.ide = capture;
  taskTargets.ideCaptureReport = captureReport;
  taskTargets.editorSearch = search;
  return () => {
    if (taskTargets.ide === capture) delete taskTargets.ide;
    if (taskTargets.ideCaptureReport === captureReport) delete taskTargets.ideCaptureReport;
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
