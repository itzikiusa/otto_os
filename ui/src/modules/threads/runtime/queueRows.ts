// A runtime thread's queued messages above its composer (RuntimeQueueBar):
// which actions each row offers, per-prompt dependency pausing when a
// prerequisite fails, explicit rebind / remove-dependency planning, and the
// composer's words when the daemon refuses a send. Pure
// (unit/threadsTaskStop.test.ts, unit/threadQueuePause.test.ts).
import type { QueuedPrompt } from '../../../lib/api/types.ts';
import { messageAttribution } from './timeline.ts';

export type QueuedAction = 'retry' | 'steer' | 'resume' | 'edit' | 'remove';

export interface QueuedRow {
  /** "Couldn’t send: <why>", or null. */
  error: string | null;
  actions: QueuedAction[];
}

export function queuedRow(q: Pick<QueuedPrompt, 'error'>, ctx: { running: boolean; canSteer: boolean }): QueuedRow {
  const why = q.error?.trim();
  if (why) return { error: `Couldn’t send: ${why}`, actions: ['retry', 'edit', 'remove'] };
  return { error: null, actions: [...(ctx.running && ctx.canSteer ? (['steer'] as const) : []), 'edit', 'remove'] };
}

export interface FailedRequiredPrompt {
  id: string;
  /** 1-based position in the queue for person-facing messaging. */
  index: number;
  error: string;
}

export interface LocalPausedSummary {
  id: string;
  text: string;
  attachments: number;
  created_at: string;
  dependsOn?: readonly string[];
}

export interface DependencyCandidate {
  id: string;
  index: number;
  label: string;
}

export interface PlannedQueueRow extends QueuedRow {
  id: string;
  source: 'server' | 'paused';
  /** True when held behind an unsatisfied or failed prerequisite. */
  paused: boolean;
  pausedBy: FailedRequiredPrompt | null;
  /** Effective prerequisite prompt IDs for this row (empty = independent). */
  dependsOn: string[];
  /** True when this prompt has no dependency and may proceed independently. */
  independent: boolean;
  /** True when other queued prompts exist to rebind this prompt's dependency to. */
  canRebindDependency: boolean;
  /** True when this prompt currently has at least one dependency that can be removed. */
  canRemoveDependency: boolean;
  /** Other queued prompts this row may be rebound to without deleting it. */
  rebindCandidates: DependencyCandidate[];
  statusNote: string | null;
}

export interface QueuePlan {
  rows: PlannedQueueRow[];
  firstFailed: FailedRequiredPrompt | null;
  pausedCount: number;
  pausedIds: string[];
  pausedServerIds: string[];
  pausedLocalIds: string[];
}

export type QueuePlanInput = Pick<QueuedPrompt, 'id' | 'text' | 'error'> & {
  required?: boolean;
  /** Explicit prerequisite prompt IDs. `[]` marks the prompt independent. */
  dependsOn?: readonly string[];
  /** Wire-format prerequisite IDs from the daemon projection, if present. */
  depends_on?: readonly string[];
};

/** A user's queued prompt is required by default (downstream dependent prompts
 *  wait on its state). Subagent wake replies (`[Reply from thread …]`) and
 *  explicitly optional prompts (`required: false`) are independent. */
export function isRequiredQueuedPrompt(q: Pick<QueuedPrompt, 'text'> & { required?: boolean }): boolean {
  if (q.required === false) return false;
  if (q.required === true) return true;
  const attr = messageAttribution(q.text);
  return !attr?.reply;
}

/** Returns the first failed required queued prompt (1-based index), or null. */
export function firstFailedRequiredPrompt(queued: readonly QueuePlanInput[]): FailedRequiredPrompt | null {
  for (let i = 0; i < queued.length; i++) {
    const q = queued[i];
    const why = q.error?.trim();
    if (why && isRequiredQueuedPrompt(q)) {
      return { id: q.id, index: i + 1, error: why };
    }
  }
  return null;
}

