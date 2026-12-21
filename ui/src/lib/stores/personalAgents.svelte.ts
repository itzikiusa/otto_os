// Personal Agents store: agents + per-agent schedules/runs, agent rooms with
// live message feeds, REST loaders, and live-event application. Like the
// scheduledTasks/loops stores it does NOT import events.svelte.ts — the event
// dispatcher calls `personalAgents.apply*Event(...)` on this singleton.

import { personalAgentsApi, type AgentScheduleInput, type PersonalAgentInput } from '../api/personalAgents'; import { getCollator } from '../intlCache.ts';
import type {
  AgentRoomMessage,
  AgentRoomWithMembers,
  OttoEvent,
  PersonalAgent,
  PersonalAgentAutonomy,
  PersonalAgentDelegation,
  PersonalAgentRun,
  PersonalAgentSchedule,
  ProviderSessionStatus,
  RuntimeEvent,
  RuntimeSession,
  RuntimeSessionStatus,
} from '../api/types';
import { loadErrorText } from '../loadError';
import { personalAgentOf } from '../personalAgentBadges';
import { announceModule } from '../lazyModule';
import { latestByKey } from '../latest';
import { mapLimit } from '../poll';
import { agentRunsWorking } from './agentRunsWorking.svelte';

const PA_COLLATOR = getCollator();
/** `set_session_status` in otto-agent-protocol's runtime.rs (as Threads maps it). */
const THREAD_STATUS: Record<ProviderSessionStatus, RuntimeSessionStatus> = {
  starting: 'starting', ready: 'idle', running: 'working', waiting: 'awaiting_permission', stopped: 'dormant', error: 'dormant',
};

/** What an agent is doing right now, for its rail tile. */
export type AgentPresence = 'needs_you' | 'working' | 'idle';

/** Room messages per request / kept in memory on live appends. */
const ROOM_PAGE = 200;
const ROOM_KEEP = 500;
/** Most messages held for a room the reader paged back into ("Show earlier").
 *  Past it the window stops following the live tail instead of trimming the
 *  history under the reader (see `detachedByRoom`). */
const ROOM_WINDOW = 1000;

class PersonalAgentsStore {
  agents: PersonalAgent[] = $state.raw([]);
  loadingAgents = $state(false);
  /** Why the last agents / rooms list load failed (null = it didn't). A
   *  failed load keeps what was on screen and says so inline (LoadState),
   *  instead of falling through to "No personal agents yet". */
  agentsError: string | null = $state(null);
  roomsError: string | null = $state(null);
  /** agent_id → its schedules (loaded with the list so cards can show next-run). */
  schedulesByAgent: Record<string, PersonalAgentSchedule[]> = $state.raw({});
  schedulesError: Record<string, string> = $state({});
  schedulesLoading: Record<string, boolean> = $state({});
  /** agent_id → its recent runs (loaded on demand when the Runs tab opens). */
  runsByAgent: Record<string, PersonalAgentRun[]> = $state.raw({});
  /** agent_id → its last runs-load failure (human text); cleared on success. A
   *  failed load keeps the last known runs, so it never reads as "no runs yet". */
  runsError: Record<string, string> = $state.raw({});
  /** agent_id → its autonomy (main agent / proactive), loaded with the list. */
  autonomyById: Record<string, PersonalAgentAutonomy> = $state.raw({});
  /** agent_id → the hand-offs it led or worked (newest first). */
  delegationsByAgent: Record<string, PersonalAgentDelegation[]> = $state.raw({});
  /** The workspace's personal-agent threads (chats, runs, delegated work),
   *  status kept live from `agent_runtime_event` while a page watches. */
  threads: RuntimeSession[] = $state.raw([]);
  /** agent_id → a run of it is `running` (from run events). */
  runningByAgent: Record<string, boolean> = $state({});
  /** Set to an agent id to open its "Add routine" form (the side panel takes it). */
  routineFormFor: string | null = $state(null);
  /** A suggested first routine for a just-created agent (its "Watch my PRs"
   *  idea): prefills the routine form until one is saved. */
  routineDrafts: Record<string, { name: string; instruction: string }> = $state({});
  rooms: AgentRoomWithMembers[] = $state.raw([]);
  /** room_id → its messages, oldest first (appended via `after` paging).
   *  Raw (replaced wholesale) and capped at ROOM_KEEP on live appends — a busy
   *  room used to load up to 5,000 messages into deep state (backlog B6 /
   *  SA-08). Older history pages in on demand via {@link loadOlder}. */
  messagesByRoom: Record<string, AgentRoomMessage[]> = $state.raw({});
  /** room_id → the server has messages older than the first one held. */
  olderByRoom: Record<string, boolean> = $state({});
  olderLoading: Record<string, boolean> = $state({});
  messagesLoading: Record<string, boolean> = $state({});
  messagesError: Record<string, string> = $state({});
  /** room_id → the held window no longer reaches the live tail (the reader
   *  paged back past ROOM_WINDOW): live messages wait; "Show latest" re-reads. */
  detachedByRoom: Record<string, boolean> = $state({});
  /** Rooms whose reader loaded older history: live appends stop trimming. */
  private pagedBack = new Set<string>();
  private messageRequests = new Map<string, number>();
  private olderRequests = latestByKey<string>();
  private agentReads = latestByKey<string>();
  private agentRevision = 0;
  private detailsRequest = 0;
  private autonomyRequests = new Map<string, number>(); private delegationRequests = new Map<string, number>();
  private scheduleRequests = new Map<string, number>();
  private runRequests = new Map<string, number>();
  /** Rooms whose held feed may have a hole (a WS gap, or events skipped while
   *  the Rooms page was closed): the next {@link loadMessages} re-reads the
   *  TAIL and replaces, instead of paging forward from a stale cursor. */
  private tailReload = new Set<string>();
  private wsId = '';
  /** Workspace each list was last loaded for (a late reply for another is dropped). */
  private agentsWs = '';
  private agentsRequest = 0;
  private roomsWs = '';
  private roomsRequest = 0;
  private roomsRevision = 0;

