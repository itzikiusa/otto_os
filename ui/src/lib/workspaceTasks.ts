// A task is a user-curated list of destinations. Never persist a raw route,
// a store snapshot, a terminal command or a request body. Titles are labels
// for the picker only. Reopening always resolves the typed identity.
import { absolute, validText, withinTaskRoot } from './taskPaths.ts';
import { safeJsonParseResult } from './safeJson.ts';
export { withinTaskRoot } from './taskPaths.ts';
import { cleanDetails, cleanOutline, digest, type FileMark, type PlanMark, type TaskDetails } from './workspaceTasksDetails.ts';
import { newId } from './id.ts';
import { taskStorageKey } from './taskStorageKey.ts';
import { lsGet, lsSet } from './storage.ts';

export type TaskScope = { user: string; workspace: string };
export type EditorLink = {
  kind: 'ide'; project: string | null; root: string; file: string;
  line: number; col: number; label: string; mark?: FileMark;
};
export type BuildLink = { kind: 'ci'; controller: string; job: string; number: number; label: string; github?: { workflow: number; attempt?: number } };
export type QueryLink = {
  kind: 'database'; id: string; connection: string; environment: 'dev' | 'staging' | 'prod'; label: string; plan?: PlanMark; draft?: true;
};
export type TaskLink = { uid?: string } & (
  | { kind: 'agents' | 'product'; id: string; label: string }
  | { kind: 'threads'; id: string; label: string; runtime?: true }
  | { kind: 'api'; id: string; label: string; draft?: true }
  | { kind: 'git'; repo: string; path: string; remote?: string; tab: 'graph' | 'pr' | 'review' | 'prs'; ref: string; label: string }
  | EditorLink | BuildLink | QueryLink
);
export type WorkspaceTask = { id: string; name: string; links: TaskLink[]; details?: TaskDetails };

export { taskStorageKey };

export function taskId(x: unknown): x is string {
  return typeof x === 'string' && /^[a-zA-Z0-9_-]+$/.test(x);
}
function positive(x: unknown): x is number {
  return typeof x === 'number' && Number.isSafeInteger(x) && x > 0;
}

// Rebuild the record from known fields at BOTH boundaries. This also keeps
// transient data out if a caller passes a structurally wider object.
export function cleanTaskLink(x: unknown): TaskLink | null {
  if (!x || typeof x !== 'object') return null;
  const r = x as Record<string, unknown>;
  const { kind, label } = r;
  if (!validText(label)) return null;
  switch (kind) {
    case 'product': case 'api': case 'threads': case 'agents':
      if (!taskId(r.id) || ['new', 'automation', 'design', 'learnings'].includes(r.id)) return null;
      if (kind === 'threads' && r.runtime === true) return { kind, id: r.id, label, runtime: true };
      if (kind === 'api' && r.draft === true) return { kind, id: r.id, label, draft: true };
      return { kind, id: r.id, label };
    case 'git': {
      const { repo, path, tab, ref } = r;
      if (!taskId(repo) || repo === 'focus' || !absolute(path) || typeof ref !== 'string') return null;
      if (tab !== 'graph' && tab !== 'pr' && tab !== 'review' && tab !== 'prs') return null;
      if (tab === 'pr' && (!/^[1-9]\d*$/.test(ref) || !positive(Number(ref)))) return null;
      if (tab === 'review' && ref && !taskId(ref)) return null;
      if (tab === 'prs' && ref || ref && !validText(ref)) return null;
      return { kind, repo, path, tab, ref, label, ...(digest(r.remote) ? { remote: r.remote } : {}) };
    }
    case 'ci': {
      const { controller, job, number } = r;
      if (r.github !== undefined) {
        const gh = r.github as BuildLink['github'];
        if (!gh || !positive(gh.workflow) || (gh.attempt !== undefined && !positive(gh.attempt)) ||
          !taskId(controller) || !validText(job) || !/^[a-zA-Z0-9_.-]+\/[a-zA-Z0-9_.-]+$/.test(job) ||
          job.split('/').some(p => p === '.' || p === '..') || !positive(number)) return null;
        return { kind, controller, job, number, label, github: { workflow: gh.workflow, ...(gh.attempt ? { attempt: gh.attempt } : {}) } };
      }
      return taskId(controller) && validText(job) && positive(number)
        ? { kind, controller, job, number, label } : null;
    }
    case 'database': {
      const { id, connection, environment } = r;
      if (!taskId(id) || !taskId(connection)) return null;
      if (environment !== 'dev' && environment !== 'staging' && environment !== 'prod') return null;
      const draft = r.draft === true ? { draft: true as const } : {};
      const plan = r.plan as PlanMark | undefined;
      if (plan && digest(plan.digest) && positive(plan.nodes) && taskId(plan.engine)) {
        const outline = cleanOutline(plan.outline);
        return { kind, id, connection, environment, label, ...draft, plan: { digest: plan.digest, nodes: plan.nodes, engine: plan.engine,
          ...(outline && outline.length <= plan.nodes ? { outline } : {}) } };
      }
      return { kind, id, connection, environment, label, ...draft };
    }
    case 'ide': {
      const { root, file, project, line, col } = r;
      if (project !== null && !taskId(project)) return null;
      if (!absolute(root) || !absolute(file) || !positive(line) || !positive(col)) return null;
      if (!project && !withinTaskRoot(file, root)) return null;
      const mark = r.mark as FileMark | undefined;
      if (mark && digest(mark.digest) && digest(mark.context)) {
        return { kind, project, root, file, line, col, label, mark: { digest: mark.digest, context: mark.context } };
      }
      return { kind, project, root, file, line, col, label };
    }
    default: return null;
  }
}

