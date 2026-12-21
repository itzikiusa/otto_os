import { api } from '../lib/api/client';
import type { ApiRequest, Connection, Repo, RuntimeSession, Session } from '../lib/api/types';
import type { ProductStory } from '../lib/api/types/product';
import { fetchNamedIdeProjectsFromServer, normalizeProjectPath } from '../lib/ideProjectsModel';
import { lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';
import { builtinEnabled } from '../lib/sidebar';
import { router } from '../lib/router.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { git } from '../lib/stores/git.svelte';
import { sessionRoute } from '../lib/stores/sessionBuckets';
import { listedSession } from '../lib/paletteSessions';
import { rememberWork } from '../lib/rememberWork';
import { visibleOnThisDevice, ws } from '../lib/stores/workspace.svelte';
import { rememberActive, remoteIdentity } from '../lib/workspaceTasksActions';
import { taskTargets, type EditorCaptureReport } from '../lib/taskTargets.svelte';
import {
  cleanTaskLink, readTasks, taskId, taskRoute, withinTaskRoot,
  type TaskLink, type TaskScope,
} from '../lib/workspaceTasks';

const features = {
  git: 'git', api: 'api_client', product: 'product', ide: 'agents',
  agents: 'agents', threads: 'agents', ci: 'ci', database: 'database',
} as const;

export function allowed(kind: TaskLink['kind']): boolean {
  return builtinEnabled(kind) && auth.can(features[kind], 'view') && (!lightMode.active || lightRouteAllowed(kind));
}
export function canOpenConnectionLink(): boolean {
  return builtinEnabled('connections') && auth.can('connections', 'view') && (!lightMode.active || lightRouteAllowed('connections'));
}
export async function openOwningConnection(
  scope: TaskScope,
  owner: { id: string; name?: string } | null | undefined,
  current: () => boolean,
): Promise<boolean> {
  const valid = () => current() && sameScope(scope) && canOpenConnectionLink();
  if (!owner || !taskId(owner.id) || !valid()) return false;
  let rows: Connection[];
  try {
    rows = await api.get<Connection[]>(`/workspaces/${encodeURIComponent(scope.workspace)}/connections`);
  } catch {
    return false;
  }
  if (!valid()) return false;
  const match = Array.isArray(rows)
    ? rows.find((c) => c.id === owner.id && (!c.workspace_id || c.workspace_id === scope.workspace))
    : undefined;
  if (!match) return false;
  const label = (match.name || owner.name || match.id).trim();
  const { readHistory, rememberVisit } = await import('../lib/recentHistory');
  if (!valid()) return false;
  if (!rememberVisit(scope, { kind: 'connection', id: match.id, label })) return false;
  const visit = readHistory(scope).entries.find((e) => e.visit.kind === 'connection' && e.visit.id === match.id);
  if (!visit) return false;
  // ConnectionsPage resolves `connections/recent/<uid>` in this user+workspace scope,
  // rechecks visibility in connectionList.rows, and selects that connection without auto-connecting.
  return await router.goChecked(`connections/recent/${encodeURIComponent(visit.id)}`) && valid();
}
export function currentIdeCaptureReport(scope: TaskScope): EditorCaptureReport | null {
  const parts = router.parts;
  const mod = parts[0]?.split('?')[0];
  if (!sameScope(scope) || mod !== 'ide' || (parts[1] && parts[1] !== 'task') || !allowed('ide')) return null;
  const report = taskTargets.ideCaptureReport?.(scope.workspace);
  if (!report) return null;
  return {
    included: report.included
      .map(cleanTaskLink)
      .filter((l): l is Extract<TaskLink, { kind: 'ide' }> => !!l && l.kind === 'ide' && allowed('ide')),
    excluded: report.excluded,
    owningConnection: report.owningConnection,
  };
}
export function sameScope(scope: TaskScope): boolean {
  return scope.user === auth.me?.id && scope.workspace === ws.current?.id;
}

function sessionLink(workspace: string, session: Session | null): TaskLink | null {
  if (!session || session.workspace_id !== workspace || session.kind !== 'agent' || !listedSession(session) || !visibleOnThisDevice(session)) return null;
  const kind = sessionRoute(session, session.id, ws.sessionById).startsWith('threads/') ? 'threads' : 'agents';
  return { kind, id: session.id, label: session.title || session.provider || 'Session' };
}

// Structured threads have their own session API and daemon-backed draft.
// Capture only the owning session. Opening the thread leaves draft recovery
// and revision conflict handling with the existing composer.
async function runtimeLink(workspace: string, row: RuntimeSession | null): Promise<TaskLink | null> {
  if (!row || row.workspace_id !== workspace || row.status === 'closed') return null;
  const { asThreadSession, isEngineThread } = await import('../modules/threads/runtime/runtimeThreads.svelte');
  if (isEngineThread(row.meta)) return null;
  const mapped = asThreadSession(row);
  const session = { ...mapped, meta: { ...mapped.meta, client_id: row.meta?.client_id } };
  return sessionLink(workspace, session)?.kind === 'threads'
    ? { kind: 'threads', runtime: true, id: row.id, label: row.title || 'Thread' } : null;
}

async function request(workspace: string, id: string): Promise<ApiRequest | null> {
  // The API client lists all accessible workspaces. Verify the origin using
  // the bounded, masked response before handing the ID back to the editor.
  const saved = await api.get<ApiRequest>(`/workspaces/${encodeURIComponent(workspace)}/api-client/requests/${encodeURIComponent(id)}?shape=agent`);
  return saved.id === id && saved.workspace_id === workspace ? saved : null;
}

// A Git tab can belong to a different workspace even when its name matches.
// Require the canonical repo ID and workspace at capture and recheck on open.
async function gitLink(workspace: string, parts: readonly string[]): Promise<TaskLink | null> {
  const id = parts[1] ?? git.activeRepoId;
  const r = git.allRepos.find(r => r.id === id && r.workspace_id === workspace);
  if (!r) return null;
  const remote = await remoteIdentity(r.remote_url);
  const tab = parts[2] ?? git.subTabFor(r.id);
  if (tab === 'prs') {
    // Git consumes a deep link after revealing the PR tab, so the route
    // alone can no longer tell the PR list from a specific review.
    const { prWorkspace } = await import('../modules/git/prWorkspaceStore.svelte');
    const n = prWorkspace.tabs(r.id).active;
    if (n) return { kind: 'git', repo: r.id, path: r.path, remote, tab: 'pr', ref: String(n), label: r.name + ' · PR #' + n };
  }
  if (tab !== 'graph' && tab !== 'pr' && tab !== 'prs' && tab !== 'review') return null;
  const ref = tab === 'graph' ? parts.slice(3).join('/') || git.statusById[r.id]?.branch || '' : parts[3] ?? '';
  const label = r.name + ' · ' + (tab === 'graph' ? ref || 'History' : tab === 'pr' ? 'PR #' + ref : tab === 'prs' ? 'Pull requests' : 'Review');
  return { kind: 'git', repo: r.id, path: r.path, remote, tab, ref, label };
}

export async function currentLinks(scope: TaskScope): Promise<TaskLink[]> {
  const parts = router.parts;
  const [raw, id] = parts;
  const mod = raw?.split('?')[0];
  const w = scope.workspace;
  if (!sameScope(scope)) return [];
  let links: (TaskLink | null)[] = [];
  if (mod === 'ide' && (!parts[1] || parts[1] === 'task') && allowed('ide')) {
    const { markFiles } = await import('./taskResume');
    links = await markFiles(taskTargets.ide?.(w) ?? []);
  } else if (mod === 'ci' && allowed('ci')) {
    links = [taskTargets.ci?.(w) ?? taskTargets.github?.(w) ?? null];
  } else if (mod === 'database' && allowed('database')) {
    const { queryWithPlan } = await import('./taskDatabase');
    links = [await queryWithPlan(w)];
  } else if (mod === 'threads' && allowed('threads')) {
    const [{ threads }, { runtimeThreads }] = await Promise.all([
      import('../modules/threads/threadsStore.svelte'), import('../modules/threads/runtime/runtimeThreads.svelte'),
    ]);
    const active = id ?? (threads.newDraftMode ? null : threads.focusedSessionId);
    if (active) {
      const ids = [...new Set([active, ...threads.paneIds])];
      const panes = await Promise.all(ids.map(k => sessionLink(w, ws.getSession(k)) ?? runtimeLink(w, runtimeThreads.get(k))));
      if (panes[0]?.kind === 'threads') links = panes.filter(l => l?.kind === 'threads');
    }
  } else if ((mod === 'agents' || !mod) && allowed('agents')) {
    const active = id ?? ws.activeSessionId;
    const first = sessionLink(w, ws.getSession(active));
    if (first?.kind === 'agents') {
      links = [first, ...ws.openTabs.filter(k => k !== active).map(k => sessionLink(w, ws.getSession(k)))];
    }
  } else if (mod === 'git' && allowed('git')) {
    links = [await gitLink(w, parts)];
  } else if (mod === 'product' && taskId(id) && allowed('product')) {
    const { product } = await import('../lib/stores/product.svelte');
    const story = product.detail?.story;
    if (story?.id === id && story.workspace_id === w) {
      links = [{ kind: 'product', id, label: [story.source_kind === 'jira' && story.source_key, story.title].filter(Boolean).join(' · ') }];
    }
  } else if (mod === 'api' && !id && allowed('api')) {
    const { apiClient } = await import('../lib/stores/apiClient.svelte');
    const d = apiClient.draft;
    if (d.requestId) {
      const saved = await request(w, d.requestId);
      if (saved) links = [{ kind: 'api', id: saved.id, label: saved.name || 'Saved request' }];
    } else if (apiClient.tabSet.wid === w && d.tabId && apiClient.isDirty(d)) {
      links = [{ kind: 'api', id: d.tabId, draft: true, label: 'Private API draft' }];
    }
  } else if (mod === 'api' && taskId(id) && id !== 'automation' && allowed('api')) {
    const saved = await request(w, id);
    if (saved) links = [{ kind: 'api', id, label: saved.name || 'Saved request' }];
  }
  if (!sameScope(scope) || router.parts !== parts) return [];
  return links.map(cleanTaskLink).filter((l): l is TaskLink => !!l && allowed(l.kind));
}

async function available(scope: TaskScope, link: Exclude<TaskLink, { kind: 'database' }>): Promise<boolean> {
  const w = scope.workspace;
  switch (link.kind) {
    case 'threads': case 'agents': {
      if (link.kind === 'threads' && link.runtime) {
        const row = await api.get<RuntimeSession>('/runtime-sessions/' + encodeURIComponent(link.id));
        return row.id === link.id && !!await runtimeLink(w, row);
      }
      const s = await api.get<Session>(`/sessions/${encodeURIComponent(link.id)}`);
      return s.id === link.id && sessionLink(w, s)?.kind === link.kind;
    }
    case 'product': {
      const stories = await api.get<ProductStory[]>(`/workspaces/${encodeURIComponent(w)}/product/stories`);
      return stories.some(s => s.id === link.id && s.workspace_id === w);
    }
    case 'api': {
      if (!link.draft) return !!await request(w, link.id);
      const { apiClient } = await import('../lib/stores/apiClient.svelte');
      if (apiClient.wsId() !== w) return false;
      await apiClient.ensureLoaded();
      return apiClient.tabSet.wid === w && apiClient.tabs.some(t => t.tabId === link.id);
    }
    case 'git': {
      const repos = await api.get<Repo[]>(`/workspaces/${encodeURIComponent(w)}/repos`);
      const repo = repos.find(r => r.id === link.repo && r.workspace_id === w && r.path === link.path);
      return !!repo && (!link.remote || await remoteIdentity(repo.remote_url) === link.remote);
    }
    case 'ci': {
      if (link.github) return (await import('./taskGithub')).githubAvailable(link);
      const { jenkinsApi } = await import('../lib/api/jenkins');
      const ctrl = await jenkinsApi.getController(link.controller);
      return ctrl.id === link.controller && (!ctrl.workspace_id || ctrl.workspace_id === w);
    }
    case 'ide': {
      if (!link.project) return withinTaskRoot(link.file, link.root);
      const projects = await fetchNamedIdeProjectsFromServer({ force: true });
      return !!projects?.some(p => p.id === link.project && p.primaryRoot === normalizeProjectPath(link.root)
        && p.folders.some(f => withinTaskRoot(link.file, f)));
    }
  }
}

export async function openTaskLink(scope: TaskScope, link: TaskLink, siblings: readonly TaskLink[], current: () => boolean, only = false, together = false): Promise<boolean> {
  if (!current() || !sameScope(scope) || !allowed(link.kind)) return false;
  const task = link.uid ? readTasks(scope)?.tasks.find(t => t.links.some(l => l.uid === link.uid)) : undefined;
  if (task?.details?.targets?.length) {
    const { allowResume } = await import('./taskResume');
    if (!await allowResume(scope, task, () => current() && sameScope(scope))) return false;
  }
  const opened = await navigate(scope, link, siblings, current, only, together);
  if (opened && link.uid && sameScope(scope) && siblings.some(s => s.uid === link.uid)) {
    if (task) rememberActive(scope, task, link.uid);
    rememberWork({ kind: 'task', uid: link.uid }, scope.workspace);
  }
  return opened;
}

async function navigate(scope: TaskScope, link: TaskLink, siblings: readonly TaskLink[], current: () => boolean, only: boolean, together: boolean): Promise<boolean> {
  const valid = () => current() && sameScope(scope) && allowed(link.kind);
  if (!valid()) return false;
  if (link.kind === 'database') {
    const { openQuery } = await import('./taskDatabase');
    return valid() && openQuery(scope.workspace, link, valid);
  }
  if (!await available(scope, link) || !valid()) return false;

  if (only && link.kind === 'ide') return (await import('./taskResume')).openOneFile(link, valid);
  if (link.kind === 'threads' && !only && together) {
    const { threads } = await import('../modules/threads/threadsStore.svelte');
    const { runtimeThreads } = await import('../modules/threads/runtime/runtimeThreads.svelte');
    const { toasts } = await import('../lib/toast.svelte');
    const previous = threads.paneIds;
    const focus = threads.focusedSessionId;
    const others = siblings.filter(l => l.kind === 'threads' && l.id !== link.id).slice(0, 3);
    if (!valid()) return false;
    // Validate every companion before changing any panes. Keep the prior
    // layout for Undo only while the user, workspace and new layout match.
    for (const l of others) if (l.kind !== 'threads' || !await available(scope, l) || !valid()) return false;
    const ids = [link.id, ...others.flatMap(l => l.kind === 'threads' ? [l.id] : [])];
    const wasHere = async (id: string) =>
      (sessionLink(scope.workspace, ws.getSession(id)) ?? await runtimeLink(scope.workspace, runtimeThreads.get(id)))?.kind === 'threads';
    if (threads.paneIds !== previous || !await router.goChecked(taskRoute(link)) || !valid()) return false;
    threads.openGroup(ids);
    if (previous.length && previous.some(id => !ids.includes(id))) {
      toasts.push('info', 'Other thread panes parked', 'Threads keep running.', 12000, {
        action: { label: 'Restore panes', run: async () => {
          const unchanged = () => sameScope(scope) && allowed('threads') && router.module === 'threads' &&
            threads.focusedSessionId === link.id && JSON.stringify(threads.paneIds) === JSON.stringify(ids);
          if (!unchanged() || !(await Promise.all(previous.map(wasHere))).every(Boolean) || !unchanged()) {
            toasts.info('Panes unchanged', 'Check the active workspace, threads and layout.');
            return;
          }
          threads.openGroup(previous);
          if (focus && previous.includes(focus) && focus !== previous[0]) threads.focusPane(focus);
        } },
      });
    }
    return true;
  }
  const path = taskRoute(link);
  if (link.kind === 'ide' && window.location.hash === '#/' + path) {
    // The same task URL may still be in the address bar after moving to a
    // different editor tab. Reapply the anchor without pushing a duplicate.
    router.replace(path);
    return true;
  }
  const github = link.kind === 'ci' && link.github ? await import('./taskGithub') : null;
  const jenkins = link.kind === 'ci' && !link.github ? await import('../lib/jenkins/jenkinsOpen.svelte') : null;
  if (!valid() || !await router.goChecked(path) || !valid()) return false;
  if (link.kind === 'ci') {
    github?.openGithub(link);
    jenkins?.jenkinsOpen.select({ controller: link.controller, job: link.job, number: link.number });
  }
  if (link.kind === 'api' && link.draft) {
    const { apiClient } = await import('../lib/stores/apiClient.svelte');
    const index = apiClient.tabs.findIndex(t => t.tabId === link.id);
    if (!valid() || apiClient.tabSet.wid !== scope.workspace || index < 0) return false;
    apiClient.switchTab(index);
    apiClient.showRequestView();
  }
  if (link.kind === 'agents' && !only) {
    ws.addTaskTabs(siblings.flatMap(s => s.kind === 'agents' && s.id !== link.id ? [s.id] : []));
  }
  return true;
}

// A detached inspector has its own router. Resolve only known, passive
// destinations in this workspace. Never copy a raw hash or a query string.
export async function inspectorLink(scope: TaskScope): Promise<TaskLink | null> {
  const { sidePane } = await import('../lib/stores/sidePane.svelte');
  const route = sidePane.route;
  if (!sameScope(scope) || !route) return null;
  const [mod, id, uid] = route.split('/');
  if (!taskId(id)) return null;
  let link: TaskLink | null = null;
  if (mod === 'agents' || mod === 'threads') {
    const session = sessionLink(scope.workspace, ws.getSession(id));
    if (session?.kind === mod) link = session;
    else if (mod === 'threads' && allowed('threads')) {
      const row = await api.get<RuntimeSession>('/runtime-sessions/' + encodeURIComponent(id));
      if (row.id === id) link = await runtimeLink(scope.workspace, row);
    }
  }
  if (mod === 'ide' && id === 'task' && uid) {
    link = readTasks(scope)?.tasks.flatMap(t => t.links).find(l => l.kind === 'ide' && l.uid === uid) ?? null;
  }
  if (mod === 'api' && allowed('api')) {
    const saved = await request(scope.workspace, id);
    if (saved) link = { kind: 'api', id, label: saved.name || 'Saved request' };
  }
  if (mod === 'product' && allowed('product')) {
    const stories = await api.get<ProductStory[]>('/workspaces/' + encodeURIComponent(scope.workspace) + '/product/stories');
    const story = stories.find(s => s.workspace_id === scope.workspace && s.id === id);
    if (story) link = { kind: 'product', id, label: story.title };
  }
  return link && allowed(link.kind) && sameScope(scope) && route === sidePane.route ? cleanTaskLink(link) : null;
}

export async function showInspector(scope: TaskScope, link: TaskLink, current: () => boolean, detached = false) {
  const { sidePane } = await import('../lib/stores/sidePane.svelte');
  if (link.kind === 'database' || link.kind === 'ci' || link.kind === 'git' || link.kind === 'api' && link.draft) return false;
  const valid = () => current() && sameScope(scope) && allowed(link.kind) && sidePane.supported &&
    sidePane.primaryKey !== link.kind && (!sidePane.route || sidePane.route === taskRoute(link));
  if (!valid() || !await available(scope, link) || !valid()) return false;
  if (!sidePane.route) sidePane.open(taskRoute(link), { focus: false });
  else sidePane.focusPane();
  if (detached && current() && sidePane.route === taskRoute(link)) {
    const { detachWhenReady } = await import('./taskInspector.svelte');
    if (valid()) detachWhenReady(scope, taskRoute(link));
  }
  return sidePane.route === taskRoute(link);
}