  agent(id: string): PersonalAgent | undefined {
    return this.agents.find((a) => a.id === id);
  }

  /** The first agent flagged main (any owner). Prefer {@link primaryOf}: the
   *  daemon keeps one main agent per (workspace, owner). */
  get primary(): PersonalAgent | null {
    return this.primaryOf(undefined);
  }

  /** `me`'s main agent — the daemon scopes `primary` per (workspace, owner),
   *  so another member's main agent must not become this user's default.
   *  Ownerless (seeded) agents and an unknown `me` count as the user's own. */
  primaryOf(me: string | null | undefined): PersonalAgent | null {
    return this.agents.find((a) => this.isMain(a.id, me)) ?? null;
  }

  isMain(agentId: string, me: string | null | undefined): boolean {
    const owner = this.agent(agentId)?.created_by;
    return !!this.autonomyById[agentId]?.primary && (!me || !owner || owner === me);
  }

  /** Every thread that runs as `agentId`, newest activity first. */
  threadsOf(agentId: string, closed = true): RuntimeSession[] {
    return this.threads
      .filter((t) => personalAgentOf(t.meta) === agentId && (closed || t.status !== 'closed'))
      .sort((a, b) => PA_COLLATOR.compare(b.last_active_at, a.last_active_at));
  }

  /** Needs you (a thread waits on an approval) > working (a turn or run is going) > idle. */
  presence(agentId: string): AgentPresence {
    let working = Boolean(this.runningByAgent[agentId] || this.runsByAgent[agentId]?.some((r) => r.status === 'running'));
    for (let i = 0; i < this.threads.length; i++) {
      const t = this.threads[i];
      if (t.status === 'closed' || personalAgentOf(t.meta) !== agentId) continue;
      if (t.status === 'awaiting_permission') return 'needs_you';
      if (t.status === 'working' || t.status === 'starting') working = true;
    }
    return working ? 'working' : 'idle';
  }

  private threadsRequest = 0;
  async loadThreads(workspaceId: string): Promise<void> {
    const request = ++this.threadsRequest;
    try {
      const rows = await personalAgentsApi.threads(workspaceId);
      if (request !== this.threadsRequest || (this.wsId && this.wsId !== workspaceId)) return;
      const held = new Map(this.threads.map(t => [t.id, t]));
      const affected = new Set<string>();
      for (const row of this.threads) affected.add(personalAgentOf(row.meta) as string);
      this.threads = rows.filter(r => personalAgentOf(r.meta) !== null).map(row => {
        affected.add(personalAgentOf(row.meta) as string);
        const live = held.get(row.id);
        return live && live.last_sequence > row.last_sequence && row.status !== 'closed' ? live : row;
      });
      for (const id of affected) {
        agentRunsWorking.set(id, this.threadsOf(id, false).some((t) => t.status === 'working' || t.status === 'starting'), 'chat');
      }
    } catch {
      /* Presence and Activity fall back to idle / empty; the next event retries. */
    }
  }

  private adopting = new Map<string, RuntimeEvent>();
  /** Sessions already fetched and found not to be agent threads (bounded):
   *  ordinary Threads traffic must not re-fetch them on every event burst. */
  private notAgentThreads = new Set<string>();

