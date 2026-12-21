import { safeJsonParseObject } from '../safeJson.ts';
import type { RepoDirectoryEntry, RepoStatusResp } from '../api/types';

export const goals = {
  question: {
    label: 'Ask a repository question',
    example: 'What changed locally, which files are staged and does this branch have an upstream?',
    needs: 'A local Git repository. No provider account is needed for this check.',
    result: 'Branch, tracking status and file changes. Nothing is fetched or edited.',
  },
  change: {
    label: 'Make a change',
    example: 'Find the test command in this project and propose a README update. Show the diff before applying it.',
    needs: 'An installed, signed-in coding agent. No hosting account is needed.',
    result: 'A Threads draft. Check the folder, agent and approval settings before sending.',
  },
  repeat: {
    label: 'Repeat a prompt',
    example: 'Summarize recent changes in this project. List the affected files and flag missing tests. Do not modify files.',
    needs: 'A signed-in coding agent. Add a delivery account only if you want reports sent outside Otto.',
    result: 'A scheduled task draft. Review the folder and choose a cadence for one report per run.',
  },
  workflow: {
    label: 'Coordinate multiple steps',
    example: 'Review the last change, write tests for any gap and verify the result before reporting.',
    needs: 'A signed-in coding agent. Check the tools and accounts required by your own steps.',
    result: 'A goal draft in Workflows. Set completion checks and a budget before starting.',
  },
} as const;
export type Goal = keyof typeof goals;
export const goalIds = Object.keys(goals) as Goal[];
export function isGoal(value: unknown): value is Goal {
  return typeof value === 'string' && Object.hasOwn(goals, value);
}

export function readDraft(raw: string | null, initial: string | null) {
  const parsed = safeJsonParseObject<{ goal?: unknown; request?: unknown }>(raw, {});
  const goal: Goal = isGoal(parsed.goal) ? parsed.goal : isGoal(initial) ? initial : 'question';
  return { goal, request: typeof parsed.request === 'string' ? parsed.request : String(goals[goal].example) };
}

export function duplicateRepo(path: string, repos: RepoDirectoryEntry[]) {
  const canonical = (value: string) => value.replace(/\/+$/, '');
  return repos.find(repo => canonical(repo.path) === canonical(path));
}

export function describeStatus(s: RepoStatusResp): string {
  const tracking = s.upstream
    ? `Tracking ${s.upstream} · ${s.ahead} ahead, ${s.behind} behind`
    : 'No upstream · this branch has no tracking branch. Local work can continue.';
  const files = s.changes.length;
  const summary = files === 0 ? 'Working tree clean' :
    `${files}${s.untracked_truncated ? '+' : ''} changed ${files === 1 ? 'file' : 'files'} · ${s.changes.filter(c => c.staged).length} staged`;
  return [s.branch || 'Detached HEAD', tracking, summary].join('\n');
}

export const SETUP_GOAL_KEY = 'otto.setup.first-goal';
export const STEP_NAMES = ['Welcome', 'Account', 'Workspace', 'Usage', 'Tools'] as const;
export const LEARNING_KEY = 'otto.setup.exit-counts.v1';

// The presence of the record is the opt-in. Only persist five counters on this device.
export function readCounts(raw: string | null): number[] | null {
  if (!raw || !/^\d+(,\d+){4}$/.test(raw)) return null;
  const counts = raw.split(',').map(Number);
  return counts.every(Number.isSafeInteger) ? counts : null;
}
export function recordExit(raw: string | null, step: number): string | null {
  const counts = readCounts(raw);
  if (!counts || !Number.isInteger(step) || step < 0 || step >= counts.length) return null;
  counts[step] = Math.min(Number.MAX_SAFE_INTEGER, counts[step] + 1);
  return counts.join(',');
}

// Never pass prompts or folder paths through the URL or a shared persisted
// preference. A second tab, identity or workspace cannot inherit this handoff.
export type StarterTarget = 'threads' | 'scheduled-tasks' | 'workflows';
export interface StarterDraft {
  target: StarterTarget;
  user: string;
  workspace: string;
  prompt: string;
  cwd: string;
  provider: string;
  account: string;
}
let pending: { draft: StarterDraft; expires: number } | undefined;
export function stageStarter(draft: StarterDraft) {
  pending = { draft, expires: Date.now() + 60_000 };
}
export function hasStarter(target: StarterTarget) {
  return pending?.draft.target === target && pending.expires > Date.now();
}
export function takeStarter(target: StarterTarget, user: string | undefined, workspace: string | null) {
  if (!pending || pending.draft.target !== target) return;
  const { draft, expires } = pending;
  pending = undefined;
  if (expires > Date.now() && user === draft.user && workspace === draft.workspace) return draft;
}
