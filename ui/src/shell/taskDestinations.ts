import { api } from '../lib/api/client';
import type { ApiRequest, Repo, Session } from '../lib/api/types';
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
import { taskTargets } from '../lib/taskTargets.svelte';
import {
  cleanTaskLink, taskId, taskRoute, withinTaskRoot,
  type TaskLink, type TaskScope,
} from '../lib/workspaceTasks';

const features = {
  git: 'git', api: 'api_client', product: 'product', ide: 'agents',
  agents: 'agents', threads: 'agents', ci: 'ci', database: 'database',
} as const;

export function allowed(kind: TaskLink['kind']): boolean {
  return builtinEnabled(kind) && auth.can(features[kind], 'view') && (!lightMode.active || lightRouteAllowed(kind));
}
export function sameScope(scope: TaskScope): boolean {
  return scope.user === auth.me?.id && scope.workspace === ws.current?.id;
}

function sessionLink(workspace: string, session: Session | null): TaskLink | null {
  if (!session || session.workspace_id !== workspace || session.kind !== 'agent' || !listedSession(session) || !visibleOnThisDevice(session)) return null;
  const kind = sessionRoute(session, session.id, ws.sessionById).startsWith('threads/') ? 'threads' : 'agents';
  return { kind, id: session.id, label: session.title || session.provider || 'Session' };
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
  const tab = parts[2] ?? git.subTabFor(r.id);
  if (tab === 'prs') {
    // Git consumes a deep link after revealing the PR tab, so the route
    // alone can no longer tell the PR list from a specific review.
    const { prWorkspace } = await import('../modules/git/prWorkspaceStore.svelte');
    const n = prWorkspace.tabs(r.id).active;
    if (n) return { kind: 'git', repo: r.id, path: r.path, tab: 'pr', ref: String(n), label: r.name + ' · PR #' + n };
  }
  if (tab !== 'graph' && tab !== 'pr' && tab !== 'prs' && tab !== 'review') return null;
  const ref = tab === 'graph' ? parts.slice(3).join('/') || git.statusById[r.id]?.branch || '' : parts[3] ?? '';
  const label = r.name + ' · ' + (tab === 'graph' ? ref || 'History' : tab === 'pr' ? 'PR #' + ref : tab === 'prs' ? 'Pull requests' : 'Review');
  return { kind: 'git', repo: r.id, path: r.path, tab, ref, label };
}

export async function currentLinks(scope: TaskScope): Promise<TaskLink[]> {
  const parts = router.parts;
  const [raw, id] = parts;
  const mod = raw?.split('?')[0];
  const w = scope.workspace;
  if (!sameScope(scope)) return [];
  let links: (TaskLink | null)[] = [];
  if (mod === 'ide' && (!parts[1] || parts[1] === 'task') && allowed('ide')) {
    links = taskTargets.ide?.(w) ?? [];
  } else if (mod === 'ci' && allowed('ci')) {
    links = [taskTargets.ci?.(w) ?? null];
  } else if (mod === 'database' && allowed('database')) {
    const { currentQuery } = await import('./taskDatabase');
    links = [currentQuery(w)];
  } else if ((mod === 'agents' || mod === 'threads' || !mod) && allowed(mod === 'threads' ? 'threads' : 'agents')) {
    const active = id ?? (mod === 'threads' ? null : ws.activeSessionId);
    const first = sessionLink(w, ws.getSession(active));
    if (first && first.kind === (mod || 'agents')) {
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
      const s = await api.get<Session>(`/sessions/${encodeURIComponent(link.id)}`);
      return s.id === link.id && sessionLink(w, s)?.kind === link.kind;
    }
    case 'product': {
      const stories = await api.get<ProductStory[]>(`/workspaces/${encodeURIComponent(w)}/product/stories`);
      return stories.some(s => s.id === link.id && s.workspace_id === w);
    }
    case 'api': return !!await request(w, link.id);
    case 'git': {
      const repos = await api.get<Repo[]>(`/workspaces/${encodeURIComponent(w)}/repos`);
      return repos.some(r => r.id === link.repo && r.workspace_id === w && r.path === link.path);
    }
    case 'ci': {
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

export async function openTaskLink(scope: TaskScope, link: TaskLink, siblings: readonly TaskLink[], current: () => boolean): Promise<boolean> {
  const opened = await navigate(scope, link, siblings, current);
  if (opened && link.uid && sameScope(scope) && siblings.some(s => s.uid === link.uid)) {
    rememberWork({ kind: 'task', uid: link.uid }, scope.workspace);
  }
  return opened;
}

async function navigate(scope: TaskScope, link: TaskLink, siblings: readonly TaskLink[], current: () => boolean): Promise<boolean> {
  const valid = () => current() && sameScope(scope) && allowed(link.kind);
  if (!valid()) return false;
  if (link.kind === 'database') {
    const { openQuery } = await import('./taskDatabase');
    return valid() && openQuery(scope.workspace, link, valid);
  }
  if (!await available(scope, link) || !valid()) return false;

  const path = taskRoute(link);
  if (link.kind === 'ide' && window.location.hash === '#/' + path) {
    // The same task URL may still be in the address bar after moving to a
    // different editor tab. Reapply the anchor without pushing a duplicate.
    router.replace(path);
    return true;
  }
  const jenkins = link.kind === 'ci' ? await import('../lib/jenkins/jenkinsOpen.svelte') : null;
  if (!valid() || !await router.goChecked(path) || !valid()) return false;
  if (link.kind === 'ci') {
    jenkins?.jenkinsOpen.select({ controller: link.controller, job: link.job, number: link.number });
  }
  if (link.kind === 'agents') {
    ws.addTaskTabs(siblings.flatMap(s => s.kind === 'agents' && s.id !== link.id ? [s.id] : []));
  }
  return true;
}