  /** A runtime event (`agent_runtime_event`, routed by the mounted page):
   *  keep a known agent thread's status live; fetch a new one once (a run /
   *  delegated thread first seen through its events). */
  applyThreadEvent(ev: RuntimeEvent): void {
    const i = this.threads.findIndex((t) => t.id === ev.session_id);
    if (i < 0) {
      if (this.notAgentThreads.has(ev.session_id)) return;
      const pending = this.adopting.get(ev.session_id);
      // Retain the latest status even when the initial GET is still pending.
      if (!pending || (ev.type === 'provider_session.updated' && ev.sequence > pending.sequence)) this.adopting.set(ev.session_id, ev);
      if (pending) return;
      void personalAgentsApi
        .thread(ev.session_id)
        .then((r) => {
          if (this.wsId && r.workspace_id !== this.wsId) return;
          const agent = personalAgentOf(r.meta);
          if (!agent) {
            if (this.notAgentThreads.size >= 1000) this.notAgentThreads.clear();
            this.notAgentThreads.add(r.id);
            return;
          }
          if (!this.threads.some((t) => t.id === r.id)) this.threads = [...this.threads, r];
          const last = this.adopting.get(r.id);
          if (last) this.applyThreadEvent(last);
          agentRunsWorking.set(agent, this.threadsOf(agent, false).some(t => t.status === 'working' || t.status === 'starting'), 'chat');
        })
        .catch(() => {})
        .finally(() => this.adopting.delete(ev.session_id));
      return;
    }
    if (ev.type !== 'provider_session.updated' && ev.type !== 'provider_turn.updated') return;
    const row = this.threads[i];
    if (row.status === 'closed' || ev.sequence <= row.last_sequence) return;
    const status = ev.type === 'provider_session.updated' ? THREAD_STATUS[ev.provider_session.status] : row.status;
    const next = [...this.threads];
    next[i] = { ...row, status, last_sequence: ev.sequence, last_active_at: ev.ts };
    this.threads = next;
    const agentId = personalAgentOf(row.meta);
    if (agentId) {
      agentRunsWorking.set(agentId, this.threadsOf(agentId, false).some((t) => t.status === 'working' || t.status === 'starting'), 'chat');
    }
  }

  async loadAutonomy(agentId: string): Promise<void> {
    try {
      const request = ++this.detailsRequest;
      this.autonomyRequests.set(agentId, request);
      const a = await personalAgentsApi.autonomy(agentId);
      if (this.autonomyRequests.get(agentId) !== request) return;
      this.autonomyById = { ...this.autonomyById, [agentId]: a };
    } catch {
      /* Badges are best-effort; the Autonomy tab shows its own state. */
    }
  }

  async loadDelegations(agentId: string): Promise<void> {
    try {
      const request = ++this.detailsRequest;
      this.delegationRequests.set(agentId, request);
      const list = await personalAgentsApi.delegations(agentId);
      if (this.delegationRequests.get(agentId) !== request) return;
      this.delegationsByAgent = { ...this.delegationsByAgent, [agentId]: list };
    } catch { /* Shown as "no delegated work" until the next event retries. */ }
  }

  /** A routine whose time has come but the scheduler's minute tick hasn't
   *  started it yet (or whose finished run hasn't refreshed next_run_at) —
   *  bounded to 3 min past due so a stale next-run can't pin it. */
  startingRoutine(agentId: string, t: number): PersonalAgentSchedule | null {
    if (this.runningByAgent[agentId] || this.runsByAgent[agentId]?.some((r) => r.status === 'running')) return null;
    return (
      (this.schedulesByAgent[agentId] ?? []).find((x) => {
        if (!x.enabled || !x.next_run_at) return false;
        const due = Date.parse(x.next_run_at);
        return due <= t && t - due < 180_000;
      }) ?? null
    );
  }

  nextRunAt(agentId: string): string | null {
    const times = (this.schedulesByAgent[agentId] ?? [])
      .filter((s) => s.enabled && s.next_run_at)
      .map((s) => s.next_run_at as string)
      // A slot already passed is being run (or was missed) — not "next".
      .filter((t) => Date.parse(t) > Date.now())
      .sort();
    return times[0] ?? null;
  }

