// Whether a structured thread works: its own turn runs, or an agent it started
// does. A background command (a dev server, a watcher) or a timer is no work.
// Pure (unit/childAgentsWorking.test.ts).

/** How many of a thread's background tasks are agents (`swarm`: an
 *  Antigravity team member). */
export function workingAgents(tasks: readonly { kind: string }[] | null | undefined): number {
  return (tasks ?? []).filter((t) => t.kind === 'agent' || t.kind === 'swarm').length;
}

/** False for a thread that waits on a person: that one needs you. */
export function runtimeWorks(r: { status: string; background_tasks?: readonly { kind: string }[] | null }): boolean {
  return r.status === 'working' || r.status === 'starting' || (r.status === 'idle' && workingAgents(r.background_tasks) > 0);
}
