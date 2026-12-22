// Every subagent, linked child thread, and background task of a runtime thread,
// for the strip above the composer (RuntimeQueueBar) and Thread details'
// "Agents & tasks" (ThreadAgentsTasks.svelte). Built from the projection:
// running background tasks merged with their TurnItem (subagent cards, command
// executions, scheduled timers), settled subagent/notice items, and linked
// child threads (`parent_id === sessionId`). Pure (unit/threadsAgentTasks.test.ts).
import type {
  BackgroundTask,
  RuntimeSessionStatus,
  RuntimeTurnOutcome,
  TurnItem,
  TurnItemStatus,
} from '../../../lib/api/types';
import { plural } from '../../../lib/plural.ts';
import { getItemsDelta, getItemsRev, getItemsTaskRev } from './projection.ts';
import { subagentChildren, workLabel } from './timeline.ts';
import { perfCount } from '../../../lib/perfCount.ts';

/** `needs-you`: a linked child thread waits on a person (an approval, a
 *  question, a secret) — still active, listed with the running ones. */
export type AgentTaskStatus = 'queued' | 'running' | 'needs-you' | 'done' | 'failed' | 'stopped';

/** Still going (running or waiting on a person): the strip's and the running list's rows. */
export const isActiveTask = (t: Pick<AgentTask, 'status'>): boolean => t.status === 'running' || t.status === 'needs-you' || t.status === 'queued';

export interface LinkedChildThreadSummary {
  id: string;
  title: string;
  provider: string;
  model: string | null;
  status: RuntimeSessionStatus;
  createdAt: string;
  updatedAt: string;
  /** Latest activity summary from the child thread's projection when loaded. */
  stepSummary?: string | null;
  /** How its latest turn ended (`RuntimeSession.last_turn_status`, or the
   *  loaded projection's latest turn); absent = unknown. */
  lastTurnStatus?: RuntimeTurnOutcome | null;
}

export interface AgentTask {
  id: string;
  /** `agent`, `command`, `timer`, `thread`, or the provider's own task type. */
  kind: string;
  label: string;
  status: AgentTaskStatus;
  background: boolean;
  startedAt: string | null;
  endedAt: string | null;
  /** Linked TurnItem id (subagent card, command_execution, or dynamic_tool). */
  itemId: string | null;
  /** Linked child RuntimeSession id (`otto.thread_open` / `Delegate to…`). */
  childSessionId: string | null;
  /** The provider's task id (a Claude background command's output file). */
  taskId: string | null;
  /** Live 1-line summary of what the agent or task is currently doing / produced. */
  stepSummary: string | null;
  /** Subagent type or provider/model badge text. */
  sublabel: string | null;
  /** Prompt, command, or timer instruction when available. */
  prompt: string | null;
  /** Live stdout/stderr tail or final output when available. */
  output: string | null;
  /** Error text when failed. */
  error: string | null;
  /** Number of tool steps executed by a subagent. */
  toolUses: number;
  /** Whether full TurnItem details were omitted and can be loaded on expand. */
  detailOmitted: boolean;
  /** The daemon's background task id when the row is one of the thread's
   *  running background tasks: what `POST …/tasks/{task_id}/stop` stops.
   *  Absent = no per-task stop (a turn's own subagent, a swarm member). */
  stopId?: string | null;
  /** The daemon is stopping it / its last stop failed (newer daemons). */
  stopping?: boolean;
  stopError?: string | null;
}

export interface AgentTasksOptions {
  /** Live `command_output.delta` buffers keyed by TurnItem id. */
  output?: Readonly<Record<string, string>>;
  /** Linked child runtime threads (`parent_id === sessionId`). */
  childThreads?: readonly LinkedChildThreadSummary[];
}

export interface AgentTasks {
  /** Oldest first. */
  running: AgentTask[];
  /** Newest first. */
  finished: AgentTask[];
}

function statusOf(s: TurnItemStatus): AgentTaskStatus {
  if (s === 'waiting') return 'needs-you';
  if (s === 'completed') return 'done';
  if (s === 'failed') return 'failed';
  if (s === 'cancelled' || s === 'interrupted') return 'stopped';
  return 'running';
}