  async loadAgents(workspaceId: string): Promise<void> {
    const request = ++this.agentsRequest;
    const revision = this.agentRevision;
    const details = ++this.detailsRequest;
    const current = () => request === this.agentsRequest && this.agentsWs === workspaceId;
    if (this.agentsWs !== workspaceId) this.agents = [];
    this.wsId = workspaceId;
    this.agentsWs = workspaceId;
    this.loadingAgents = true;
    this.agentsError = null;
    try {
      const list = await personalAgentsApi.list(workspaceId, { includeDetails: true });
      if (!current()) return;
      if (revision !== this.agentRevision) return this.loadAgents(workspaceId);
      const nextSchedules = { ...this.schedulesByAgent };
      const nextAutonomy = { ...this.autonomyById };
      let hydratedSchedules = false;
      let hydratedAutonomy = false;
      this.agents = list.map((item) => {
        const { schedules, autonomy, ...agent } = item;
        // A list with details and a dedicated GET write to the same slots.
        if (schedules !== undefined && (this.scheduleRequests.get(agent.id) ?? 0) < details) {
          this.scheduleRequests.set(agent.id, details);
          this.schedulesLoading[agent.id] = false;
          delete this.schedulesError[agent.id];
          nextSchedules[agent.id] = schedules;
          hydratedSchedules = true;
        }
        if (autonomy !== undefined && (this.autonomyRequests.get(agent.id) ?? 0) < details) {
          this.autonomyRequests.set(agent.id, details);
          nextAutonomy[agent.id] = autonomy;
          hydratedAutonomy = true;
        }
        if (schedules !== undefined && autonomy !== undefined) this.staleDetails.delete(agent.id);
        return agent;
      });
      if (hydratedSchedules) this.schedulesByAgent = nextSchedules;
      if (hydratedAutonomy) this.autonomyById = nextAutonomy;
    } catch (e) {
      if (!current()) return;
      this.agentsError = loadErrorText(e);
    } finally {
      if (current()) this.loadingAgents = false;
    }
    if (!current()) return;
    // Schedules feed the rail's next-run + Routines; autonomy marks the
    // main agent. Both best-effort, and fetched only for agents not cached
    // (or marked stale): live events keep cached ones current, so a revisit
    // costs one list GET instead of 1 + 2N.
    const stale = this.staleDetails;
    const need = this.agents.filter((a) => stale.has(a.id) || !(a.id in this.schedulesByAgent) || !(a.id in this.autonomyById));
    await mapLimit(need, 2, async (a) => {
      if (!current()) return;
      const all = stale.delete(a.id);
      await Promise.all([
        all || !(a.id in this.schedulesByAgent) ? this.loadSchedules(a.id) : null,
        all || !(a.id in this.autonomyById) ? this.loadAutonomy(a.id) : null,
      ]);
    });
  }

  /** Agents whose cached schedules / autonomy may have moved while no page
   *  watched (or events were missed): the next {@link loadAgents} refetches. */
  private staleDetails = new Set<string>();

  async loadSchedules(agentId: string): Promise<void> {
    const request = ++this.detailsRequest;
    this.scheduleRequests.set(agentId, request);
    this.schedulesLoading = { ...this.schedulesLoading, [agentId]: true };
    try {
      const schedules = await personalAgentsApi.schedules(agentId);
      if (this.scheduleRequests.get(agentId) !== request) return;
      this.schedulesByAgent = { ...this.schedulesByAgent, [agentId]: schedules };
      const { [agentId]: _cleared, ...rest } = this.schedulesError;
      this.schedulesError = rest;
    } catch (e) {
      if (this.scheduleRequests.get(agentId) !== request) return;
      this.schedulesError = { ...this.schedulesError, [agentId]: loadErrorText(e) };
    } finally {
      if (this.scheduleRequests.get(agentId) === request) {
        this.schedulesLoading = { ...this.schedulesLoading, [agentId]: false };
      }
    }
  }

  async loadRuns(agentId: string): Promise<void> {
    const request = (this.runRequests.get(agentId) ?? 0) + 1;
    this.runRequests.set(agentId, request);
    try {
      const runs = await personalAgentsApi.runs(agentId);
      if (this.runRequests.get(agentId) !== request) return;
      this.runsByAgent = { ...this.runsByAgent, [agentId]: runs };
      // A run already going when this window opened counts as working too.
      const working = runs.some(r => r.status === 'running');
      this.runningByAgent[agentId] = working;
      agentRunsWorking.set(agentId, working);
      if (agentId in this.runsError) {
        const { [agentId]: _cleared, ...rest } = this.runsError;
        this.runsError = rest;
      }
    } catch (e) {
      if (this.runRequests.get(agentId) !== request) return;
      this.runsError = { ...this.runsError, [agentId]: loadErrorText(e) };
    }
  }

  async create(workspaceId: string, body: PersonalAgentInput & { name: string }): Promise<PersonalAgent> {
    const a = await personalAgentsApi.create(workspaceId, body);
    if (!this.wsId || this.wsId === workspaceId) await this.loadAgents(workspaceId);
    return a;
  }

