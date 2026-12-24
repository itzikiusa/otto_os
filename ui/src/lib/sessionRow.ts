// What a session row says besides its title and status word: the icon at its
// start, the few words after the status ("Working: running tests") and the
// name of the workspace it is listed under. Shared
// by the Agents list and the Threads list, so a session reads the same in
// both. Pure (unit/sessionRow.test.ts).
import type { SessionLike } from './status';
import { formatTime } from './intlCache.ts';
import { SCRATCH_ID } from './stores/sessionBuckets.ts';

/** The workspace a session is listed under. A scratch session has none. */
export function sessionWorkspaceName(id: string | null | undefined, workspaces: ReadonlyMap<string, { name: string }>): string {
  return !id || id === SCRATCH_ID ? 'No workspace' : (workspaces.get(id)?.name ?? 'Workspace');
}

/** A terminal or a conversation; a bell while it waits for a person. */
export function sessionRowIcon(chat: boolean, needsYou: boolean): 'bell' | 'comment' | 'terminal' {
  return needsYou ? 'bell' : chat ? 'comment' : 'terminal';
}

/** "5m" → "5m ago", "now" → "just now"; a date stays as it is. */
export function agoText(rel: string): string {
  if (rel === 'now') return 'just now';
  return /^\d+[a-z]+$/.test(rel) ? `${rel} ago` : rel;
}

/** Continues a line, so a task title loses its capital. An acronym keeps it. */
function midSentence(text: string): string {
  const line = text.trim().replace(/\s+/g, ' ');
  return /^\p{Lu}(\p{Ll}|\s)/u.test(line) ? line[0].toLowerCase() + line.slice(1) : line;
}

/** "3 min", "1 h 5 min"; '' under a minute. */
export function spanText(ms: number): string {
  const min = Math.floor(ms / 60_000);
  if (!(min >= 1)) return '';
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  return h < 24 ? `${h} h${min % 60 ? ` ${min % 60} min` : ''}` : `${Math.floor(h / 24)} d`;
}

const clockToday = (iso: string, now: number): string | null => {
  const ms = Date.parse(iso);
  return Number.isFinite(ms) && new Date(ms).toDateString() === new Date(now).toDateString()
    ? formatTime(ms, { hour: '2-digit', minute: '2-digit' })
    : null;
};

/** The time of day when it was today ("07:08"), else its age. */
export function clockOrAgo(iso: string, now: number, age: (iso: string) => string): string {
  return iso ? clockToday(iso, now) ?? agoText(age(iso)) : '';
}

/** How long a quiet session has been so: "since 07:08", "2d ago". */
export function sinceText(iso: string, now: number, age: (iso: string) => string): string {
  if (!iso) return '';
  const clock = clockToday(iso, now);
  return clock ? `since ${clock}` : agoText(age(iso));
}

/** One pending request of a thread, as its provider sent it. */
export interface WaitingRequest {
  /** `RequestKind` (command, file_change, question …). */
  kind: string;
  /** The command, file or tool it asks for. */
  prompt?: string | null;
  /** The question's own words. */
  question?: string | null;
}

const firstLine = (text: string | null | undefined, max = 80): string => {
  const line = (text ?? '').trim().split('\n')[0].trim();
  return line.length > max ? `${line.slice(0, max - 1).trimEnd()}…` : line;
};

/**
 * What a waiting session or thread wants, for the end of its row ("Needs you:
 * keep the old chip?", "Approval: wants to run git push"). The one sentence
 * Agents, Threads and Home use. `request`: the thread's oldest pending request
 * when it is known (threadInbox.svelte.ts `requestOf`). A terminal agent's
 * permission dialog is only read from its screen, so its text is never quoted.
 * Null: nobody said what it wants.
 */
export function sessionWants(session: SessionLike | null | undefined, request: WaitingRequest | null = null): string | null {
  if (request) {
    const what = firstLine(request.prompt);
    switch (request.kind) {
      case 'question':
      case 'mcp_elicitation':
        return request.question?.trim() ? midSentence(request.question) : 'asks you a question';
      case 'command':
        // Without a command the daemon sends its own title as the prompt.
        return what && what !== 'Run command' ? `wants to run ${what}` : 'wants to run a command';
      case 'file_change':
        return 'wants to edit files';
      case 'file_read':
        return 'wants to read a file';
      case 'tool':
        return what ? `wants to ${what}` : 'wants to use a tool';
      default:
        return 'asks for permission';
    }
  }
  const waiting = session?.waiting;
  if (waiting?.kind === 'question') return waiting.text?.trim() ? midSentence(waiting.text) : null;
  return waiting?.kind === 'approval' ? 'asks for permission' : null;
}

/** What a structured thread does right now, from its open turn item. Null for
 *  an item that says nothing about the work. */
export function workingOn(item: { type: string; input?: unknown; streaming?: boolean; description?: string }): string | null {
  switch (item.type) {
    case 'command_execution': {
      const command = typeof item.input === 'string' ? firstLine(item.input, 60) : '';
      return command ? `running ${command}` : 'running a command';
    }
    case 'file_change': return 'editing files';
    case 'web_search': return 'searching the web';
    case 'dynamic_tool': return 'using a tool';
    case 'subagent': return 'waiting for a subagent';
    case 'reasoning': return 'thinking';
    case 'assistant_message': return 'writing the answer';
    default: return null;
  }
}

const joined = (...parts: (string | null | undefined)[]): string | null => parts.filter(Boolean).join(', ') || null;

/** Whether an idle session is known to have finished a turn: a structured
 *  thread says so, and an agent that reports its turns has worked since it
 *  started. Anything else only went quiet. */
function finishedTurn(session: SessionLike & { created_at?: string; last_active_at?: string }): boolean {
  if (session.meta?.last_turn_status === 'completed') return true;
  return session.status_source === 'turns'
    && Date.parse(session.last_active_at ?? '') - Date.parse(session.created_at ?? '') >= 60_000;
}

/** The words after the status: what it wants, what it works on and for how
 *  long, or when and how it finished. Null when nothing more is known (the row
 *  then says where). `lastActive` is ready to read: "5m", "2h ago", "07:08". */
export function sessionDetail(
  session: SessionLike,
  state: 'needs' | 'working' | 'done' | 'failed' | 'other',
  { task = null, lastActive = '', workedMs = 0, request = null }: {
    task?: string | null; lastActive?: string; workedMs?: number; request?: WaitingRequest | null;
  } = {},
): string | null {
  if (state === 'needs') return sessionWants(session, request);
  if (state === 'working') {
    const agents = session.working_agents ?? 0;
    const what = task?.trim() ? midSentence(task)
      : agents > 0 ? `${agents} ${agents === 1 ? 'agent' : 'agents'} running`
        : session.waits_for_command ? 'its own command is running' : null;
    return joined(what, spanText(workedMs));
  }
  if (state === 'failed') {
    const why = session.meta?.last_error_class;
    return joined(why === 'usage_limit' ? 'usage ran out' : why === 'auth' ? 'the agent isn’t signed in' : null, lastActive && agoText(lastActive));
  }
  return lastActive && (state === 'done' || finishedTurn(session)) ? `finished ${agoText(lastActive)}` : null;
}
