// Personal agents that are working — a run in flight (from
// `personal_agent_run_updated`) or a turn in their chat (a run's follow-up),
// kept apart from the Personal Agents store so the status bar's "N working"
// counts them without loading that page. `follow` takes the whole answer at
// start and after a gap in the events (workResync.ts).

class AgentRunsWorking {
  /** `<agentId> <source>` → working. */
  private on: Record<string, boolean> = $state.raw({});
  count: number = $derived(new Set(Object.keys(this.on).filter((k) => this.on[k]).map((k) => k.split(' ')[0])).size);

  /** `count` without the agents whose working thread the caller already counts. */
  countBeside(threads: readonly { personal_agent?: string }[]): number {
    const shown = new Set(threads.map((t) => t.personal_agent));
    return new Set(Object.keys(this.on).filter((k) => this.on[k]).map((k) => k.split(' ')[0]).filter((id) => !shown.has(id))).size;
  }

  /** Set by an event since the read in flight began. */
  private touched = new Set<string>();

  /** The runs in flight, read whole: what was missed is put right, a turn in a
   *  chat is left to the working threads. An event during the read is newer. */
  async follow(read: Promise<readonly { agent_id: string }[]>): Promise<void> {
    const touched = (this.touched = new Set());
    const runs = await read;
    if (touched !== this.touched) return; // a later read answers
    const on: Record<string, boolean> = {};
    for (const r of runs) on[`${r.agent_id} run`] = true;
    for (const k of touched) on[k] = this.on[k] === true;
    this.on = on;
  }

  /** Another person signed in. */
  reset(): void {
    this.touched = new Set();
    this.on = {};
  }

  set(agentId: string, working: boolean, source = 'run'): void {
    const k = `${agentId} ${source}`;
    this.touched.add(k);
    if (!!this.on[k] !== working) this.on = { ...this.on, [k]: working };
  }
}

export const agentRunsWorking = new AgentRunsWorking();