  async update(id: string, body: PersonalAgentInput): Promise<PersonalAgent> {
    const updated = await personalAgentsApi.update(id, body);
    this.agentRevision++;
    this.agentReads.cancel(id);
    this.agents = this.agents.map((a) => (a.id === id ? updated : a));
    return updated;
  }

  async setEnabled(id: string, enabled: boolean): Promise<void> {
    await this.update(id, { enabled });
    if (enabled) await this.loadSchedules(id);
  }

  async remove(id: string): Promise<void> {
    await personalAgentsApi.remove(id);
    this.forgetAgent(id);
  }

  private forgetAgent(id: string): void {
    this.agentRevision++;
    this.agentReads.cancel(id);
    this.scheduleRequests.delete(id);
    this.autonomyRequests.delete(id); this.delegationRequests.delete(id);
    this.runRequests.delete(id);
    delete this.runningByAgent[id];
    agentRunsWorking.set(id, false);
    this.agents = this.agents.filter((a) => a.id !== id);
    const sch = { ...this.schedulesByAgent };
    delete sch[id];
    this.schedulesByAgent = sch;
    const runs = { ...this.runsByAgent };
    delete runs[id];
    this.runsByAgent = runs;
  }

  async runNow(agentId: string, scheduleId?: string): Promise<void> {
    await personalAgentsApi.run(agentId, scheduleId);
    await this.loadRuns(agentId);
  }

  async createSchedule(
    agentId: string,
    body: AgentScheduleInput & { schedule: Record<string, unknown> },
  ): Promise<void> {
    await personalAgentsApi.createSchedule(agentId, body);
    await this.loadSchedules(agentId);
  }

  async updateSchedule(agentId: string, scheduleId: string, body: AgentScheduleInput): Promise<void> {
    await personalAgentsApi.updateSchedule(scheduleId, body);
    await this.loadSchedules(agentId);
  }

  async deleteSchedule(agentId: string, scheduleId: string): Promise<void> {
    await personalAgentsApi.deleteSchedule(scheduleId);
    await this.loadSchedules(agentId);
  }

  // -- Rooms ----------------------------------------------------------------

  async loadRooms(workspaceId: string): Promise<void> {
    const revision = this.roomsRevision, request = ++this.roomsRequest;
    if (this.roomsWs !== workspaceId) this.rooms = [];
    this.wsId = workspaceId;
    this.roomsWs = workspaceId;
    this.roomsError = null;
    try {
      const rooms = await personalAgentsApi.rooms(workspaceId);
      if (request !== this.roomsRequest) return;
      // Preserve unrelated updates (e.g. a rename) without rolling back a
      // local membership change or deletion made while this list was loading.
      if (revision !== this.roomsRevision && this.wsId === workspaceId) return this.loadRooms(workspaceId);
      this.rooms = rooms;
    } catch (e) {
      if (request === this.roomsRequest) this.roomsError = loadErrorText(e);
    }
  }

  /** Re-read a loaded room list (`resource_changed` `agent_room`, events/routes/personalAgents.ts). */ refreshRooms(): Promise<void> | void { if (this.roomsWs) return this.loadRooms(this.roomsWs); }
  async createRoom(workspaceId: string, name: string): Promise<string> {
    const room = await personalAgentsApi.createRoom(workspaceId, name);
    // A late write must not switch the active list back to its originating workspace.
    if (this.wsId === workspaceId && this.roomsWs === workspaceId) await this.loadRooms(workspaceId);
    return room.id;
  }

  async renameRoom(roomId: string, name: string): Promise<void> {
    await personalAgentsApi.renameRoom(roomId, name);
    if (this.wsId) await this.loadRooms(this.wsId);
  }

  async deleteRoom(roomId: string): Promise<void> {
    await personalAgentsApi.deleteRoom(roomId);
    this.roomsRevision++;
    this.rooms = this.rooms.filter((r) => r.room.id !== roomId);
    this.invalidateFeed(roomId);
    this.tailReload.delete(roomId);
    this.pagedBack.delete(roomId);
    const msgs = { ...this.messagesByRoom };
    delete msgs[roomId];
    this.messagesByRoom = msgs;
  }

  async addMember(roomId: string, agentId: string): Promise<void> {
    await personalAgentsApi.addMember(roomId, agentId);
    this.setMembers(roomId, (m) => (m.includes(agentId) ? m : [...m, agentId]));
  }

  async removeMember(roomId: string, agentId: string): Promise<void> {
    await personalAgentsApi.removeMember(roomId, agentId);
    this.setMembers(roomId, (m) => m.filter((x) => x !== agentId));
  }

