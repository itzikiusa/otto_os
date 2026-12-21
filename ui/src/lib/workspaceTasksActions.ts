import { safeJsonParse } from './safeJson.ts';
import { lsGet, lsSet, lsRemove } from './storage.ts';
import { attachLinks, linkIdentity, type TaskLink, type TaskScope, type WorkspaceTask } from './workspaceTasks.ts';
import { digest, hashText, issueKeys, validBranch } from './workspaceTasksDetails.ts';

export function issuesOf(task: WorkspaceTask) {
  return issueKeys([task.name, ...task.details?.issues ?? [], ...task.links.flatMap(l => l.kind === 'product' ? [l.label.split(' · ')[0]] : [])].join(' '));
}

export function matchesIssue(task: WorkspaceTask, paste: string) {
  const keys = issueKeys(paste);
  return issuesOf(task).some(k => keys.includes(k));
}

function localKey(scope: TaskScope, id: string, field: string) {
  return 'otto.task-private.' + JSON.stringify([scope.user, scope.workspace, id, field]);
}

export function personalNote(scope: TaskScope, id: string) {
  return lsGet(localKey(scope, id, 'next')) ?? '';
}
export function savePersonalNote(scope: TaskScope, id: string, previous: string, text: string) {
  if (personalNote(scope, id) !== previous) return false;
  const key = localKey(scope, id, 'next');
  if (text) lsSet(key, text); else lsRemove(key);
  return personalNote(scope, id) === text;
}
export function lastActive(scope: TaskScope, task: WorkspaceTask) {
  const id = lsGet(localKey(scope, task.id, 'active'));
  return task.links.find(l => l.uid === id) ?? task.links[0];
}
export function rememberActive(scope: TaskScope, task: WorkspaceTask, uid: string) {
  if (task.links.some(l => l.uid === uid)) lsSet(localKey(scope, task.id, 'active'), uid);
}
export function reminderDue(scope: TaskScope, task: WorkspaceTask, now: number) {
  const when = task.details?.reminder;
  if (!when || task.details?.archived || when > now) return false;
  const key = localKey(scope, task.id, 'reminded');
  if (lsGet(key) === String(when)) return false;
  lsSet(key, String(when));
  return true;
}

export function changedParts(before: WorkspaceTask, after?: WorkspaceTask) {
  if (!after) return ['removed task'];
  const changed = before.name !== after.name ? ['name'] : [];
  if (JSON.stringify(before.links) !== JSON.stringify(after.links)) changed.push('links');
  for (const key of new Set([...Object.keys(before.details ?? {}), ...Object.keys(after.details ?? {})])) {
    const k = key as keyof NonNullable<WorkspaceTask['details']>;
    if (JSON.stringify(before.details?.[k]) !== JSON.stringify(after.details?.[k])) changed.push(key);
  }
  return changed;
}

export function mergedTask(base: WorkspaceTask, source: WorkspaceTask) {
  const known = new Map(base.links.map(l => [linkIdentity(l), l]));
  const conflicts = source.links.filter(l => {
    const match = known.get(linkIdentity(l));
    if (match) return l.kind === 'ide' && match.kind === 'ide' && (l.line !== match.line || l.col !== match.col);
    return base.links.some(x => (x.kind === 'git' && l.kind === 'git' && x.repo === l.repo && x.tab === l.tab)
      || (x.kind === 'database' && l.kind === 'database' && x.id === l.id)
      || (x.kind === l.kind && x.label === l.label));
  });
  const additional = source.links.filter(l => !known.has(linkIdentity(l)));
  const combined = attachLinks(base, additional);
  const keys = [...new Set([...issuesOf(base), ...issuesOf(source)])];
  return { conflicts, additional, merged: { ...combined, details: { ...base.details, issues: keys } } };
}

type Repo = { id: string; path: string; workspace_id: string; name: string; remote_url: string | null };
type GitLink = Extract<TaskLink, { kind: 'git' }>;
export async function remoteIdentity(url: string | null) {
  if (!url || !globalThis.crypto?.subtle) return undefined;
  // Normalize common SSH and HTTPS forms. Never expose a remote URL,
  // credential, host or local checkout path in the shared payload.
  const m = /^(?:(?:https?|ssh|git):\/\/)?(?:[^/@]+@)?([\w.-]+)(?::(\d+)\/|[:/])([\w./-]+?)(?:\.git)?\/?$/.exec(url);
  if (!m || !m[3].includes('/') || m[3].split('/').some(x => !x || x === '..' || x === '.')) return undefined;
  return hashText(m[1].toLowerCase() + (m[2] ? ':' + m[2] : '') + '/' + m[3]);
}

async function indexRemotes(scope: TaskScope, repos: readonly Repo[]) {
  const candidates = repos.filter(r => r.workspace_id === scope.workspace);
  const ids = await Promise.all(candidates.map(r => remoteIdentity(r.remote_url)));
  const index = new Map<string, Repo[]>();
  for (const [i, id] of ids.entries()) {
    if (!id) continue;
    const matches = index.get(id);
    if (matches) matches.push(candidates[i]);
    else index.set(id, [candidates[i]]);
  }
  return index;
}

export async function repoMatches(link: Pick<GitLink, 'remote'>, scope: TaskScope, repos: readonly Repo[]) {
  if (!link.remote) return [];
  return (await indexRemotes(scope, repos)).get(link.remote) ?? [];
}

export function shareable(l: TaskLink): l is GitLink {
  return l.kind === 'git' && !!l.remote && (l.tab === 'pr' || l.tab === 'prs' ||
    l.tab === 'graph' && (!l.ref || validBranch(l.ref)));
}
export function shareLinks(links: readonly TaskLink[]) {
  return JSON.stringify({ format: 'otto.task.references.v1', links: links.filter(shareable).map(({ remote, tab, ref }) => ({ remote, tab, ref })) }, null, 2);
}
export async function importLinks(text: string, scope: TaskScope, repos: readonly Repo[]): Promise<TaskLink[]> {
  const raw = text.length <= 64000 && safeJsonParse<{ format?: string; links?: unknown[] } | null>(text, null);
  if (!raw || raw.format !== 'otto.task.references.v1' || !Array.isArray(raw.links) || !raw.links.length || raw.links.length > 100) return [];
  const links: TaskLink[] = [];
  const index = await indexRemotes(scope, repos);
  for (const value of raw.links) {
    if (!value || typeof value !== 'object') return [];
    const { remote, tab, ref } = value as Record<string, unknown>;
    if (!digest(remote) || typeof ref !== 'string' || !(
      tab === 'prs' && ref === '' || tab === 'pr' && /^[1-9]\d*$/.test(ref) && Number.isSafeInteger(Number(ref)) ||
      tab === 'graph' && (!ref || validBranch(ref)))) return [];
    const matches = index.get(remote) ?? [];
    if (matches.length !== 1) return [];
    const [r] = matches;
    links.push({ kind: 'git', remote, tab, ref, repo: r.id, path: r.path, label: r.name + ' · ' + (tab === 'pr' ? 'PR #' + ref : ref || (tab === 'prs' ? 'Pull requests' : 'History')) });
  }
  return links;
}