export function linkIdentity(link: TaskLink): string {
  switch (link.kind) {
    case 'ide': return JSON.stringify(['ide', link.project, link.root, link.file]);
    case 'git': return JSON.stringify(['git', link.repo, link.path, link.tab, link.ref]);
    case 'ci': return link.github ? JSON.stringify(['gha', link.controller, link.job, link.number, link.github.attempt])
      : JSON.stringify(['ci', link.controller, link.job, link.number]);
    case 'threads': return JSON.stringify([link.runtime ? 'runtime' : 'threads', link.id]);
    case 'api': return JSON.stringify([link.draft ? 'api-draft' : 'api', link.id]);
    case 'database': return JSON.stringify([link.draft ? 'sql-draft' : 'database', link.id, link.connection, link.environment, ...(link.plan ? [link.plan.digest] : [])]);
    default: return JSON.stringify([link.kind, link.id]);
  }
}

export function taskRoute(link: TaskLink): string {
  switch (link.kind) {
    case 'git': return 'git/' + link.repo + '/' + link.tab + (link.ref ? '/' + encodeURIComponent(link.ref) : '');
    case 'ide': return link.uid ? 'ide/task/' + link.uid : 'ide';
    case 'ci': return 'ci';
    case 'api': return link.draft ? 'api' : 'api/' + link.id;
    case 'database': return 'database';
    default: return link.kind + '/' + link.id;
  }
}

export function attachLinks(task: WorkspaceTask, links: TaskLink[]): WorkspaceTask {
  // Most recently added first. Saving a file again updates its cursor position.
  const byKey = new Map(task.links.map(link => [linkIdentity(link), link]));
  const inserted = new Map<string, TaskLink>();
  for (const link of links) {
    const identity = linkIdentity(link);
    if (inserted.has(identity)) continue;
    inserted.set(identity, { ...link, uid: byKey.get(identity)?.uid ?? newId() });
    byKey.delete(identity);
  }
  return { ...task, links: [...inserted.values(), ...byKey.values()] };
}

function cleanTasks(raw: unknown): WorkspaceTask[] | null {
  if (!Array.isArray(raw)) return null;
  const tasks: WorkspaceTask[] = [];
  const ids = new Set<string>();
  const uids = new Set<string>();
  for (const t of raw) {
    if (!taskId(t?.id) || !validText(t.name) || ids.has(t.id) || !Array.isArray(t.links)) return null;
    ids.add(t.id);
    const links: TaskLink[] = [];
    const seen = new Set<string>();
    for (const x of t.links) {
      const link = cleanTaskLink(x);
      if (!link || seen.has(linkIdentity(link))) return null;
      if (x.uid !== undefined) {
        if (!taskId(x.uid) || uids.has(x.uid)) return null;
        uids.add(x.uid);
        link.uid = x.uid;
      }
      seen.add(linkIdentity(link));
      links.push(link);
    }
    const details = t.details === undefined ? undefined : cleanDetails(t.details);
    if (details === null) return null;
    tasks.push({ id: t.id, name: t.name, links, ...(details ? { details } : {}) });
  }
  return tasks;
}

export type TaskSnapshot = { key: string; raw: string | null; tasks: WorkspaceTask[] };
export function readTasks(scope: TaskScope): TaskSnapshot | null {
  const key = taskStorageKey(scope);
  const raw = lsGet(key);
  if (raw === null) return { key, raw, tasks: [] };
  const parsed = safeJsonParseResult(raw);
  if (!parsed.ok) return null;
  const tasks = cleanTasks(parsed.value);
  return tasks ? { key, raw, tasks } : null;
}

export function writeTasks(scope: TaskScope, prior: TaskSnapshot, next: WorkspaceTask[]): TaskSnapshot | null {
  const tasks = cleanTasks(next);
  const key = taskStorageKey(scope);
  // Don't silently overwrite edits from a second window or reuse a prompt
  // that was still visible when the active account/workspace changed.
  if (!tasks || key !== prior.key || lsGet(key) !== prior.raw) return null;
  const raw = JSON.stringify(tasks);
  lsSet(key, raw);
  return lsGet(key) === raw ? { key, raw, tasks } : null;
}