  /** Apply a membership delta locally (no full channel-list reload). */
  private setMembers(roomId: string, next: (members: string[]) => string[]): void {
    this.roomsRevision++;
    this.rooms = this.rooms.map((r) => (r.room.id === roomId ? { ...r, members: next(r.members) } : r));
  }

  private invalidateOlder(roomId: string): void {
    this.olderRequests.cancel(roomId);
    this.olderLoading[roomId] = false;
  }

  private invalidateFeed(roomId: string): void {
    this.invalidateOlder(roomId);
    this.messageRequests.set(roomId, (this.messageRequests.get(roomId) ?? 0) + 1);
    delete this.messagesLoading[roomId];
    delete this.messagesError[roomId];
  }

  /** Fetch messages after the cached cursor and append. A room with nothing
   *  cached opens on its TAIL (newest ROOM_PAGE); after that it pages
   *  forward in insertion order until a short page, bounded, and
   *  keeps only the newest ROOM_KEEP in memory. */
  async loadMessages(roomId: string): Promise<void> {
    const PAGE = ROOM_PAGE;
    const MAX_PAGES = 5;
    const request = (this.messageRequests.get(roomId) ?? 0) + 1;
    this.messageRequests.set(roomId, request);
    this.messagesLoading[roomId] = true;
    this.messagesError[roomId] = '';
    let have = this.messagesByRoom[roomId] ?? [];
    try {
      if (have.length === 0 || this.tailReload.has(roomId)) {
        this.invalidateOlder(roomId);
        const tail = await personalAgentsApi.messagesBefore(roomId, undefined, PAGE);
        if (this.messageRequests.get(roomId) !== request) return;
        this.tailReload.delete(roomId);
        this.pagedBack.delete(roomId);
        this.detachedByRoom[roomId] = false;
        this.messagesByRoom = { ...this.messagesByRoom, [roomId]: tail };
        this.olderByRoom[roomId] = tail.length >= PAGE;
        return;
      }
      for (let i = 0; i < MAX_PAGES; i++) {
        const after = have.length > 0 ? have[have.length - 1].id : undefined;
        const page = await personalAgentsApi.messages(roomId, after, PAGE);
        if (this.messageRequests.get(roomId) !== request) return;
        if (page.length === 0) break;
        have = have.concat(page);
        if (have.length > ROOM_KEEP) {
          have = have.slice(have.length - ROOM_KEEP);
          this.olderByRoom[roomId] = true;
        }
        this.messagesByRoom = { ...this.messagesByRoom, [roomId]: have };
        if (page.length < PAGE) break;
      }
    } catch (e) {
      if (this.messageRequests.get(roomId) === request) this.messagesError[roomId] = loadErrorText(e);
    } finally {
      if (this.messageRequests.get(roomId) === request) this.messagesLoading[roomId] = false;
    }
  }

  /** Page one batch of OLDER history in front of what is held ("Load older"). */
  async loadOlder(roomId: string): Promise<void> {
    const have = this.messagesByRoom[roomId] ?? [];
    if (this.olderLoading[roomId] || have.length === 0) return;
    const request = this.olderRequests.begin(roomId);
    this.olderLoading[roomId] = true;
    try {
      const page = await personalAgentsApi.messagesBefore(roomId, have[0].id, ROOM_PAGE);
      if (!request.current) return;
      const cur = this.messagesByRoom[roomId] ?? [];
      // A reset/delete in between: don't resurrect the room.
      if (cur.length === 0 || cur[0].id !== have[0].id) return;
      let next = page.concat(cur);
      this.pagedBack.add(roomId);
      // Bounded: drop the NEWEST beyond the window (never what is being read);
      // the feed then stops following the tail until "Show latest".
      if (next.length > ROOM_WINDOW) {
        next = next.slice(0, ROOM_WINDOW);
        this.detachedByRoom[roomId] = true;
        this.tailReload.add(roomId);
      }
      this.messagesByRoom = { ...this.messagesByRoom, [roomId]: next };
      this.olderByRoom[roomId] = page.length >= ROOM_PAGE;
    } catch (e) {
      if (request.current) this.messagesError[roomId] = loadErrorText(e);
    } finally {
      if (request.current) this.olderLoading[roomId] = false;
    }
  }

  async postMessage(roomId: string, text: string): Promise<void> {
    const msg = await personalAgentsApi.postMessage(roomId, text);
    // Append the stored message the POST returned — no refetch. The WS
    // broadcast of the same message dedupes by id in appendMessage. A reply
    // that isn't a message of this room falls back to the cursor fetch.
    if (msg?.room_id === roomId && typeof msg.text === 'string') this.appendMessage(msg);
    else await this.loadMessages(roomId);
  }

