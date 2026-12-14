import { identity, type History } from '../../lib/recentHistory.ts';
import { linkIdentity, type TaskLink, type WorkspaceTask } from '../../lib/workspaceTasks.ts';

export type RecentRow = {
  id: string; at: number; title: string; kindName: string; detail: string;
  ids: string[]; keys: string[];
  kind: 'connection' | 'design' | 'link';
  ref?: string; task?: string; link?: TaskLink;
};

type Design = { id: string; title: string; updated_at: string; studio: string; head_seq?: number | null };
type SessionRow = { paused?: boolean; id: string; title: string; at: string; kind: 'agents' | 'threads' };
const names = { agents: 'Agent', threads: 'Thread', api: 'Request', ci: 'Build', git: 'Git', ide: 'File', database: 'Saved query', product: 'Story' };

export function recentRows(history: History, tasks: WorkspaceTask[], designs: Design[], sessions: SessionRow[]): RecentRow[] {
  const rows = new Map<string, RecentRow>();
  const add = (key: string, row: RecentRow) => {
    if (row.at <= history.since || row.keys.some(k => row.at <= (history.hidden[k] ?? 0))) return;
    const prior = rows.get(key);
    if (!prior) { rows.set(key, row); return; }
    // Prefer the task link for its related tabs, but honor the latest visit.
    const prefer = !!row.task !== !!prior.task ? !!row.task : row.at > prior.at;
    const winner = prefer ? row : prior;
    rows.set(key, { ...winner, at: Math.max(prior.at, row.at), ids: [...prior.ids, ...row.ids], keys: [...prior.keys, ...row.keys] });
  };
  const linked = new Map(history.entries.flatMap(e => e.visit.kind === 'task' ? [[e.visit.uid, e] as const] : []));
  for (const task of tasks) {
    for (const link of task.links) {
      if (!link.uid) continue;
      const entry = linked.get(link.uid);
      const id = 'task:' + link.uid;
      const kindName = link.kind === 'git' && link.tab === 'pr' ? 'Pull request' : names[link.kind];
      add(linkIdentity(link), { id, kind: 'link', at: entry?.at ?? 1, ids: entry ? [entry.id] : [], keys: [id],
        title: link.label, detail: task.name, kindName, task: task.name, link });
    }
  }
  for (const { visit, id, at } of history.entries) {
    if (visit.kind === 'task') continue;
    const common = { id: 'visit:' + id, title: visit.label, ids: [id], keys: [], at };
    if (visit.kind === 'connection') {
      add(identity(visit), { ...common, kind: 'connection', ref: visit.id, kindName: 'Connection', detail: 'View details' });
    } else {
      const detail = visit.kind === 'ide' ? visit.root.split('/').pop() || 'Local project'
        : visit.kind === 'database' ? visit.environment : 'Git';
      add(identity(visit), { ...common, kind: 'link', kindName: visit.kind === 'git' ? 'Pull request' : names[visit.kind],
        link: { ...visit, uid: id }, detail });
    }
  }
  for (const item of designs) {
    const id = 'design:' + item.id;
    add(id, { id, kind: 'design', ref: item.id, title: item.title, kindName: 'Design',
      detail: 'Design Hall · ' + item.studio + (item.head_seq ? ' · v' + item.head_seq : ''),
      at: Date.parse(item.updated_at) || 1, ids: [], keys: [id] });
  }
  for (const s of sessions) {
    const id = 'session:' + s.id;
    const link: TaskLink = { kind: s.kind, id: s.id, label: s.title };
    add(linkIdentity(link), { id, kind: 'link', title: s.title, kindName: s.paused ? 'Paused' : 'Finished', detail: names[s.kind],
      at: Date.parse(s.at) || 1, ids: [], keys: [id], link });
  }
  return [...rows.values()].sort((a, b) => b.at - a.at);
}
