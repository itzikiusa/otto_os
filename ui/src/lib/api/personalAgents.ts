// Personal Agents API client — thin typed wrappers over the generic `api`
// helper. Mirrors docs/contracts/api.md (## Personal Agents + ### Agent rooms).

import { api } from './client';
import type {
  AgentRoom,
  AgentRoomMessage,
  AgentRoomWithMembers,
  PersonalAgent,
  PersonalAgentListItem,
  PersonalAgentActivity,
  PersonalAgentAutonomy,
  PersonalAgentDelegation,
  PersonalAgentDocument,
  PersonalAgentInstructionsProposal,
  PersonalAgentRoutines,
  PersonalAgentMemories,
  PersonalAgentPermission,
  PersonalAgentRun,
  PersonalAgentSchedule,
  RuntimeSession,
  SavePersonalAgentAutonomyReq,
} from './types';

export interface PersonalAgentInput {
  name?: string;
  avatar?: string;
  soul_md?: string;
  provider?: string;
  model?: string;
  cwd?: string;
  browser?: boolean;
  delivery?: Record<string, unknown>;
  enabled?: boolean;
  /** Create only: make it the workspace's main agent. */
  primary?: boolean;
}

export interface AgentScheduleInput {
  /** Create retries with the same key return the original schedule. */
  idempotency_key?: string;
  schedule?: Record<string, unknown>;
  timezone?: string;
  directive?: string;
  enabled?: boolean;
  /** The schedule's own permission set (default `directed`). */
  permission?: PersonalAgentPermission;
}

const enc = encodeURIComponent;