function noticeStatusOf(verb: string, fallback: TurnItemStatus): AgentTaskStatus {
  if (verb === 'finished') return 'done';
  if (verb === 'failed') return 'failed';
  if (verb === 'stopped') return 'stopped';
  return statusOf(fallback);
}

/** A linked child thread's row: a waiting request needs you, a turn runs,
 *  else how its last turn ended — a closed child
 *  whose last turn finished is done, any other closed one stopped. */
export function childThreadStatusOf(s: RuntimeSessionStatus, lastTurn?: RuntimeTurnOutcome | null): AgentTaskStatus {
  if (s === 'awaiting_permission') return 'needs-you';
  if (s === 'working' || s === 'starting') return 'running';
  if (lastTurn === 'failed') return 'failed';
  if (lastTurn === 'interrupted' || (s === 'closed' && lastTurn !== 'completed')) return 'stopped';
  return 'done';
}

const firstLine = (raw: string | null | undefined): string | null => {
  if (!raw) return null;
  let start = 0;
  const len = raw.length;
  while (start < len) {
    const nl = raw.indexOf('\n', start);
    const end = nl === -1 ? len : nl;
    const t = raw.slice(start, end).trim();
    if (t) return t;
    start = end + 1;
  }
  return null;
};

const lastLine = (raw: string | null | undefined): string | null => {
  if (!raw) return null;
  let end = raw.length;
  while (end > 0) {
    const start = raw.lastIndexOf('\n', end - 1) + 1;
    const t = raw.slice(start, end).trim();
    if (t) return t.length > 140 ? `${t.slice(0, 139)}…` : t;
    end = start - 1;
  }
  return null;
};

/** Matches `Background (command|agent|timer) (finished|failed|stopped): <label>`. */
/** Claude's launch result: "Command running in background with ID: <task>. …". */
const LAUNCHED = /background with ID: ([A-Za-z0-9_-]+)/;
const BG_NOTICE = /^Background (command|agent|timer) (finished|failed|stopped): (.+)$/s;
/** Matches one-shot `Timer (<seconds>s): ...` labels emitted by ACP `schedule`. */
const ONESHOT_TIMER = /^Timer \((\d+)s\):/;
/** Top-level `dynamic_tool` calls that spawn a subagent when no `subagent` card exists. */
const SUBAGENT_DYNAMIC_TOOLS = new Set([
  'invoke_subagent',
  'delegate_to_agent',
  'otto_personal_agent_delegate',
  'mcp__otto__otto_personal_agent_delegate',
  'mcp_otto_otto_personal_agent_delegate',
]);

function subagentFields(
  item: Extract<TurnItem, { type: 'subagent' }>,
  children: readonly TurnItem[],
  status: AgentTaskStatus,
): Pick<
  AgentTask,
  'sublabel' | 'prompt' | 'output' | 'error' | 'toolUses' | 'stepSummary' | 'detailOmitted'
> {
  const name = item.description ?? item.title ?? item.subagent_type ?? 'Subagent';
  const sublabel = item.subagent_type && item.subagent_type !== name ? item.subagent_type : null;
  const childWorkCount = children.filter(
    (c) => c.type !== 'assistant_message' && c.type !== 'reasoning',
  ).length;
  const toolUses = Math.max(item.tool_uses ?? 0, childWorkCount);
  const steps = toolUses > 0 ? plural(toolUses, 'step') : null;
  const lastChild = children.findLast((c) => c.type !== 'assistant_message');
  const lastStep = item.last_tool ?? (lastChild ? workLabel(lastChild) : null);
  const stepSummary =
    status === 'running'
      ? [steps, lastStep ? `last: ${lastStep}` : null].filter(Boolean).join(' · ') ||
        (children.length > 0 ? workLabel(children[children.length - 1]) : null)
      : firstLine(item.error ?? item.output) ?? steps;
  return {
    sublabel,
    prompt: item.prompt ?? null,
    output: item.output ?? null,
    error: item.error ?? null,
    toolUses,
    stepSummary,
    detailOmitted: Boolean(item.detail_omitted),
  };
}