  /** Append one live message to a held feed (dedup by id, capped at
   *  ROOM_KEEP). A room with a fetch in flight or a suspected hole re-reads
   *  instead, so a live append never lands past a gap. A reader who paged
   *  back keeps their history: no front trim; past ROOM_WINDOW the window
   *  detaches from the tail instead. */
  private appendMessage(msg: AgentRoomMessage): void {
    const roomId = msg.room_id;
    const have = this.messagesByRoom[roomId];
    if ((!have && !this.messagesLoading[roomId]) || this.detachedByRoom[roomId]) return;
    if (this.messagesLoading[roomId] || this.tailReload.has(roomId)) {
      void this.loadMessages(roomId);
      return;
    }
    if (!have || have.some((m) => m.id === msg.id)) return;
    let next = have.concat(msg);
    if (this.pagedBack.has(roomId)) {
      if (next.length > ROOM_WINDOW) {
        this.detachedByRoom[roomId] = true;
        this.tailReload.add(roomId);
        return;
      }
    } else if (next.length > ROOM_KEEP) {
      next = next.slice(next.length - ROOM_KEEP);
      this.olderByRoom[roomId] = true;
    }
    this.messagesByRoom = { ...this.messagesByRoom, [roomId]: next };
  }

  // -- Live events ----------------------------------------------------------

  /** Mounted Personal Agents pages. Run events refetch only while one is. */
  private viewers = 0;

