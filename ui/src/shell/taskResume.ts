import { api } from '../lib/api/client';
import type { Connection, IdeFileReadResp, TestConnectionResp } from '../lib/api/types';
import { auth } from '../lib/stores/auth.svelte';
import { ws } from '../lib/stores/workspace.svelte';
import { confirmer } from '../lib/confirm.svelte';
import { router } from '../lib/router.svelte';
import { builtinEnabled } from '../lib/sidebar';
import { cursorMark, fingerprint, resolveLine, targetChanges, type Target, type RemoteFile, type Tool } from '../lib/workspaceTasksDetails';
import { withinTaskRoot, type EditorLink, type TaskScope, type WorkspaceTask } from '../lib/workspaceTasks';

export const toolNames = { database: 'SQL', brokers: 'Kafka', kubernetes: 'Kubernetes', api: 'API' };
export function describeTarget(t?: Target) {
  return t ? [t.name, t.environment !== t.name && t.environment, t.namespace].filter(Boolean).join(' · ') : 'No matching selection';
}

// Import a tool only when a person asks to bind it or has already bound it.
// Read live selectors without connecting, choosing an environment or loading a profile.
export async function targetFor(scope: TaskScope, tool: Tool): Promise<Target | null> {
  const visible = () => scope.user === auth.me?.id && ws.current?.id === scope.workspace && builtinEnabled(tool)
    && auth.can(tool === 'api' ? 'api_client' : tool === 'brokers' ? 'connections' : tool, 'view');
  if (!visible()) return null;
  const belongs = (id?: string | null) => !id || id === scope.workspace;
  if (tool === 'api') {
    const { apiClient } = await import('../lib/stores/apiClient.svelte');
    const c = apiClient.activeEnv;
    return c && visible() && c.workspace_id === scope.workspace ? { tool, id: c.id, name: c.name, environment: c.name } : null;
  }
  if (tool === 'database') {
    const { database } = await import('../lib/stores/database.svelte');
    const c = database.selectedConn;
    return c && visible() && !database.activePane && belongs(c.workspace_id) ? { tool, id: c.id, name: c.name, environment: c.environment } : null;
  }
  if (tool === 'brokers') {
    const { brokers } = await import('../lib/stores/brokers.svelte');
    const c = brokers.selected;
    return c && visible() && belongs(c.workspace_id) ? { tool, id: c.id, name: c.name, environment: c.environment } : null;
  }
  const { k8s } = await import('../lib/stores/k8s.svelte');
  const c = k8s.cluster;
  return c && visible() ? { tool, id: c.id, name: c.name, environment: c.environment, namespace: k8s.namespace || undefined } : null;
}
export async function compareTargets(scope: TaskScope, expected: Target[]) {
  const actual = await Promise.all(expected.map(t => targetFor(scope, t.tool)));
  return targetChanges(expected, actual.filter((x): x is Target => !!x));
}
export async function allowResume(scope: TaskScope, task: WorkspaceTask, current: () => boolean) {
  const expected = task.details?.targets;
  if (!expected?.length) return true;
  const changes = await compareTargets(scope, expected);
  if (!current()) return false;
  if (!changes.length) return true;
  if (confirmer.open) return false;
  const message = changes.map(({ expected, actual }) =>
    toolNames[expected.tool] + ' · ' + describeTarget(expected) + ' → ' + describeTarget(actual)).join('\n');
  const ok = await confirmer.ask(message + '\n\nOpen only the selected destination using current selections? No targets will change. SQL requires its original connection.',
    { title: 'Task targets changed', confirmLabel: 'Keep current targets', cancelLabel: 'Go back' });
  return ok && current() && JSON.stringify(changes) === JSON.stringify(await compareTargets(scope, expected)) && current();
}

export async function markFiles(files: EditorLink[]) {
  if (!files.length || !globalThis.crypto?.subtle) return files;
  const { ide } = await import('../modules/ide/ideStore.svelte');
  const result: EditorLink[] = [];
  for (const f of files) {
    const tab = ide.tabs.find(t => t.path === f.file);
    if (!tab?.sha256 || tab.deferred || tab.loading || tab.truncated || tab.error || ide.target.kind !== 'local' || ide.target.root !== f.root) {
      result.push(f);
      continue;
    }
    const digest = tab.sha256;
    const context = await cursorMark(ide.getBuffer(f.file), f.line);
    result.push({ ...f, mark: { digest, context } });
  }
  return result;
}

export async function inspectFile(f: EditorLink) {
  if (!f.mark || !withinTaskRoot(f.file, f.root)) return null;
  const query = new URLSearchParams({ kind: 'local', root: f.root, path: f.file });
  const read = await api.get<IdeFileReadResp>('/ide/fs/file?' + query);
  if (read.binary || read.truncated) return null;
  return { changed: read.sha256 !== f.mark.digest, line: await resolveLine(read.content.replace(/\r\n/g, '\n'), f.line, f.mark.context) };
}