function toolFields(
  item: TurnItem | undefined,
  liveOut: string | undefined,
): Pick<
  AgentTask,
  'sublabel' | 'prompt' | 'output' | 'error' | 'toolUses' | 'stepSummary' | 'detailOmitted'
> {
  if (!item) {
    return {
      sublabel: null,
      prompt: null,
      output: liveOut ?? null,
      error: null,
      toolUses: 0,
      stepSummary: lastLine(liveOut),
      detailOmitted: false,
    };
  }
  if (item.type === 'command_execution') {
    const out = liveOut || item.output || null;
    return {
      sublabel: item.exit_code != null ? `exit ${item.exit_code}` : null,
      prompt: item.input || null,
      output: out,
      error: item.error ?? null,
      toolUses: 0,
      stepSummary: lastLine(item.error ?? out),
      detailOmitted: Boolean(item.detail_omitted),
    };
  }
  if (item.type === 'dynamic_tool') {
    const inp = (item.input && typeof item.input === 'object' ? item.input : {}) as Record<
      string,
      unknown
    >;
    const prompt =
      [inp.Prompt, inp.prompt, inp.CommandLine, inp.command, inp.description].find(
        (v): v is string => typeof v === 'string' && v.trim() !== '',
      ) ?? null;
    const out = liveOut || item.output || null;
    return {
      sublabel: item.tool_name || null,
      prompt,
      output: out,
      error: item.error ?? null,
      toolUses: 0,
      stepSummary: lastLine(item.error ?? out),
      detailOmitted: Boolean(item.detail_omitted),
    };
  }
  const itemErr =
    'error' in item && typeof item.error === 'string'
      ? item.error
      : item.type === 'error'
        ? item.failure.message
        : null;
  return {
    sublabel: null,
    prompt: null,
    output: liveOut ?? null,
    error: itemErr,
    toolUses: 0,
    stepSummary: lastLine(itemErr ?? liveOut),
    detailOmitted: Boolean(item.detail_omitted),
  };
}

function stopFields(b: BackgroundTask): Pick<AgentTask, 'stopId' | 'stopping' | 'stopError'> {
  return { stopId: b.id, stopping: Boolean(b.stopping), stopError: b.stop_error ?? null };
}