export const personalAgentsApi = {
  list: (ws: string, opts?: { includeDetails?: boolean }) =>
    api.get<PersonalAgentListItem[]>(
      `/workspaces/${enc(ws)}/personal-agents${opts?.includeDetails ? '?include_details=true' : ''}`,
    ),
  create: (ws: string, body: PersonalAgentInput & { name: string }) =>
    api.post<PersonalAgent>(`/workspaces/${enc(ws)}/personal-agents`, body),
  get: (id: string) => api.get<PersonalAgent>(`/personal-agents/${enc(id)}`),
  update: (id: string, body: PersonalAgentInput) =>
    api.patch<PersonalAgent>(`/personal-agents/${enc(id)}`, body),
  remove: (id: string) => api.del<{ ok: boolean }>(`/personal-agents/${enc(id)}`),

  schedules: (agentId: string) =>
    api.get<PersonalAgentSchedule[]>(`/personal-agents/${enc(agentId)}/schedules`),
  createSchedule: (agentId: string, body: AgentScheduleInput & { schedule: Record<string, unknown> }) =>
    api.post<PersonalAgentSchedule>(`/personal-agents/${enc(agentId)}/schedules`, body),
  updateSchedule: (scheduleId: string, body: AgentScheduleInput) =>
    api.patch<PersonalAgentSchedule>(`/personal-agents/schedules/${enc(scheduleId)}`, body),
  deleteSchedule: (scheduleId: string) =>
    api.del<{ ok: boolean }>(`/personal-agents/schedules/${enc(scheduleId)}`),

  /** Manual fire — never moves a schedule cursor. `scheduleId` picks a directive. */
  run: (agentId: string, scheduleId?: string) =>
    api.post<PersonalAgentRun>(
      `/personal-agents/${enc(agentId)}/run`,
      scheduleId ? { schedule_id: scheduleId } : {},
    ),
  runs: (agentId: string) => api.get<PersonalAgentRun[]>(`/personal-agents/${enc(agentId)}/runs`),
  /** Its routines with their next runs and the user's timezone. */
  routines: (agentId: string) => api.get<PersonalAgentRoutines>(`/personal-agents/${enc(agentId)}/routines`),
  /** Personality preset (tone only) and/or the user's own words (owner-only). */
  setPersonality: (agentId: string, body: { preset?: string; note?: string }) =>
    api.put<{ personality: { preset: string; note: string } }>(`/personal-agents/${enc(agentId)}/personality`, body),
  proposal: (agentId: string) =>
    api.get<PersonalAgentInstructionsProposal>(`/personal-agents/${enc(agentId)}/instructions-proposal`),
  /** Apply the agent's proposed instructions (optionally edited first). Owner-only. */
  applyProposal: (agentId: string, proposalId: string, text?: string) =>
    api.post<{ ok: boolean; soul_md: string }>(`/personal-agents/${enc(agentId)}/instructions-proposal/apply`, { proposal_id: proposalId, text }),
  dismissProposal: (agentId: string) =>
    api.post<{ ok: boolean }>(`/personal-agents/${enc(agentId)}/instructions-proposal/dismiss`, {}),
  /** Restore the instructions the last applied proposal replaced. Owner-only. */
  undoInstructions: (agentId: string) =>
    api.post<{ ok: boolean; soul_md: string }>(`/personal-agents/${enc(agentId)}/instructions/undo`, {}),
  /** The workspace's structured-runtime threads (the store keeps the
   *  personal-agent ones: chats, runs, delegated work). */
  threads: (ws: string) => api.get<RuntimeSession[]>(`/workspaces/${enc(ws)}/runtime-sessions`),
  thread: (id: string) => api.get<RuntimeSession>(`/runtime-sessions/${enc(id)}`),
  /** Hand-offs this agent led or worked, newest first, with live status. */
  delegations: (agentId: string) =>
    api.get<PersonalAgentDelegation[]>(`/personal-agents/${enc(agentId)}/delegations`),
  /** Stop a running run (its session is killed; it settles `canceled`). */
  cancelRun: (runId: string) => api.post<{ ok: boolean }>(`/personal-agents/runs/${enc(runId)}/cancel`, {}),
  /** The stored report path for a run (fetched as text/markdown via authedText). */
  reportPath: (runId: string) => `/personal-agents/runs/${enc(runId)}/report`,

  /** Return (creating if absent or dead) the agent's single chat: a Threads
   *  thread (`runtime: true`) for a structured-runtime provider, else a
   *  terminal session. */
  chatSession: (agentId: string) =>
    api.post<{ session_id: string; created: boolean; runtime?: boolean }>(`/personal-agents/${enc(agentId)}/chat-session`, {}),

  document: (agentId: string, kind: 'memory' | 'context') =>
    api.get<PersonalAgentDocument>(`/personal-agents/${enc(agentId)}/${kind}`),
  saveDocument: (agentId: string, kind: 'memory' | 'context', body: { content: string; version: string }) =>
    api.put<PersonalAgentDocument>(`/personal-agents/${enc(agentId)}/${kind}`, body),

  // -- Autonomy (modes, goals, rules, primary), activity, memory inspector --
  autonomy: (agentId: string) =>
    api.get<PersonalAgentAutonomy>(`/personal-agents/${enc(agentId)}/autonomy`),
  saveAutonomy: (agentId: string, body: SavePersonalAgentAutonomyReq) =>
    api.put<PersonalAgentAutonomy>(`/personal-agents/${enc(agentId)}/autonomy`, body),
  /** Work a standing goal now (a proactive, read-only run). */
  runGoal: (agentId: string, goalId: string) =>
    api.post<PersonalAgentRun>(`/personal-agents/${enc(agentId)}/goals/${enc(goalId)}/run`, {}),
  /** `afterSeq`: only ring entries newer than this cursor (`epoch`: the
   *  daemon boot id it came with); `runs: false` leaves the run history out
   *  (`runs: null`). */
  activity: (
    agentId: string,
    opts: { afterSeq?: number; epoch?: string; runs?: boolean } = {},
  ) => {
    const q = new URLSearchParams();
    if (opts.afterSeq !== undefined) q.set('after_seq', String(opts.afterSeq));
    if (opts.epoch) q.set('epoch', opts.epoch);
    if (opts.runs === false) q.set('runs', 'false');
    const qs = q.toString();
    return api.get<PersonalAgentActivity>(`/personal-agents/${enc(agentId)}/activity${qs ? `?${qs}` : ''}`);
  },
  roomMemories: (agentId: string, roomId: string) =>
    api.get<PersonalAgentMemories>(`/personal-agents/${enc(agentId)}/memories?room_id=${enc(roomId)}`),
  memories: (agentId: string) =>
    api.get<PersonalAgentMemories>(`/personal-agents/${enc(agentId)}/memories`),
  /** Edit (`text`) or forget (`text: null`) one memory item. */
  editMemory: (
    agentId: string,
    body: { version: string; line: number; raw: string; text: string | null },
  ) => api.post<PersonalAgentMemories>(`/personal-agents/${enc(agentId)}/memories/edit`, body),
  /** Forget everything the agent learned and did (`confirm` = the agent's name). */
  reset: (agentId: string, confirm: string) =>
    api.post<{ ok: boolean }>(`/personal-agents/${enc(agentId)}/reset`, { confirm }),

  // -- Rooms ---------------------------------------------------------------
  rooms: (ws: string) => api.get<AgentRoomWithMembers[]>(`/workspaces/${enc(ws)}/agent-rooms`),
  createRoom: (ws: string, name: string) =>
    api.post<AgentRoom>(`/workspaces/${enc(ws)}/agent-rooms`, { name }),
  getRoom: (id: string) => api.get<Pick<AgentRoomWithMembers, 'room' | 'members'>>(`/agent-rooms/${enc(id)}`),
  renameRoom: (id: string, name: string) => api.patch<AgentRoom>(`/agent-rooms/${enc(id)}`, { name }),
  deleteRoom: (id: string) => api.del<{ ok: boolean }>(`/agent-rooms/${enc(id)}`),
  addMember: (roomId: string, agentId: string) =>
    api.post<{ ok: boolean }>(`/agent-rooms/${enc(roomId)}/members`, { agent_id: agentId }),
  removeMember: (roomId: string, agentId: string) =>
    api.del<{ ok: boolean }>(`/agent-rooms/${enc(roomId)}/members/${enc(agentId)}`),
  /** Chronological page: messages with `id > after`, oldest first (ULID ids). */
  messages: (roomId: string, after?: string, limit = 200) => {
    const q = new URLSearchParams();
    if (after) q.set('after', after);
    q.set('limit', String(limit));
    return api.get<AgentRoomMessage[]>(`/agent-rooms/${enc(roomId)}/messages?${q}`);
  },
  /** Backwards page, oldest first: the `limit` messages before `before`, or
   *  the room's newest `limit` when `before` is omitted (`tail=true`). */
  messagesBefore: (roomId: string, before?: string, limit = 200) => {
    const q = new URLSearchParams();
    if (before) q.set('before', before);
    else q.set('tail', 'true');
    q.set('limit', String(limit));
    return api.get<AgentRoomMessage[]>(`/agent-rooms/${enc(roomId)}/messages?${q}`);
  },
  /** A user post (no session_id — agent posts go through the room MCP tools). */
  postMessage: (roomId: string, text: string, members?: string[]) =>
    api.post<AgentRoomMessage>(`/agent-rooms/${enc(roomId)}/messages`, { text, expected_members: members }),
};
