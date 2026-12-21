import type { Command } from '../../lib/commands.svelte';
import { listedSession } from '../../lib/paletteSessions';
import { visibleOnThisDevice, ws } from '../../lib/stores/workspace.svelte';
import { ui } from '../../lib/stores/ui.svelte';
import { router } from '../../lib/router.svelte';
import { lsGet } from '../../lib/storage';
import { taskPicker } from '../../lib/taskTargets.svelte';
import { toasts } from '../../lib/toast.svelte';
import { linkedArtifact } from '../../lib/artifactSearch';
import { linkIdentity, readTasks, type TaskScope, type TaskLink } from '../../lib/workspaceTasks';
import { allowed, openTaskLink, sameScope } from '../taskDestinations';

const groups = {
  product: 'Issue', agents: 'Conversation', threads: 'Conversation', api: 'API request',
  git: 'Git', ide: 'File', ci: 'Build', database: 'Saved query',
} as const;

function searchable(link: TaskLink, scope: TaskScope): boolean {
  if (!sameScope(scope) || !allowed(link.kind)) return false;
  if (link.kind !== 'agents' && link.kind !== 'threads') return true;
  const session = ws.getSession(link.id);
  // A missing session can be outside the current page. With device
  // isolation on it must be known locally before revealing its label.
  return session ? session.workspace_id === scope.workspace && listedSession(session) && visibleOnThisDevice(session)
    : !ui.sessionIsolation;
}

// A linked issue also finds its files, pull requests and builds. The random
// link IDs used in frecency records contain no user text, paths or queries.
export function commandsForTasks(scope: TaskScope): Command[] {
  if (!sameScope(scope)) return [];
  const saved = readTasks(scope);
  if (!saved) return [];
  let latest = 0;
  return saved.tasks.flatMap(task => {
    const links = task.links.filter(link => allowed(link.kind));
    const keys = links.flatMap(l => l.kind === 'product' ? l.label.split(' · ', 1) : []);
    const keywords = ['task', task.name, ...keys, ...task.details?.issues ?? [], task.details?.archived ? 'archived' : ''].join(' ');
    return links.filter(l => l.uid).map(link => ({
      id: 'task.' + link.uid,
      artifact: { ...linkedArtifact(link, linkIdentity(link)), available: () => searchable(link, scope) },
      title: 'Open ' + link.label,
      group: link.kind === 'git' && link.tab === 'pr' ? 'Pull request' : groups[link.kind],
      detail: task.name + (task.details?.archived ? ' · Archived' : ''),
      keywords: keywords + ' ' + link.kind,
      run: async () => {
        const seq = ++latest;
        const route = router.parts;
        const here = () => seq === latest && sameScope(scope);
        const current = () => here() && lsGet(saved.key) === saved.raw;
        try {
          if (await openTaskLink(scope, link, links, () => current() && route === router.parts)) return;
        } catch { /* keep the task and offer a fresh check */ }
        if (here() && route === router.parts) {
          toasts.push('info', 'Couldn’t reopen this link', 'Check access and the current task links.', 6000, {
            action: { label: 'Workspace tasks', run: () => { if (sameScope(scope)) taskPicker.scope = scope; } },
          });
        }
      },
    }));
  });
}