export function agentTasks(
  items: readonly TurnItem[],
  background: readonly BackgroundTask[],
  opts: AgentTasksOptions = {},
): AgentTasks {
  perfCount('agentTasks');
  const outputMap = opts.output ?? {};
  const itemsById = new Map<string, TurnItem>();
  const openByLabel = new Map<string, TurnItem[]>();
  const linkedIds = new Set(background.map((b) => b.item_id ?? b.id));
  let latestActivityMs = 0;
  const settledNotices: {
    id: string;
    taskId: string | null;
    kind: string;
    label: string;
    status: AgentTaskStatus;
    endedAt: string | null;
  }[] = [];

  for (let idx = 0; idx < items.length; idx++) {
    const i = items[idx];
    itemsById.set(i.id, i);
    // Older providers can omit item_id. Match only still-open calls and
    // never consume another task's named card, even with the same label.
    if (background.length && i.type === 'subagent' && !linkedIds.has(i.id) &&
        (i.status === 'running' || i.status === 'pending' || i.status === 'waiting')) {
      const label = i.description ?? i.subagent_type ?? i.title;
      if (label) {
        const calls = openByLabel.get(label) ?? [];
        calls.push(i);
        openByLabel.set(label, calls);
      }
    }
    const ts = Date.parse(i.started_at ?? i.updated_at ?? '');
    if (Number.isFinite(ts) && ts > latestActivityMs) latestActivityMs = ts;
    if (i.type === 'system_notice') {
      if (i.task_settlement) {
        const tsSettle = i.task_settlement;
        const settleStatus: AgentTaskStatus =
          tsSettle.status === 'completed' || tsSettle.status === 'finished'
            ? 'done'
            : tsSettle.status === 'failed'
              ? 'failed'
              : tsSettle.status === 'stopped' || tsSettle.status === 'cancelled'
                ? 'stopped'
                : statusOf(i.status);
        settledNotices.push({
          id: i.id,
          taskId: tsSettle.task_id || null,
          kind: tsSettle.kind || 'command',
          label: tsSettle.label || i.message,
          status: settleStatus,
          endedAt: i.updated_at,
        });
        continue;
      }
      const m = BG_NOTICE.exec(i.message);
      if (m) {
        const noticeKind = m[1] === 'agent' ? 'agent' : m[1] === 'timer' ? 'timer' : 'command';
        settledNotices.push({
          id: i.id,
          taskId: null,
          kind: noticeKind,
          label: m[3],
          status: noticeStatusOf(m[2], i.status),
          endedAt: i.updated_at,
        });
      }
    }
  }

  const childrenByParent = subagentChildren(items);
  /** A background command's launch call, by the task id its result names. */
  const launches = new Map<string, TurnItem>();
  for (let idx = 0; idx < items.length; idx++) {
    const i = items[idx];
    const m = i.type === 'command_execution' && i.output ? LAUNCHED.exec(i.output) : null;
    if (m) launches.set(m[1], i);
  }
  const rows: AgentTask[] = [];
  const listedSubagentIds = new Set<string>();
  const listedDynamicToolIds = new Set<string>();
  const consumedNoticeIds = new Set<string>();

  for (let idx = 0; idx < background.length; idx++) {
    const b = background[idx];
    let linked = (b.item_id ? itemsById.get(b.item_id) : undefined) ?? launches.get(b.id);
    if (!linked && b.kind === 'agent' && !b.item_id) {
      const exact = itemsById.get(b.id);
      linked = exact?.type === 'subagent' ? exact : openByLabel.get(b.label)?.pop();
    }

    const timerMatch = ONESHOT_TIMER.exec(b.label);
    const kind = b.due_at || timerMatch ? 'timer' : b.kind;
    let status: AgentTaskStatus = 'running';
    let endedAt: string | null = null;

    // Reconcile against explicit completion notices or expired one-shot timers
    // followed by newer conversation activity (protects resumed sessions).
    const matchingNotice = settledNotices.find((n) => {
      if (consumedNoticeIds.has(n.id)) return false;
      const sameId = n.taskId === b.id || n.id === `bg:${b.id}`;
      // Codex reuses the thread id on follow-up turns. A prior result
      // belongs to this card but cannot settle its new work.
      if (b.started_at && n.endedAt && Date.parse(n.endedAt) < Date.parse(b.started_at)) {
        if (sameId) consumedNoticeIds.add(n.id);
        return false;
      }
      return sameId || (!n.taskId && !n.id.startsWith('bg:') && n.label === b.label);
    });
    if (matchingNotice) {
      consumedNoticeIds.add(matchingNotice.id);
      status = matchingNotice.status;
      endedAt = matchingNotice.endedAt;
    } else if (b.due_at) {
      const rawDueMs = Date.parse(b.due_at);
      if (Number.isFinite(rawDueMs) && latestActivityMs > rawDueMs + 5_000) {
        status = 'done';
        const dt = new Date(rawDueMs);
        endedAt = Number.isNaN(dt.getTime()) ? null : dt.toISOString();
      }
    } else if (timerMatch && b.started_at) {
      const durSec = Number(timerMatch[1]);
      const startMs = Date.parse(b.started_at);
      const dueMs = startMs + (durSec + 5) * 1000;
      if (Number.isFinite(dueMs) && latestActivityMs > dueMs) {
        status = 'done';
        const dt = new Date(startMs + durSec * 1000);
        endedAt = Number.isNaN(dt.getTime()) ? null : dt.toISOString();
      }
    }

    if (linked?.type === 'subagent') {
      listedSubagentIds.add(linked.id);
      const itemStatus = statusOf(linked.status);
      if (itemStatus !== 'running') {
        status = itemStatus;
        endedAt = itemStatus === 'needs-you' ? null : linked.completed_at ?? linked.updated_at;
      }
      const children = childrenByParent.get(linked.id) ?? [];
      rows.push({
        id: b.id,
        kind: 'agent',
        label: linked.description ?? linked.subagent_type ?? linked.title ?? b.label,
        status,
        background: true,
        startedAt: linked.started_at ?? b.started_at,
        endedAt,
        itemId: linked.id,
        childSessionId: null,
        taskId: null,
        ...subagentFields(linked, children, status),
        ...stopFields(b),
      });
      continue;
    }

    if (linked?.type === 'dynamic_tool') listedDynamicToolIds.add(linked.id);
    const liveOut = b.item_id ? outputMap[b.item_id] : undefined;
    rows.push({
      id: b.id,
      kind,
      label: b.label,
      status,
      background: true,
      startedAt: b.started_at,
      endedAt,
      itemId: linked?.id ?? b.item_id ?? null,
      childSessionId: null,
      taskId: kind === 'command' ? b.id : null,
      ...toolFields(linked, liveOut),
      ...stopFields(b),
    });
  }

  for (let idx = 0; idx < items.length; idx++) {
    const i = items[idx];
    if (i.type === 'subagent' && !listedSubagentIds.has(i.id)) {
      const status = i.status === 'pending' || i.tool_name === 'spawn_agent' && i.status === 'running'
        ? 'queued' : statusOf(i.status);
      const children = childrenByParent.get(i.id) ?? [];
      rows.push({
        id: i.id,
        kind: 'agent',
        label: i.description ?? i.subagent_type ?? i.title ?? 'Subagent',
        status,
        // A Codex spawn RPC runs in the parent until it returns a real
        // receiver. Only the live task linked above proves background work.
        background: i.background && status !== 'queued',
        startedAt: i.started_at,
        endedAt: i.completed_at ?? (isActiveTask({ status }) ? null : i.updated_at),
        itemId: i.id,
        childSessionId: null,
        taskId: null,
        ...subagentFields(i, children, status),
      });
      continue;
    }
    if (
      i.type === 'dynamic_tool' &&
      !i.parent_item_id &&
      !listedDynamicToolIds.has(i.id) &&
      SUBAGENT_DYNAMIC_TOOLS.has(i.tool_name)
    ) {
      const inp = (i.input && typeof i.input === 'object' ? i.input : {}) as Record<
        string,
        unknown
      >;
      const dynLabel =
        [inp.Role, inp.role, inp.description, inp.agent, inp.TypeName, inp.subagent_type, i.title]
          .find((v): v is string => typeof v === 'string' && v.trim() !== '')
          ?.trim() ?? 'Subagent';
      const alreadyCovered =
        rows.some((r) => r.itemId === i.id || (r.kind === 'agent' && r.label === dynLabel)) ||
        Boolean(opts.childThreads?.some((c) => c.title === dynLabel));
      if (!alreadyCovered) {
        const status = statusOf(i.status);
        const liveOut = outputMap[i.id];
        rows.push({
          id: i.id,
          kind: 'agent',
          label: dynLabel,
          status,
          background: false,
          startedAt: i.started_at,
          endedAt: status === 'running' ? null : i.updated_at,
          itemId: i.id,
          childSessionId: null,
          taskId: null,
          ...toolFields(i, liveOut),
        });
      }
    }
  }

  const settledCards = new Map<string, number>();
  for (const row of rows) {
    if (row.kind === 'agent' && !isActiveTask(row)) settledCards.set(row.label, (settledCards.get(row.label) ?? 0) + 1);
  }
  for (let idx = 0; idx < settledNotices.length; idx++) {
    const n = settledNotices[idx];
    if (consumedNoticeIds.has(n.id)) continue;
    // Pair at most one notice per settled card. Other same-name agents
    // keep their own history, even if their cards are outside this page.
    const remaining = settledCards.get(n.label) ?? 0;
    if (n.kind === 'agent' && remaining > 0) {
      settledCards.set(n.label, remaining - 1);
      continue;
    }
    // claude_tasks.rs ids the notice `bg:<task id>`; its launch call is the row's work.
    const taskId = n.kind === 'command' ? (n.taskId ?? (n.id.startsWith('bg:') ? n.id.slice(3) : null)) : null;
    const launch = taskId ? launches.get(taskId) : undefined;
    rows.push({
      id: n.id,
      kind: n.kind,
      label: n.label,
      status: n.status,
      background: true,
      startedAt: launch?.started_at ?? null,
      endedAt: n.endedAt,
      itemId: launch?.id ?? n.id,
      childSessionId: null,
      taskId,
      ...toolFields(launch, undefined),
    });
  }

  if (opts.childThreads?.length) {
    const seen = new Set<string>();
    for (let idx = 0; idx < opts.childThreads.length; idx++) {
      const c = opts.childThreads[idx];
      if (seen.has(c.id)) continue;
      seen.add(c.id);
      const status = childThreadStatusOf(c.status, c.lastTurnStatus);
      const sublabel = [c.provider, c.model].filter(Boolean).join(' · ') || null;
      rows.push({
        id: `thread:${c.id}`,
        kind: 'agent',
        label: c.title || `${c.provider} thread`,
        status,
        background: true,
        startedAt: c.createdAt,
        endedAt: status === 'running' || status === 'needs-you' ? null : c.updatedAt,
        itemId: null,
        childSessionId: c.id,
        taskId: null,
        stepSummary:
          c.stepSummary ??
          (c.status === 'awaiting_permission' ? 'Waiting for approval' : null),
        sublabel,
        prompt: null,
        output: null,
        error: null,
        toolUses: 0,
        detailOmitted: false,
      });
    }
  }

  const at = (iso: string | null): number => (iso ? Date.parse(iso) : 0);
  const runningDec: { row: AgentTask; ts: number }[] = [];
  const finishedDec: { row: AgentTask; ts: number }[] = [];
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (isActiveTask(row)) runningDec.push({ row, ts: at(row.startedAt) });
    else finishedDec.push({ row, ts: at(row.endedAt ?? row.startedAt) });
  }
  runningDec.sort((a, b) => a.ts - b.ts);
  finishedDec.sort((a, b) => b.ts - a.ts);
  return {
    running: runningDec.map((x) => x.row),
    finished: finishedDec.map((x) => x.row),
  };
}