// Single-file restore bypasses the normal task URL, whose intentional
// behaviour is to restore all project siblings. Respect IDE leave guards.
export async function openOneFile(f: EditorLink, valid: () => boolean) {
  const { ide } = await import('../modules/ide/ideStore.svelte');
  if (!valid() || ide.collabRoom || ide.collabIsGuest || !await router.goChecked('ide') || !valid()) return false;
  if (f.project && ide.activeProjectId !== f.project) await ide.activateProject(f.project);
  else if (!f.project && (ide.target.root !== f.root || ide.target.kind !== 'local') &&
    !await ide.setLocalTarget(f.root, null, { skipAutoOpen: true })) return false;
  const matches = () => valid() && ide.target.root === f.root && ide.target.kind === 'local' &&
    (!f.project || ide.activeProjectId === f.project) && !ide.collabRoom && !ide.collabIsGuest &&
    ide.projectRoots.some(r => withinTaskRoot(f.file, r.path));
  if (!matches()) return false;
  await ide.openFile(f.file, { line: f.line, col: f.col, preview: false });
  if (!matches() || !ide.tabs.some(t => t.path === f.file && !t.error)) return false;
  if (f.mark && globalThis.crypto?.subtle) {
    const line = await resolveLine(ide.getBuffer(f.file), f.line, f.mark.context);
    if (line !== f.line && matches()) await ide.openFile(f.file, { line, col: f.col, preview: false });
  }
  return matches();
}

export async function currentRemote(scope: TaskScope): Promise<Omit<RemoteFile, 'fingerprint'> | null> {
  const { ide } = await import('../modules/ide/ideStore.svelte');
  const { root, connection_id, kind, workspace_id } = ide.target;
  const path = ide.focusedPath;
  if (scope.user !== auth.me?.id || ws.current?.id !== scope.workspace || !auth.can('agents', 'view') ||
    kind !== 'ssh' || !connection_id || workspace_id && workspace_id !== scope.workspace ||
    ide.collabRoom || ide.collabIsGuest || !path || !withinTaskRoot(path, root)) return null;
  return { connection: connection_id, root, path, line: ide.cursorInfo.line };
}

// Only the explicit, root-authorized SSH identity check can supply a host
// fingerprint. Never accept a pasted value or downgrade a failed check.
export async function verifyRemote(scope: TaskScope, target: Omit<RemoteFile, 'fingerprint'>, current: () => boolean, expected?: string) {
  const { ide } = await import('../modules/ide/ideStore.svelte');
  const matches = () => current() && auth.isRoot && scope.user === auth.me?.id && ws.current?.id === scope.workspace &&
    !ide.collabRoom && !ide.collabIsGuest && ide.target.kind === 'ssh' && ide.target.connection_id === target.connection &&
    ide.target.root === target.root && (!ide.target.workspace_id || ide.target.workspace_id === scope.workspace) &&
    withinTaskRoot(target.path, target.root) && (expected !== undefined || ide.focusedPath === target.path);
  if (!matches()) return false;
  const rows = await api.get<Connection[]>('/workspaces/' + encodeURIComponent(scope.workspace) + '/connections');
  const conn = rows.find(c => c.id === target.connection && c.kind === 'ssh' && (!c.workspace_id || c.workspace_id === scope.workspace));
  if (!conn || !conn.params.host || !matches()) return false;
  const ok = await confirmer.ask('Check ' + conn.name + ' (' + String(conn.params.host) +
    ') with an SSH handshake. Jump hosts may require authentication. No destination credentials are offered. ' +
    (expected ? 'Open ' + target.path + ' only if the host key still matches.' : 'Save the verified fingerprint with ' + target.path + '.'),
    { title: 'Verify SSH host?', confirmLabel: expected ? 'Verify and open' : 'Verify and attach' });
  if (!ok || !matches()) return false;
  const result = await api.post<TestConnectionResp>('/connections/unsaved/test?inspect=ssh_identity', {
    workspace_id: scope.workspace, kind: 'ssh', params: conn.params,
  });
  const proof = result.inspection;
  if (!matches() || !result.ok || proof?.identity !== 'Passed' || !fingerprint(proof.observed)) return false;
  if (expected === undefined) return proof.observed;
  if (proof.observed !== expected || !await router.goChecked('ide') || !matches()) return false;
  await ide.openFile(target.path, { line: target.line, col: 1, preview: false });
  return matches() && ide.tabs.some(t => t.path === target.path && !t.error);
}

// The workspace store holds PTY sessions, while structured rows use their
// own cache. Never turn an unknown or evicted row into an idle verdict.
export async function agentWarning(scope: TaskScope, task: WorkspaceTask) {
  if (!auth.can('agents', 'view')) return '';
  const runtime = task.links.some(l => l.kind === 'threads' && l.runtime)
    ? await import('../modules/threads/runtime/runtimeThreads.svelte').catch(() => null) : null;
  let running = 0, unknown = 0;
  for (const link of task.links) {
    if (link.kind !== 'agents' && link.kind !== 'threads') continue;
    if (link.kind === 'threads' && link.runtime) {
      const row = runtime?.runtimeThreads.get(link.id);
      if (!row || row.workspace_id !== scope.workspace) unknown++;
      else if (row.background_tasks?.length || ['working', 'starting', 'awaiting_permission'].includes(row.status)) running++;
    } else {
      const session = ws.getSession(link.id);
      if (!session || session.workspace_id !== scope.workspace) unknown++;
      else if (session.live || session.status === 'running' || session.status === 'working') running++;
    }
  }
  return (running ? running + (running === 1 ? ' linked agent will keep running. ' : ' linked agents will keep running. ') : '') +
    (unknown ? 'Activity is unknown for ' + unknown + ' linked sessions. ' : '');
}
