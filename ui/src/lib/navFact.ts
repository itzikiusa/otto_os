// The one live fact a sidebar row carries: what waits on you, what works, or a
// number worth knowing before you open the page. The Navigator and the Rail both
// read it here. The modules with a badge (lib/navBadge.ts) keep its count, tone
// and words; the others get theirs from data the shell already holds.
import { navBadge, workflowWaits } from './navBadge';
import { leftPercent } from './limitsLeft';
import { plural } from './plural';
import { agentRunsWorking } from './stores/agentRunsWorking.svelte';
import { approvalFeed } from './stores/approvalFeed.svelte';
import { git } from './stores/git.svelte';
import { planLeft } from './stores/planLeft.svelte';
import { workbenchOpenState } from './stores/workbenchOpenState.svelte';
import { ws } from './stores/workspace.svelte';

export interface NavFact {
  /** Things waiting or working, for a folded section's sum; 0 when it is not one. */
  count: number;
  /** `needs` = yours to act on (amber), `working` = running, `calm` = plain. */
  tone: 'needs' | 'working' | 'calm';
  /** What the row shows: a number, and the word after it ('' = a bare count). */
  num: string;
  word: string;
  /** Tooltip text, e.g. "2 waiting on you". */
  title: string;
  /** Appended to the row's accessible name, e.g. ", 2 waiting on you". */
  spoken: string;
}

function fact(tone: NavFact['tone'], count: number, num: string, word: string, title: string): NavFact {
  return { count, tone, num, word, title, spoken: `, ${title}` };
}

/** What Home lists under "need you": the approvals of this workspace, sessions,
 *  threads and workflow runs that wait (modules/home/today.svelte.ts). */
function homeNeeds(): number {
  return approvalFeed.inWorkspace(ws.currentId).length + ws.needsYouCount + ws.threadsNeedsYouCount + ws.activeWorkflowRuns.filter(workflowWaits).length;
}

/** Reads reactive stores — call it from a template or `$derived`. */
export function navFact(id: string): NavFact | null {
  if (id === 'home') {
    const n = homeNeeds();
    return n > 0 ? fact('needs', n, String(n), '', `${n} waiting on you`) : null;
  }
  if (id === 'mcp') {
    const n = approvalFeed.active.length;
    return n > 0 ? fact('needs', n, String(n), '', `${plural(n, 'approval')} waiting on you`) : null;
  }
  if (id === 'scheduled-tasks') {
    const n = agentRunsWorking.count;
    return n > 0 ? fact('working', n, String(n), 'working', `${n} working`) : null;
  }
  if (id === 'git') {
    const n = git.repos.reduce((sum, r) => sum + (git.statusById[r.id]?.behind ?? 0), 0);
    return n > 0 ? fact('calm', 0, String(n), 'to pull', `${plural(n, 'commit')} to pull`) : null;
  }
  if (id === 'connections') {
    const n = workbenchOpenState.openConnIds.length + workbenchOpenState.sshTabs.length;
    return n > 0 ? fact('calm', 0, String(n), 'open', `${n} open`) : null;
  }
  if (id === 'usage') {
    const low = planLeft.low;
    if (!low) return null;
    const left = leftPercent(low.left);
    return fact('needs', 0, left, 'left', `${left} left of a plan limit (${low.window})`);
  }
  const b = navBadge(id);
  if (!b) return null;
  if (b.tone === 'working') return fact('working', b.count, String(b.count), b.title.slice(String(b.count).length + 1), b.title);
  // Every waiting run asks for an approval: say so instead of a bare count.
  const approve = id === 'workflows' && ws.activeWorkflowRuns.filter((r) => workflowWaits(r) && r.waiting_approval).length === b.count;
  return approve ? fact('needs', b.count, String(b.count), 'to approve', `${b.count} to approve`) : fact('needs', b.count, String(b.count), '', b.title);
}

/** What a folded section or the More menu shows for the pages inside it: what
 *  waits on you, else a warning that is not a count, else what works. Home's
 *  count is made of the others' and would count them twice. */
export function foldedFact(ids: readonly string[]): NavFact | null {
  let needs = 0;
  let working = 0;
  let warning: NavFact | null = null;
  for (const id of ids) {
    const f = id === 'home' ? null : navFact(id);
    if (f?.tone === 'needs') {
      needs += f.count;
      if (f.count === 0) warning ??= f;
    } else if (f?.tone === 'working') working += f.count;
  }
  if (needs > 0) return fact('needs', needs, String(needs), '', `${needs} waiting on you`);
  if (warning) return warning;
  return working > 0 ? fact('working', working, String(working), 'running', `${working} running`) : null;
}