/** `agentTasks` computed once per change for one thread, however many
 *  surfaces read it (the conversation and the details card): the last result
 *  per `key` is reused while the items, background list and output buffers are
 *  the same objects and the linked children say the same. A few threads are
 *  kept (the ones on screen). */
interface SharedTasksEntry {
  itemsRef: WeakRef<readonly TurnItem[]>;
  rev: number;
  taskRev: number;
  backgroundRef: WeakRef<readonly BackgroundTask[]> | null;
  backgroundEmpty: boolean;
  outputRef: WeakRef<object> | null;
  kids: string;
  value: AgentTasks;
}
const shared = new Map<string, SharedTasksEntry>();
const SHARED_MAX = 16;

function sameTaskList(a: readonly AgentTask[], b: readonly AgentTask[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i], y = b[i];
    if (
      x.id !== y.id ||
      x.kind !== y.kind ||
      x.label !== y.label ||
      x.status !== y.status ||
      x.background !== y.background ||
      x.sublabel !== y.sublabel ||
      x.stepSummary !== y.stepSummary ||
      x.prompt !== y.prompt ||
      x.output !== y.output ||
      x.startedAt !== y.startedAt ||
      x.endedAt !== y.endedAt ||
      x.error !== y.error ||
      x.stopId !== y.stopId ||
      x.stopping !== y.stopping ||
      x.stopError !== y.stopError ||
      x.childSessionId !== y.childSessionId ||
      x.itemId !== y.itemId ||
      x.taskId !== y.taskId ||
      x.toolUses !== y.toolUses ||
      x.detailOmitted !== y.detailOmitted
    ) return false;
  }
  return true;
}

