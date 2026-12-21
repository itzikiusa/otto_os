import type { AgentRoomMessage, PersonalAgentRun } from '../../lib/api/types';

type ResultStatus = 'done' | 'partial' | 'blocked';
export interface ChannelRequest {
  message: AgentRoomMessage;
  recipient: string;
  task: string;
  result?: { status: ResultStatus; text: string; message: AgentRoomMessage };
}

export function addressedText(agentId: string, draft: string): string {
  return agentId ? `[request:${agentId}] ${draft.trim()}` : draft.trim();
}

/** Only the named agent in the original channel can answer. Keep the
 * first answer even if a channel retries a late delivery. */
export function channelReview(room: string, messages: readonly AgentRoomMessage[]) {
  const requests = new Map<string, ChannelRequest>();
  const replies = new Map<string, ChannelRequest>();
  const chain: string[] = [];
  for (const message of messages) {
    if (message.room_id !== room) continue;
    if (message.author_kind === 'user') chain.length = 0;
    else if (chain.length < 6) chain.push(message.author_id);
    const request = /^\[request:([\w-]+)\]\s+([\s\S]+)$/.exec(message.text);
    if (request) {
      requests.set(message.id, { message, recipient: request[1], task: request[2] });
      continue;
    }
    const result = /^\[result:([\w-]+)\]\s+(done|partial|blocked)\b[\s:,.–—-]+([\s\S]+)$/i.exec(message.text);
    if (!result || message.author_kind !== 'agent') continue;
    const original = requests.get(result[1]);
    if (!original || original.result || original.recipient !== message.author_id) continue;
    original.result = { status: result[2].toLowerCase() as ResultStatus, text: result[3], message };
    replies.set(message.id, original);
  }
  const pending = new Map<string, ChannelRequest[]>();
  for (const request of requests.values()) {
    if (request.result) continue;
    const group = pending.get(request.recipient) ?? [];
    group.push(request);
    pending.set(request.recipient, group);
  }
  return { requests, replies, pending, chain };
}

/** Use durable IDs, never a shared label, to group manual and scheduled runs. */
export function objectiveGroups(runs: readonly PersonalAgentRun[], agentId: string) {
  const groups = new Map<string, PersonalAgentRun[]>();
  for (const run of runs) {
    if (run.agent_id !== agentId) continue;
    const key = run.goal_id ? `goal:${run.goal_id}` : run.schedule_id ? `routine:${run.schedule_id}` : 'manual';
    const group = groups.get(key) ?? [];
    group.push(run);
    groups.set(key, group);
  }
  return groups;
}
