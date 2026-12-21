// The one answer to "what badge does this navigation entry carry?" — shared by
// the Rail, the Navigator and the phone BottomNav so the three never disagree on
// the count, the tone or the words a screen reader hears. A session waiting on
// you outranks "working" for the same entry while the tooltip and accessible
// name explain both counts and the active scope (OT-05.31).
import type { RunState } from './api/types';
import { ws } from './stores/workspace.svelte';

/** Run states that wait on a person (a held run blocked or out of budget too). */
const RUN_NEEDS: ReadonlySet<RunState> = new Set(['needs_you', 'blocked', 'exhausted']);

export interface NavBadge {
  count: number;
  /** `needs` = waiting on you (warning), `working` = running (accent). */
  tone: 'needs' | 'working';
  /** Tooltip text, e.g. "2 working · 1 waiting on you (in this workspace)". */
  title: string;
  /** Appended to the entry's accessible name, e.g. ", 2 working, 1 waiting on you, in this workspace". */
  spoken: string;
  /** Active working/running count when available. */
  working?: number;
  /** Active waiting-on-you count when available. */
  waiting?: number;
  /** Active workspace scope label when available. */
  scope?: string;
}

export interface AgentBadgeInput {
  working: number;
  waiting: number;
  scope?: string;
  statusUnavailable?: boolean;
}

function badge(count: number, tone: NavBadge['tone'], phrase: string): NavBadge {
  const title = `${count} ${phrase}`;
  return { count, tone, title, spoken: `, ${title}` };
}

/** Pure formatter for an Agents / Threads badge carrying a single primary count
 *  while reporting both running and waiting counts and scope in tooltip + SR text.
 *  Clears both counts when live status is unavailable. */
export function formatDualCountBadge(input: AgentBadgeInput): NavBadge | null {
  if (input.statusUnavailable) return null;
  const working = Math.max(0, Number.isFinite(input.working) ? Math.floor(input.working) : 0);
  const waiting = Math.max(0, Number.isFinite(input.waiting) ? Math.floor(input.waiting) : 0);
  if (waiting === 0 && working === 0) return null;

  const tone: NavBadge['tone'] = waiting > 0 ? 'needs' : 'working';
  const count = waiting > 0 ? waiting : working;
  const parts: string[] = [];
  if (working > 0) parts.push(`${working} working`);
  if (waiting > 0) parts.push(`${waiting} waiting on you`);

  const scope = input.scope?.trim() || '';
  const summary = parts.join(' · ');
  const title = scope ? `${summary} (${scope})` : summary;
  const spokenParts = scope ? [...parts, scope] : parts;
  const spoken = `, ${spokenParts.join(', ')}`;
  return {
    count,
    tone,
    title,
    spoken,
    working,
    waiting,
    ...(scope ? { scope } : {}),
  };
}

function agentsScopeLabel(): string {
  if (ws.multiWorkspaceScope) return 'across all workspaces';
  const name = typeof ws.current?.name === 'string' ? ws.current.name.trim() : '';
  return name ? `in ${name}` : 'in this workspace';
}

function agentsStatusUnavailable(override?: boolean): boolean {
  return Boolean(
    override ||
      ws.sessionsError ||
      (ws.multiWorkspaceScope && ws.otherWsStale) ||
      (ws as { statusUnavailable?: boolean }).statusUnavailable,
  );
}

function threadsStatusUnavailable(override?: boolean): boolean {
  return Boolean(override || ws.sessionsError || (ws as { statusUnavailable?: boolean }).statusUnavailable);
}

/** Reads reactive stores — call it from a template or `$derived`. */
export function navBadge(id: string, opts?: { statusUnavailable?: boolean }): NavBadge | null {
  if (id === 'agents') {
    return formatDualCountBadge({
      working: ws.workingCount ?? 0,
      waiting: ws.needsYouCount ?? 0,
      scope: agentsScopeLabel(),
      statusUnavailable: agentsStatusUnavailable(opts?.statusUnavailable),
    });
  } else if (id === 'threads') {
    return formatDualCountBadge({
      working: ws.threadsWorkingCount ?? 0,
      waiting: ws.threadsNeedsYouCount ?? 0,
      statusUnavailable: threadsStatusUnavailable(opts?.statusUnavailable),
    });
  } else if (id === 'workflows') {
    // Active runs: the ones waiting on you outrank the running ones; a paused
    // run is neither (an older daemon sends no overview: its approval flag).
    const runs = ws.activeWorkflowRuns;
    const needs = runs.filter((r) => (r.overview ? RUN_NEEDS.has(r.overview.state) : !!r.waiting_approval)).length;
    if (needs > 0) return badge(needs, 'needs', 'waiting on you');
    const running = runs.filter((r) => r.overview?.state !== 'paused').length;
    if (running > 0) return badge(running, 'working', 'running');
  }
  return null;
}

/** Everything running right now that the badges count (agents, threads,
 *  workflow runs that aren't paused or waiting) — the Now block's head. */
export function runningCount(): number {
  const runs = ws.activeWorkflowRuns.filter(
    (r) => r.overview?.state !== 'paused' && !(r.overview ? RUN_NEEDS.has(r.overview.state) : r.waiting_approval),
  ).length;
  const agents = agentsStatusUnavailable() ? 0 : (ws.workingCount ?? 0);
  const threads = threadsStatusUnavailable() ? 0 : (ws.threadsWorkingCount ?? 0);
  return agents + threads + runs;
}