function sameAgentTasks(a: AgentTasks, b: AgentTasks): boolean {
  return sameTaskList(a.running, b.running) && sameTaskList(a.finished, b.finished);
}

/** Drop cached task memo when a thread projection is evicted or released. */
export function evictSharedAgentTasks(key: string): void {
  shared.delete(key);
}

/** `b` is `a` with only a top-level answer / thinking item's text grown (a
 *  streamed chunk): nothing `agentTasks` reads changed — not the items it
 *  folds, nor their start times (latest activity). */
function onlyTextGrew(a: readonly TurnItem[], b: readonly TurnItem[], startIdx = 0): boolean {
  if (a.length !== b.length) return false;
  for (let i = startIdx; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (x === y) continue;
    if ((x.type !== 'assistant_message' && x.type !== 'reasoning') || x.type !== y.type || x.id !== y.id || x.parent_item_id || !x.started_at || x.started_at !== y.started_at) return false;
  }
  return true;
}

export function sharedAgentTasks(key: string, items: readonly TurnItem[], background: readonly BackgroundTask[], opts: AgentTasksOptions = {}): AgentTasks {
  const kids = (opts.childThreads ?? []).map((c) => [c.id, c.status, c.lastTurnStatus, c.title, c.stepSummary, c.provider, c.model, c.createdAt, c.updatedAt].join('\u0001')).join('\u0002');
  const output = opts.output ?? null;
  const rev = getItemsRev(items);
  const taskRev = getItemsTaskRev(items);
  const hit = shared.get(key);
  const hitBg = hit?.backgroundRef?.deref();
  const sameBackground = hit && ((hit.backgroundEmpty && !background.length) || (hitBg !== undefined && hitBg === background));
  const hitOut = hit?.outputRef ? hit.outputRef.deref() : null;
  const sameOutput = hit && (output === null ? hit.outputRef === null : hitOut === output);
  if (hit && sameBackground && sameOutput && hit.kids === kids) {
    const hitItems = hit.itemsRef.deref();
    if (hitItems === items || hit.taskRev === taskRev) {
      hit.itemsRef = new WeakRef(items);
      hit.rev = rev;
      hit.backgroundRef = background.length ? new WeakRef(background) : null;
      hit.backgroundEmpty = background.length === 0;
      return hit.value;
    }
    const delta = getItemsDelta(items);
    const startIdx = delta && delta.prevRev === hit.rev && !delta.structural ? delta.firstMutatedIdx : 0;
    if ((delta && delta.prevRev === hit.rev && delta.proseOnly) || (hitItems && onlyTextGrew(hitItems, items, startIdx))) {
      hit.itemsRef = new WeakRef(items);
      hit.rev = rev;
      hit.taskRev = taskRev;
      hit.backgroundRef = background.length ? new WeakRef(background) : null;
      hit.backgroundEmpty = background.length === 0;
      return hit.value;
    }
  }
  // A streamed chunk of the answer is a new items array but rarely a new
  // task: an equal result keeps the old object, so what reads it stays put.
  const fresh = agentTasks(items, background, opts);
  const value = hit && sameAgentTasks(hit.value, fresh) ? hit.value : fresh;
  if (value === fresh) perfCount('agentTasksChanged');
  shared.delete(key);
  shared.set(key, {
    itemsRef: new WeakRef(items),
    rev,
    taskRev,
    backgroundRef: background.length ? new WeakRef(background) : null,
    backgroundEmpty: background.length === 0,
    outputRef: output && typeof output === 'object' ? new WeakRef(output) : null,
    kids,
    value,
  });
  if (shared.size > SHARED_MAX) shared.delete(shared.keys().next().value!);
  return value;
}

/** The strip's words for background work that is not a subagent (commands,
 *  timers — subagents are on the waiting line): the one task named, several
 *  counted (the list is a tap away). */
export function backgroundStripText(tasks: readonly AgentTask[]): string {
  if (tasks.length === 1) {
    const step = tasks[0].stepSummary ? ` (${tasks[0].stepSummary})` : '';
    return `Background task: ${tasks[0].label}${step}`;
  }
  return `${tasks.length} background tasks`;
}

/** "12s", "4m 5s", "1h 2m" from a start to an end (or `nowMs`); null without a start. */
export function taskElapsed(
  t: Pick<AgentTask, 'startedAt' | 'endedAt'>,
  nowMs: number,
): string | null {
  if (!t.startedAt) return null;
  const s = Math.max(
    0,
    Math.floor(((t.endedAt ? Date.parse(t.endedAt) : nowMs) - Date.parse(t.startedAt)) / 1000),
  );
  if (!Number.isFinite(s)) return null;
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
