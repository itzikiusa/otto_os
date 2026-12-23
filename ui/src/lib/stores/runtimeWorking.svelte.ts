// The structured threads that work right now. They are not in the workspace
// store's session list, and the Threads store loads only with its page, so
// every "N working" (sidebar, status bar, Home, tray) reads them here: one
// list read at start and after a reconnect (shell/installShell.svelte.ts), then
// the runtime events. Which thread works is lib/runtimeAgents.ts's rule.
import type { Id, RuntimeEvent, RuntimeSession } from '../api/types';
import { api } from '../api/client';
import { factoryRunId } from '../factoryRuns.ts';
import { agentThreadNames, personalAgentOf } from '../personalAgentBadges.ts';
import { runtimeWorks } from '../runtimeAgents.ts';

type Row = Pick<RuntimeSession, 'id' | 'title' | 'provider' | 'workspace_id' | 'cwd' | 'last_active_at'> & { personal_agent?: string; run_id?: string; named?: ReturnType<typeof agentThreadNames> };
type Work = Pick<RuntimeSession, 'status' | 'background_tasks'>;
interface Known { row: Row; seq: number; work: Work }

/** Events of threads this window has not read yet settle this long, then one read. */
const READ_DELAY_MS = 500;

class RuntimeWorking {
  private known = new Map<Id, Known>();
  /** Not in the caller's list: an engine's thread. */
  private unlisted = new Set<Id>();
  private unread = new Set<Id>();
  /** The newest event of threads that are not in `known`. */
  private newest = new Map<Id, number>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private generation = 0;
  private working = $state.raw<Record<Id, Row>>({});
  /** Bumped when the list was read: `row` is asked from templates. */
  private reads = $state(0);

  /** The working threads, without the ones flagged as waiting on a person. */
  list(needsYou: Readonly<Record<Id, boolean>> = {}): Row[] {
    return Object.values(this.working).filter((r) => needsYou[r.id] !== true);
  }

  count(needsYou: Readonly<Record<Id, boolean>>): number {
    return this.list(needsYou).length;
  }

  /** Every listed thread and whether it waits on a person, newest known state. */
  threads(): { id: Id; title: string; waiting: boolean; since: string }[] {
    return [...this.known.values()].map(({ row, work }) => ({ id: row.id, title: row.title, waiting: work.status === 'awaiting_permission', since: row.last_active_at }));
  }

  /** What is known of one listed thread, working or not. */
  row(id: Id): Row | undefined {
    void this.reads;
    return this.known.get(id)?.row;
  }

  /** The sequence of the last event about a thread the list leaves out. */
  heard(id: Id): number {
    return this.newest.get(id) ?? 0;
  }

  private publish(id: Id): void {
    const k = this.known.get(id);
    const works = !!k && runtimeWorks(k.work);
    if (works && this.working[id] === k.row) return;
    if (!works && !(id in this.working)) return;
    const { [id]: _was, ...rest } = this.working;
    this.working = works ? { ...rest, [id]: k.row } : rest;
  }

  async load(signal?: AbortSignal): Promise<void> {
    const generation = this.generation;
    const asked = [...this.unread];
    const before = new Map([...this.known].map(([id, k]) => [id, k.seq]));
    const rows = await api.bg.get<RuntimeSession[]>('/runtime-sessions', signal);
    if (generation !== this.generation) return;
    const listed = new Set<Id>();
    for (const r of rows) {
      listed.add(r.id);
      this.unlisted.delete(r.id);
      const { id, title, provider, workspace_id, cwd, last_active_at, status, background_tasks } = r;
      const row = { id, title, provider, workspace_id, cwd, last_active_at, personal_agent: personalAgentOf(r.meta) ?? undefined, run_id: factoryRunId(r) ?? undefined, named: agentThreadNames(r.meta, title) };
      const had = this.known.get(id);
      // An event that arrived first knows better than this list.
      if (had && had.seq > r.last_sequence) this.known.set(id, { ...had, row });
      else this.known.set(id, { row, seq: r.last_sequence, work: { status, background_tasks } });
      this.publish(id);
    }
    for (const id of asked) {
      this.unread.delete(id);
      if (!listed.has(id)) this.unlisted.add(id);
    }
    for (const [id, seq] of before) {
      if (!listed.has(id) && this.known.get(id)?.seq === seq) this.drop(id);
    }
    this.reads++;
  }

  private drop(id: Id): void {
    this.known.delete(id);
    this.publish(id);
  }

  /** Read the list once for the threads events named. */
  private readSoon(id: Id): void {
    if (this.unlisted.has(id)) return;
    this.unread.add(id);
    if (this.timer !== null) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.load().catch(() => {}); // the next event or resync asks again
    }, READ_DELAY_MS);
  }

  applyEvent(ev: RuntimeEvent): void {
    const id = ev.session_id;
    if (ev.type === 'session.deleted' || ev.type === 'session.closed') return this.drop(id);
    if (ev.type !== 'provider_session.updated' && ev.type !== 'turn.terminal') return;
    const k = this.known.get(id);
    if (!k) {
      this.newest.set(id, ev.sequence);
      return this.readSoon(id);
    }
    if (ev.sequence < k.seq) return;
    if (ev.type === 'turn.terminal') {
      this.known.set(id, { ...k, seq: ev.sequence, work: { ...k.work, status: 'idle' } });
    } else {
      const { status, background_tasks } = ev.provider_session;
      this.known.set(id, { ...k, seq: ev.sequence, work: { status: WIRE[status] ?? k.work.status, background_tasks } });
    }
    this.publish(id);
  }

  /** Another person signed in. */
  reset(): void {
    this.generation++;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.known.clear();
    this.unlisted.clear();
    this.unread.clear();
    this.newest.clear();
    this.working = {};
  }
}

/** A status this build does not know keeps the last one. */
const WIRE: Partial<Record<string, RuntimeSession['status']>> = {
  starting: 'starting', running: 'working', waiting: 'awaiting_permission', ready: 'idle', stopped: 'dormant', error: 'dormant',
};

export const runtimeWorking = new RuntimeWorking();