function dedupeDeps(ids: readonly string[] | undefined, selfId: string): string[] {
  if (!ids || ids.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of ids) {
    const id = raw.trim();
    if (!id || id === selfId || seen.has(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}

/** Plan row states & actions for the entire queue (server-queued + locally
 *  paused dependent prompts). Dependencies are tracked per prompt: independent
 *  prompts (`required: false`, wake replies, or `dependsOn: []`) proceed while
 *  dependent prompts stay held behind their specific failed/unfinished
 *  prerequisites and can be explicitly rebound or unlinked while retained. */
export function planQueueRows(
  queued: readonly QueuePlanInput[],
  ctx: {
    running: boolean;
    canSteer: boolean;
    resumedIds?: ReadonlySet<string>;
    dependenciesById?: Readonly<Record<string, readonly string[]>>;
    /** True when the daemon's authoritative dependency map has been fetched for
     *  this session; prompts omitted from that map are explicitly independent
     *  and must NOT infer a false positional dependency. */
    serverDependenciesLoaded?: boolean;
    localPaused?: readonly LocalPausedSummary[];
  },
): QueuePlan {
  const firstFailed = firstFailedRequiredPrompt(queued);
  const failedAt = firstFailed ? firstFailed.index - 1 : -1;
  const rows: PlannedQueueRow[] = [];
  const pausedIds: string[] = [];
  const pausedServerIds: string[] = [];
  const pausedLocalIds: string[] = [];

  const serverIndexById = new Map<string, number>();
  const failedById = new Map<string, FailedRequiredPrompt>();
  for (let i = 0; i < queued.length; i++) {
    const q = queued[i];
    serverIndexById.set(q.id, i + 1);
    const why = q.error?.trim();
    if (why) failedById.set(q.id, { id: q.id, index: i + 1, error: why });
  }

  const allCandidates = (selfId: string): DependencyCandidate[] =>
    queued
      .map((item, idx) => ({ id: item.id, index: idx + 1, label: queuedLabel(item.text) }))
      .filter((c) => c.id !== selfId);

  const effectiveDepsById = new Map<string, string[]>();
  const pausedById = new Map<string, FailedRequiredPrompt>();

  // Resolve effective dependencies for each server-queued prompt.
  let lastRequiredId: string | null = null;
  for (let i = 0; i < queued.length; i++) {
    const q = queued[i];
    const override = ctx.dependenciesById && Object.prototype.hasOwnProperty.call(ctx.dependenciesById, q.id)
      ? ctx.dependenciesById[q.id]
      : undefined;
    const explicit = override !== undefined ? override : (q.dependsOn ?? q.depends_on);

    let deps: string[];
    if (ctx.resumedIds?.has(q.id)) {
      deps = [];
    } else if (explicit !== undefined) {
      deps = dedupeDeps(explicit, q.id);
    } else if (ctx.serverDependenciesLoaded) {
      // Authoritative daemon dependency map omitted this prompt -> explicitly independent.
      deps = [];
    } else if (!isRequiredQueuedPrompt(q)) {
      // Independent prompts (required: false or subagent wake replies) are NEVER
      // paused merely because of queue position behind a failed prompt.
      deps = [];
    } else if (firstFailed !== null && i > failedAt) {
      deps = [firstFailed.id];
    } else {
      deps = [];
    }

    effectiveDepsById.set(q.id, deps);
    if (isRequiredQueuedPrompt(q)) lastRequiredId = q.id;
  }

  // Evaluate blocking prerequisite (direct or transitive) for a dependency list.
  const findBlocker = (deps: readonly string[], visited = new Set<string>()): { failed: FailedRequiredPrompt | null; waitingIdx: number | null } => {
    let waitingIdx: number | null = null;
    for (const depId of deps) {
      if (visited.has(depId)) continue;
      visited.add(depId);
      const directFail = failedById.get(depId);
      if (directFail) return { failed: directFail, waitingIdx: directFail.index };
      const transitiveFail = pausedById.get(depId);
      if (transitiveFail) return { failed: transitiveFail, waitingIdx: transitiveFail.index };
      const idx = serverIndexById.get(depId);
      if (idx !== undefined) {
        if (waitingIdx === null) waitingIdx = idx;
        const deeper = findBlocker(effectiveDepsById.get(depId) ?? [], visited);
        if (deeper.failed) return deeper;
      }
    }
    return { failed: null, waitingIdx };
  };

  for (let i = 0; i < queued.length; i++) {
    const q = queued[i];
    const base = queuedRow(q, ctx);
    const deps = effectiveDepsById.get(q.id) ?? [];
    const candidates = allCandidates(q.id);
    const hasExplicitOverride =
      (ctx.dependenciesById && Object.prototype.hasOwnProperty.call(ctx.dependenciesById, q.id)) ||
      q.dependsOn !== undefined ||
      q.depends_on !== undefined;
    const blocker = !base.error && deps.length > 0 ? findBlocker(deps) : { failed: null, waitingIdx: null };
    const isPaused = !base.error && (blocker.failed !== null || (hasExplicitOverride && blocker.waitingIdx !== null));

    if (isPaused) {
      const pausedBy = blocker.failed;
      if (pausedBy) pausedById.set(q.id, pausedBy);
      pausedIds.push(q.id);
      pausedServerIds.push(q.id);
      rows.push({
        id: q.id,
        source: 'server',
        error: null,
        paused: true,
        pausedBy,
        dependsOn: deps,
        independent: false,
        canRebindDependency: candidates.length > 0,
        canRemoveDependency: deps.length > 0,
        rebindCandidates: candidates,
        statusNote: pausedBy
          ? `Paused — waiting on failed message #${pausedBy.index}`
          : `Paused — waiting on prerequisite #${blocker.waitingIdx}`,
        actions: ['resume', 'edit', 'remove'],
      });
    } else {
      rows.push({
        id: q.id,
        source: 'server',
        error: base.error,
        paused: false,
        pausedBy: null,
        dependsOn: deps,
        independent: deps.length === 0,
        canRebindDependency: !base.error && candidates.length > 0,
        canRemoveDependency: deps.length > 0,
        rebindCandidates: candidates,
        statusNote: null,
        actions: base.actions,
      });
    }
  }

  for (const local of ctx.localPaused ?? []) {
    const override = ctx.dependenciesById && Object.prototype.hasOwnProperty.call(ctx.dependenciesById, local.id)
      ? ctx.dependenciesById[local.id]
      : undefined;
    const rawDeps = override !== undefined ? override : local.dependsOn ?? (firstFailed ? [firstFailed.id] : []);
    const deps = dedupeDeps(rawDeps, local.id);
    const blocker = deps.length > 0 ? findBlocker(deps) : { failed: null, waitingIdx: null };
    const pausedBy = blocker.failed ?? (deps.length === 0 ? null : firstFailed);
    const candidates = allCandidates(local.id);
    pausedIds.push(local.id);
    pausedLocalIds.push(local.id);
    rows.push({
      id: local.id,
      source: 'paused',
      error: null,
      paused: true,
      pausedBy,
      dependsOn: deps,
      independent: deps.length === 0,
      canRebindDependency: candidates.length > 0,
      canRemoveDependency: deps.length > 0,
      rebindCandidates: candidates,
      statusNote: pausedBy
        ? `Paused — waiting on failed message #${pausedBy.index}`
        : blocker.waitingIdx !== null
          ? `Paused — waiting on prerequisite #${blocker.waitingIdx}`
          : 'Paused — ready to resume or discard',
      actions: ['resume', 'edit', 'remove'],
    });
  }

  return {
    rows,
    firstFailed,
    pausedCount: pausedIds.length,
    pausedIds,
    pausedServerIds,
    pausedLocalIds,
  };
}

export function pausedQueueSummary(plan: Pick<QueuePlan, 'pausedCount' | 'firstFailed'>): string | null {
  if (plan.pausedCount <= 0) return null;
  const noun = plan.pausedCount === 1 ? '1 dependent prompt' : `${plan.pausedCount} dependent prompts`;
  if (plan.firstFailed) {
    return `Paused ${noun} after #${plan.firstFailed.index} failed`;
  }
  return `${noun} paused — resume to send or discard`;
}

/** Server-first resume for a single held server-queued prompt (OT-03.04):
 *  clears server dependencies BEFORE delivering and ONLY updates local state
 *  after both server calls succeed, so rejected rows remain visibly held. */
export async function resumeServerQueuedPrompt(opts: {
  sessionId: string;
  queuedId: string;
  clearServerDependencies: (sessionId: string, queuedId: string) => Promise<unknown>;
  deliverQueued: (sessionId: string, queuedId: string) => Promise<unknown>;
  commitLocalResume: (sessionId: string, queuedId: string) => void;
}): Promise<void> {
  await opts.clearServerDependencies(opts.sessionId, opts.queuedId);
  await opts.deliverQueued(opts.sessionId, opts.queuedId);
  opts.commitLocalResume(opts.sessionId, opts.queuedId);
}

/** Server-first bulk resume for held server-queued prompts (OT-03.04).
 *  Updates server dependencies for each row before delivering and commits local
 *  resumed state strictly per accepted row; any rejected row stays held. */
export async function resumeAllServerQueuedPrompts(opts: {
  sessionId: string;
  queuedIds: readonly string[];
  clearServerDependencies: (sessionId: string, queuedId: string) => Promise<unknown>;
  deliverQueued: (sessionId: string, queuedId: string) => Promise<unknown>;
  commitLocalResume: (sessionId: string, queuedId: string) => void;
}): Promise<{ resumedIds: string[]; failedId: string | null; error?: unknown }> {
  const resumedIds: string[] = [];
  for (const queuedId of opts.queuedIds) {
    try {
      await resumeServerQueuedPrompt({
        sessionId: opts.sessionId,
        queuedId,
        clearServerDependencies: opts.clearServerDependencies,
        deliverQueued: opts.deliverQueued,
        commitLocalResume: opts.commitLocalResume,
      });
      resumedIds.push(queuedId);
    } catch (error) {
      return { resumedIds, failedId: queuedId, error };
    }
  }
  return { resumedIds, failedId: null };
}

/** The composer's line for a refused send (400 / 409 / 413), in words. The
 *  queue holds at most 20 messages and 64 MiB of attachments; one message
 *  at most 32 MB. The daemon's own reason wins when it names the queue. */
export function sendRefusal(status: number, message: string): string {
  if (status === 413) {
    return /queue/i.test(message) ? 'The queue is full of attachments (64 MiB). Send or remove a queued message first.' : 'Message is over the 32 MB send limit. Remove an attachment and send again.';
  }
  if (status === 409 && /queue/i.test(message) && /full|20|limit|cap/i.test(message)) {
    return 'The queue already holds 20 messages. Send or remove one first.';
  }
  return message;
}

/** A queued message's one-line label. A framed message — a child thread's
 *  reply woken into this one, a linked thread's message — reads by who it is
 *  from (the same parser as the timeline's "From …" rows), never as the raw
 *  `[Reply from thread …]` header the agent receives. */
export function queuedLabel(text: string): string {
  const a = messageAttribution(text);
  if (!a) return `Queued: ${text}`;
  const body = a.body.replace(/\s+/g, ' ').trim();
  return `Queued ${a.reply ? 'reply' : 'message'} from ${a.from}${body ? `: ${body}` : ''}`;
}