  /** Register a mounted page; call the returned fn on unmount. */
  watch(): () => void {
    this.viewers += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.viewers = Math.max(0, this.viewers - 1);
    };
  }

  /** Live WS tick: refresh the affected agent's runs + schedules (cursors
   *  moved) — only what is cached AND only while a page shows it (SI-10). A
   *  15-min check agent used to refetch 100 runs + schedules per run event for
   *  the app's lifetime. Off-page, both reload when the page mounts (the list
   *  load refreshes schedules; the Runs tab reloads runs). */
  applyRunEvent(ev: Extract<OttoEvent, { type: 'personal_agent_run_updated' }>): void {
    if (this.wsId && ev.workspace_id !== this.wsId) return;
    // Presence is a flag per agent — cheap, kept even with no page mounted.
    this.runningByAgent = { ...this.runningByAgent, [ev.agent_id]: ev.status === 'running' };
    if (this.viewers === 0) {
      // Its next-run moved: the next list load refetches this agent.
      if (ev.agent_id in this.schedulesByAgent) this.staleDetails.add(ev.agent_id);
      return;
    }
    if (this.runRequests.has(ev.agent_id) || ev.agent_id in this.runsByAgent) void this.loadRuns(ev.agent_id);
    if (ev.agent_id in this.schedulesByAgent) void this.loadSchedules(ev.agent_id);
  }

  /** Live WS tick: an agent, its routines or its delegations changed from
   *  any path (the UI, an agent's MCP admin / team tools). Refetch what the
   *  event names — the agent list (a new / renamed / deleted agent) is
   *  cheap and keeps the rail right even with no page mounted. */
  applyChangedEvent(ev: Extract<OttoEvent, { type: 'personal_agent_changed' }>): void {
    if (!this.wsId || ev.workspace_id !== this.wsId) return;
    const id = ev.agent_id;
    if (ev.what === 'deleted') {
      this.forgetAgent(id);
      return;
    }
    if (ev.what === 'schedules') {
      void this.loadSchedules(id);
      if (id in this.runsByAgent) void this.loadRuns(id);
      return;
    }
    if (ev.what === 'delegations') {
      void this.loadDelegations(id);
      // The other side of a hand-off is refreshed too when it is cached.
      for (const other of Object.keys(this.delegationsByAgent)) {
        if (other !== id && this.delegationsByAgent[other]?.some((d) => d.lead_agent_id === id || d.member_agent_id === id)) {
          void this.loadDelegations(other);
        }
      }
      return;
    }
    // "agent": a create, edit or autonomy save — refetch THAT agent only.
    const read = this.agentReads.begin(id);
    void personalAgentsApi
      .get(id)
      .then(async (a) => {
        if (!read.current || a.workspace_id !== this.wsId) return;
        this.agentRevision++;
        const known = this.agent(id);
        this.agents = known ? this.agents.map((x) => (x.id === id ? a : x)) : [...this.agents, a];
        if (!known || (!known.enabled && a.enabled)) void this.loadSchedules(id);
        await this.loadAutonomy(id);
        if (read.current && this.autonomyById[id]?.primary) this.clearOtherPrimaries(a);
      })
      .catch(() => {});
  }

  /** Becoming the main agent cleared the flag on the owner's other agents
   *  server-side (per workspace + owner): mirror it locally, no refetch. */
  clearOtherPrimaries(main: Pick<PersonalAgent, 'id' | 'created_by'>): void {
    const owner = main.created_by ?? null;
    let next: Record<string, PersonalAgentAutonomy> | null = null;
    for (const [k, v] of Object.entries(this.autonomyById)) {
      if (k === main.id || !v.primary || (this.agent(k)?.created_by ?? null) !== owner) continue;
      next ??= { ...this.autonomyById };
      next[k] = { ...v, primary: false };
    }
    if (next) this.autonomyById = next;
  }

  /** Mounted Rooms views. Room events touch message feeds only while one is. */
  private roomViewers = 0;
  /** The room the Rooms view shows (kept across unmount; others are evicted). */
  private activeRoom: string | null = null;

  /** Register a mounted Rooms view; call the returned fn on unmount. The last
   *  view leaving evicts every held feed but the selected room's, and marks
   *  that one for a tail re-read (events stop applying while it's closed). */
  watchRooms(): () => void {
    this.roomViewers += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.roomViewers = Math.max(0, this.roomViewers - 1);
      if (this.roomViewers > 0) return;
      for (const [id, pending] of Object.entries(this.messagesLoading)) if (pending) this.invalidateFeed(id);
      for (const [id, pending] of Object.entries(this.olderLoading)) if (pending) this.invalidateOlder(id);
      const keep = this.activeRoom;
      const kept: Record<string, AgentRoomMessage[]> = {};
      if (keep && this.messagesByRoom[keep]) {
        kept[keep] = this.messagesByRoom[keep];
        this.tailReload.add(keep);
      }
      this.messagesByRoom = kept;
    };
  }

  /** The Rooms view's selection (see {@link watchRooms}). */
  setActiveRoom(roomId: string | null): void {
    this.activeRoom = roomId;
  }

  /** Events were missed (WS reconnect / lag): held feeds may have holes. The
   *  shown room re-reads its tail now; the rest on their next open. */
  resyncRooms(): void {
    // Agents' schedules / autonomy may have moved too: refetch them on the
    // next list load (now, if a page shows them).
    for (const id of Object.keys(this.schedulesByAgent)) this.staleDetails.add(id);
    if (this.viewers > 0 && this.agentsWs) {
      void this.loadAgents(this.agentsWs);
      void this.loadThreads(this.agentsWs);
      // A missed completion would leave both the rail and status bar busy.
      const active = this.agents.filter(a => this.runRequests.has(a.id) || this.runningByAgent[a.id] || a.id in this.runsByAgent);
      const workspace = this.agentsWs;
      void mapLimit(active, 2, async a => {
        if (this.viewers && this.agentsWs === workspace) await this.loadRuns(a.id);
      });
    }
    for (const id of Object.keys(this.messagesByRoom)) this.tailReload.add(id);
    if (this.roomViewers > 0 && this.activeRoom && (this.activeRoom in this.messagesByRoom || this.messagesLoading[this.activeRoom])) {
      void this.loadMessages(this.activeRoom);
    }
  }

  /** Live WS tick. The event carries the whole message: an open Rooms view
   *  appends it to a held feed with no GET (R3); with no Rooms view mounted,
   *  or for a room never opened, only the list's activity line moves (R2). */
  applyRoomEvent(ev: Extract<OttoEvent, { type: 'agent_room_message' }>): void {
    if (this.wsId && ev.workspace_id !== this.wsId) return;
    // Keep the rooms list's activity line current without a list reload
    // (one event per persisted message, so the count stays exact).
    const r = this.rooms.find((x) => x.room.id === ev.room_id);
    if (r) {
      const updated = { ...r, message_count: (r.message_count ?? 0) + 1, last_message_at: ev.created_at ?? new Date().toISOString() };
      this.rooms = this.rooms.map(row => row === r ? updated : row);
    }
    if (this.roomViewers === 0 || (!(ev.room_id in this.messagesByRoom) && !this.messagesLoading[ev.room_id])) return;
    // An older daemon sends ids only — fall back to the cursor fetch.
    if (typeof ev.text !== 'string' || !ev.created_at) {
      void this.loadMessages(ev.room_id);
      return;
    }
    this.appendMessage({
      id: ev.message_id,
      room_id: ev.room_id,
      author_kind: ev.author_kind === 'agent' ? 'agent' : 'user',
      author_id: ev.author_id,
      text: ev.text,
      created_at: ev.created_at,
    });
  }
}

export const personalAgents = new PersonalAgentsStore();
// Routed by `peek()` in lib/events.svelte.ts (perf G2): let it see this store
// however it was first imported.
announceModule('personalAgents', personalAgents);
