// Pure helpers for the unified "Fires next" radar and emergency "Pause all
// automations" summary across Scheduled Tasks and Personal Agent routines.
import type { PersonalAgent, PersonalAgentSchedule, ScheduledTask } from '../../lib/api/types';
import type { WeekSource } from '../../lib/scheduleWeek';

export interface UpcomingFire {
  id: string;
  kind: 'task' | 'routine';
  title: string;
  subtitle: string;
  nextAt: string;
  nextMs: number;
  route: string;
}

export interface ActiveAutomationsCount {
  tasks: number;
  agents: number;
  routines: number;
  total: number;
}

function routineTitle(directive: string): string {
  const first = directive.trim().split('\n')[0]?.trim() ?? '';
  return first.length > 64 ? `${first.slice(0, 63)}…` : first || 'Routine';
}

export function buildFiresNext(
  tasks: readonly ScheduledTask[],
  agents: readonly PersonalAgent[],
  schedulesByAgent: Record<string, PersonalAgentSchedule[]>,
): UpcomingFire[] {
  const items: UpcomingFire[] = [];
  for (const t of tasks) {
    if (!t.enabled || !t.next_run_at) continue;
    const ms = Date.parse(t.next_run_at);
    if (!Number.isFinite(ms)) continue;
    items.push({
      id: `task:${t.id}`,
      kind: 'task',
      title: t.name,
      subtitle: t.kind === 'workflow' ? 'Workflow task' : 'Scheduled task',
      nextAt: t.next_run_at,
      nextMs: ms,
      route: `scheduled-tasks/${t.id}`,
    });
  }
  for (const a of agents) {
    if (!a.enabled) continue;
    for (const s of schedulesByAgent[a.id] ?? []) {
      if (!s.enabled || !s.next_run_at) continue;
      const ms = Date.parse(s.next_run_at);
      if (!Number.isFinite(ms)) continue;
      items.push({
        id: `routine:${s.id}`,
        kind: 'routine',
        title: routineTitle(s.directive),
        subtitle: a.name,
        nextAt: s.next_run_at,
        nextMs: ms,
        route: `personal-agents/${a.id}/routines`,
      });
    }
  }
  // The expanded list and cached-routine indicator both need the full timeline.
  return items.sort((a, b) => a.nextMs - b.nextMs);
}

export function countActiveAutomations(
  tasks: readonly ScheduledTask[],
  agents: readonly PersonalAgent[],
  schedulesByAgent: Record<string, PersonalAgentSchedule[]>,
): ActiveAutomationsCount {
  const activeTasks = tasks.filter((t) => t.enabled).length;
  const activeAgents = agents.filter((a) => a.enabled);
  const activeRoutines = activeAgents.reduce(
    (sum, a) => sum + (schedulesByAgent[a.id] ?? []).filter((s) => s.enabled).length,
    0,
  );
  return {
    tasks: activeTasks,
    agents: activeAgents.length,
    routines: activeRoutines,
    total: activeTasks + activeAgents.length,
  };
}

/** Everything the week view lays out: enabled tasks, and enabled routines of
 *  enabled agents (the daemon runs nothing else). */
export function weekSources(
  tasks: readonly ScheduledTask[],
  agents: readonly PersonalAgent[],
  schedulesByAgent: Record<string, PersonalAgentSchedule[]>,
): WeekSource[] {
  const out: WeekSource[] = [];
  for (const t of tasks) {
    if (!t.enabled) continue;
    out.push({
      id: t.id, kind: 'task', title: t.name,
      owner: t.kind === 'workflow' ? 'Workflow task' : 'Task',
      schedule: t.schedule, timezone: t.timezone, nextRunAt: t.next_run_at, route: `scheduled-tasks/${t.id}`,
    });
  }
  for (const a of agents) {
    if (!a.enabled) continue;
    for (const s of schedulesByAgent[a.id] ?? []) {
      if (!s.enabled) continue;
      out.push({
        id: s.id, kind: 'routine', title: routineTitle(s.directive), owner: a.name,
        schedule: s.schedule, timezone: s.timezone, nextRunAt: s.next_run_at, route: `personal-agents/${a.id}/routines`,
      });
    }
  }
  return out;
}

export type ScheduleView = 'week' | 'list';
/** The saved choice; anything else (or nothing) is the week. */
export function savedScheduleView(raw: string | null): ScheduleView {
  return raw === 'list' ? 'list' : 'week';
}
