import type {
  AgentTask,
  Id,
  Session,
  SessionActivitySummary,
  SessionStatus,
  TrailEvent,
  Turn,
  TurnItem,
} from '../api/types';

export type TakeoverReason = 'manual_takeover' | 'handover' | 'archive' | 'restart' | 'interrupted';

export interface AccountabilityCommand {
  summary: string;
  confirmed: true;
  ts: string | null;
}

export interface AccountabilityChange {
  path: string;
  applied: boolean;
  tool: string;
  turnId?: string;
  reason?: string;
}

export interface TakeoverSnapshot {
  sessionId: Id;
  sessionTitle: string;
  takenOverAt: string;
  actor: string;
  reason: TakeoverReason;
  priorStatus: SessionStatus;
  inFlightSummary: string | null;
  outstandingRequests: string[];
  lastConfirmedCommand: AccountabilityCommand | null;
  /** Actual file edits/writes confirmed as completed. */
  modifiedFiles: AccountabilityChange[];
  /** Proposed, interrupted, or failed edits that were NOT applied to disk. */
  unappliedSuggestions: AccountabilityChange[];
  /** True when the session's transcript or runtime history was loaded so empty
   *  lists represent confirmed zero changes rather than unavailable evidence. */
  evidenceAvailable: boolean;
  /** Non-null explanation when transcript or runtime history has not loaded yet. */
  evidenceUnavailableReason: string | null;
  /** Invariant: interrupted commands are never restarted automatically on takeover or handoff. */
  autoRestartBlocked: true;
}

/** Compact summary mirrored on `ws.takeovers` so session-status updates and
 *  archive/restart guards keep accountability without importing heavy stores. */
export interface WorkspaceTakeoverSummary {
  sessionId: Id;
  actor: string;
  takenOverAt: string;
  reason: TakeoverReason;
  priorStatus: SessionStatus;
  outstandingCount: number;
  modifiedCount: number;
  unappliedCount: number;
  evidenceAvailable: boolean;
  evidenceUnavailableReason: string | null;
  lastConfirmedCommand: string | null;
  inFlightSummary: string | null;
  autoRestartBlocked: true;
}

export interface TakeoverBuildInput {
  session: Pick<Session, 'id' | 'title' | 'status' | 'provider' | 'cwd' | 'prompt_waiting' | 'meta'>;
  liveStatus?: SessionStatus;
  actor?: string;
  reason: TakeoverReason;
  now?: string;
  tasks?: readonly AgentTask[];
  summary?: SessionActivitySummary | null;
  trail?: readonly TrailEvent[];
  turns?: readonly Turn[];
  runtimeItems?: readonly TurnItem[];
  liveDraft?: string;
  /** False when transcript or runtime history has not been loaded yet. */
  evidenceAvailable?: boolean;
  evidenceUnavailableReason?: string | null;
}

function compactLine(text: string, max = 120): string {
  const one = text.replace(/\s+/g, ' ').trim();
  return one.length > max ? `${one.slice(0, max - 1)}…` : one;
}

function extractCommandText(input: unknown, fallbackTitle: string): string {
  if (input && typeof input === 'object') {
    const rec = input as Record<string, unknown>;
    for (const key of ['command', 'cmd', 'script']) {
      if (typeof rec[key] === 'string' && rec[key].trim()) return compactLine(rec[key], 140);
    }
  }
  return compactLine(fallbackTitle || 'Command', 140);
}

function extractEditPath(input: unknown, resultPath?: string | null): string | null {
  if (typeof resultPath === 'string' && resultPath.trim()) return resultPath.trim();
  if (input && typeof input === 'object') {
    const rec = input as Record<string, unknown>;
    for (const key of ['file_path', 'path', 'target_file']) {
      if (typeof rec[key] === 'string' && rec[key].trim()) return rec[key].trim();
    }
  }
  return null;
}

function firstUserPromptLine(turn: Turn): string | null {
  for (const b of turn.blocks) {
    if (b.kind === 'text' && b.md.trim()) return compactLine(b.md, 120);
  }
  return null;
}

/** Build a deterministic unfinished-work accountability record before a handoff
 *  or when a human takes over a running agent session (OT-05.28). */
export function buildTakeoverSnapshot(input: TakeoverBuildInput): TakeoverSnapshot {
  const {
    session,
    liveStatus = session.status,
    actor = 'You',
    reason,
    now = new Date().toISOString(),
    tasks = [],
    summary = null,
    trail = [],
    turns = [],
    runtimeItems = [],
    liveDraft = '',
    evidenceAvailable = true,
    evidenceUnavailableReason = null,
  } = input;

  const outstandingSet = new Set<string>();
  const addOutstanding = (text: string | null | undefined): void => {
    const clean = text?.trim();
    if (clean) outstandingSet.add(clean);
  };

  let inFlightSummary: string | null = summary?.in_progress?.trim() || null;

  for (const t of tasks) {
    if (t.status === 'in_progress') {
      if (!inFlightSummary) inFlightSummary = t.title;
      addOutstanding(`${t.title} (in progress)`);
    } else if (t.status === 'pending') {
      addOutstanding(t.nudge_pending ? `${t.title} (queued for agent)` : t.title);
    } else if (t.status === 'blocked') {
      addOutstanding(`${t.title} (blocked)`);
    }
  }
  if (summary?.in_progress && !tasks.some((t) => t.title === summary.in_progress && t.status === 'in_progress')) {
    addOutstanding(`${summary.in_progress} (in progress)`);
  }
  if (session.prompt_waiting) addOutstanding('Waiting for operator reply');

  // Inspect turns for:
  //  - outstanding user request without a completed assistant answer
  //  - last confirmed command (never auto-restarted)
  //  - actual modified files (applied) vs interrupted/failed edits (unapplied)
  let lastConfirmedCommand: AccountabilityCommand | null = null;
  const appliedByPath = new Map<string, AccountabilityChange>();
  const unappliedList: AccountabilityChange[] = [];
  const unappliedKeys = new Set<string>();
  const addUnapplied = (change: AccountabilityChange): void => {
    const key = `${change.path}\0${change.reason ?? ''}\0${change.turnId ?? ''}`;
    if (unappliedKeys.has(key)) return;
    unappliedKeys.add(key);
    unappliedList.push(change);
  };

  const pendingQueued = new Map<string, string>();
  let latestUserTurnIdx = -1;
  let hasAssistantAfterLatestUser = false;
  let latestAssistantHasOpenTool = false;

  turns.forEach((turn, idx) => {
    if (turn.role === 'user') {
      latestUserTurnIdx = idx;
      hasAssistantAfterLatestUser = false;
      latestAssistantHasOpenTool = false;
    } else if (turn.role === 'assistant' && latestUserTurnIdx >= 0) {
      hasAssistantAfterLatestUser = true;
    }

    for (const b of turn.blocks) {
      if (b.kind === 'queued') {
        const key = compactLine(b.text, 120);
        if (b.op === 'enqueue' && !b.injected) pendingQueued.set(key, key);
        else if (b.op === 'dequeue' || b.op === 'remove') pendingQueued.delete(key);
        continue;
      }
      if (b.kind !== 'tool_call') continue;

      if (b.tool === 'shell') {
        if (b.result?.ok === true) {
          lastConfirmedCommand = {
            summary: extractCommandText(b.input, b.title),
            confirmed: true,
            ts: turn.ts,
          };
        } else if (b.result === null) {
          latestAssistantHasOpenTool = true;
          const cmd = extractCommandText(b.input, b.title);
          if (!inFlightSummary) inFlightSummary = `Running command: ${cmd}`;
          addOutstanding(`Interrupted command (not auto-restarted): ${cmd}`);
        }
      } else if (b.tool === 'edit' || b.tool === 'write') {
        const path = extractEditPath(b.input, b.result?.file_path) ?? b.title;
        if (b.result?.ok === true) {
          appliedByPath.set(path, { path, applied: true, tool: b.name || b.tool, turnId: turn.id });
        } else if (b.result === null) {
          latestAssistantHasOpenTool = true;
          if (!inFlightSummary) inFlightSummary = `Editing ${path}`;
          addUnapplied({
            path,
            applied: false,
            tool: b.name || b.tool,
            turnId: turn.id,
            reason: 'Interrupted before edit applied',
          });
        } else {
          addUnapplied({
            path,
            applied: false,
            tool: b.name || b.tool,
            turnId: turn.id,
            reason: 'Edit did not apply',
          });
        }
      } else if (b.result === null) {
        latestAssistantHasOpenTool = true;
        if (!inFlightSummary) inFlightSummary = b.title || b.name;
      }
    }
  });

  if (latestUserTurnIdx >= 0 && (!hasAssistantAfterLatestUser || latestAssistantHasOpenTool || liveStatus === 'working')) {
    const promptLine = firstUserPromptLine(turns[latestUserTurnIdx]);
    if (promptLine) addOutstanding(`Active request: ${promptLine}`);
  }
  for (const q of pendingQueued.values()) addOutstanding(`Queued request: ${q}`);

  // Structured runtime items (commands + file changes)
  for (const item of runtimeItems) {
    if (item.parent_item_id) continue;
    if (item.type === 'command_execution') {
      const cmd = compactLine(item.input || item.title || 'Command', 140);
      if (item.status === 'completed' && !item.error) {
        lastConfirmedCommand = {
          summary: cmd,
          confirmed: true,
          ts: item.completed_at ?? item.updated_at,
        };
      } else if (item.status === 'running' || item.status === 'pending') {
        if (!inFlightSummary) inFlightSummary = `Running command: ${cmd}`;
        addOutstanding(`Interrupted command (not auto-restarted): ${cmd}`);
      }
    } else if (item.type === 'file_change' && item.file_name) {
      if (item.status === 'completed' && !item.error) {
        appliedByPath.set(item.file_name, {
          path: item.file_name,
          applied: true,
          tool: 'file_change',
          turnId: item.turn_id ?? undefined,
        });
      } else {
        addUnapplied({
          path: item.file_name,
          applied: false,
          tool: 'file_change',
          turnId: item.turn_id ?? undefined,
          reason: item.error ? `Failed: ${item.error}` : 'Interrupted before change completed',
        });
      }
    }
  }

  // Trail fallback for last confirmed command when transcript isn’t loaded yet
  if (!lastConfirmedCommand && trail.length > 0) {
    for (let i = trail.length - 1; i >= 0; i--) {
      const ev = trail[i];
      if (ev.kind === 'command' && ev.level !== 'error' && ev.summary.trim()) {
        lastConfirmedCommand = {
          summary: compactLine(ev.summary, 140),
          confirmed: true,
          ts: ev.ts,
        };
        break;
      }
    }
  }

  // Distinguish unapplied prose/diff suggestions in an interrupted draft from actual changes
  const draft = liveDraft.trim();
  if (draft) {
    addUnapplied({
      path: 'In-progress assistant suggestion',
      applied: false,
      tool: 'draft',
      reason: compactLine(draft, 120),
    });
  } else {
    const lastTurn = turns[turns.length - 1];
    if (lastTurn?.role === 'assistant' && (liveStatus === 'working' || reason === 'interrupted' || reason === 'manual_takeover')) {
      for (const b of lastTurn.blocks) {
        if (b.kind === 'text' && /```(?:diff|patch)\b/i.test(b.md)) {
          addUnapplied({
            path: 'Proposed diff in assistant reply',
            applied: false,
            tool: 'suggestion',
            turnId: lastTurn.id,
            reason: 'Suggested diff block — not applied to files',
          });
          break;
        }
      }
    }
  }

  if (!inFlightSummary && liveStatus === 'working') {
    inFlightSummary = 'Agent turn interrupted in progress';
  }

  return {
    sessionId: session.id,
    sessionTitle: session.title || session.id,
    takenOverAt: now,
    actor: actor.trim() || 'You',
    reason,
    priorStatus: liveStatus,
    inFlightSummary,
    outstandingRequests: [...outstandingSet],
    lastConfirmedCommand,
    modifiedFiles: [...appliedByPath.values()],
    unappliedSuggestions: unappliedList,
    evidenceAvailable,
    evidenceUnavailableReason: evidenceAvailable ? null : (evidenceUnavailableReason ?? 'Session history has not loaded yet.'),
    autoRestartBlocked: true,
  };
}

export function hasUnfinishedWork(snap: TakeoverSnapshot): boolean {
  return (
    snap.priorStatus === 'working' ||
    snap.inFlightSummary !== null ||
    snap.outstandingRequests.length > 0 ||
    snap.unappliedSuggestions.length > 0 ||
    snap.modifiedFiles.length > 0
  );
}

export function toWorkspaceTakeoverSummary(snap: TakeoverSnapshot): WorkspaceTakeoverSummary {
  return {
    sessionId: snap.sessionId,
    actor: snap.actor,
    takenOverAt: snap.takenOverAt,
    reason: snap.reason,
    priorStatus: snap.priorStatus,
    outstandingCount: snap.outstandingRequests.length,
    modifiedCount: snap.modifiedFiles.length,
    unappliedCount: snap.unappliedSuggestions.length,
    evidenceAvailable: snap.evidenceAvailable,
    evidenceUnavailableReason: snap.evidenceUnavailableReason,
    lastConfirmedCommand: snap.lastConfirmedCommand?.summary ?? null,
    inFlightSummary: snap.inFlightSummary,
    autoRestartBlocked: true,
  };
}

/** Build the archive confirmation title & body so an idle/exited taken-over
 *  session reports its current status instead of claiming it is working right
 *  now, and an unloaded transcript never reports fake "0 modified, 0 unapplied"
 *  counts (OT-05.28). */
export function buildArchiveConfirmCopy(opts: {
  name: string;
  working: boolean;
  currentStatus?: SessionStatus | null;
  takeover?: WorkspaceTakeoverSummary | null;
  engine?: string | null;
}): { title: string; body: string } {
  const { name, working, currentStatus, takeover, engine } = opts;
  const engineNote = engine
    ? ` It is a running ${engine} session, not one you started: the ${engine} run that owns it loses it and may fail.`
    : '';
  let unfinished = '';
  if (takeover) {
    if (takeover.evidenceAvailable === false) {
      const reason = (takeover.evidenceUnavailableReason?.trim() || 'session history has not loaded yet').replace(/\.$/, '');
      unfinished = ` Unfinished takeover recorded by ${takeover.actor} (history unavailable — modified and unapplied counts unknown; ${reason}) — interrupted commands are not restarted automatically.`;
    } else {
      unfinished = ` Unfinished work recorded by ${takeover.actor} (${takeover.outstandingCount} pending, ${takeover.modifiedCount} modified, ${takeover.unappliedCount} unapplied) — interrupted commands are not restarted automatically.`;
    }
  }
  if (working) {
    return {
      title: 'Archive working session?',
      body: `“${name}” is working right now and will stop mid-turn. Archiving stops the agent; you can restore the session from the Archived list, but its current turn is lost.${unfinished}${engineNote}`,
    };
  }
  const statusPhrase = currentStatus === 'idle'
    ? 'is currently idle'
    : currentStatus === 'exited'
      ? 'has exited'
      : currentStatus === 'reconnectable'
        ? 'is suspended'
        : 'is not currently working';
  return {
    title: 'Archive taken-over session?',
    body: `“${name}” ${statusPhrase} with an unresolved takeover record. Archiving stops and hides the session; you can restore it later from the Archived list.${unfinished}${engineNote}`,
  };
}

/** When a taken-over running session drops to `idle` or `exited`, preserve the
 *  accountability record rather than silently clearing status or reporting a clean completion. */
export function shouldPreserveTakeoverOnStatus(
  summary: WorkspaceTakeoverSummary | undefined,
  prevStatus: SessionStatus | undefined,
  nextStatus: SessionStatus,
): boolean {
  if (!summary) return false;
  if (nextStatus === 'idle' || nextStatus === 'exited' || nextStatus === 'reconnectable') return true;
  return prevStatus === 'working' && nextStatus !== 'working';
}

/** Human-readable accountability summary for handoff checklists, confirm dialogs, and copy. */
export function formatAccountabilityBrief(snap: TakeoverSnapshot): string {
  const lines: string[] = [
    `Takeover accountability — ${snap.sessionTitle} (${snap.actor} at ${snap.takenOverAt})`,
    'Interrupted commands are not restarted automatically.',
  ];
  if (snap.inFlightSummary) lines.push(`In flight: ${snap.inFlightSummary}`);
  if (snap.outstandingRequests.length > 0) {
    lines.push('Outstanding requests:');
    for (const r of snap.outstandingRequests) lines.push(`- ${r}`);
  } else {
    lines.push('Outstanding requests: none recorded');
  }
  if (!snap.evidenceAvailable && snap.evidenceUnavailableReason) {
    lines.push(`Evidence status: unavailable (${snap.evidenceUnavailableReason})`);
  }
  lines.push(
    snap.lastConfirmedCommand
      ? `Last confirmed command (not auto-restarted): ${snap.lastConfirmedCommand.summary}`
      : snap.evidenceAvailable
        ? 'Last confirmed command: none recorded'
        : 'Last confirmed command: unavailable (session history not loaded)',
  );
  if (snap.modifiedFiles.length > 0) {
    lines.push(`Modified files (actual changes, ${snap.modifiedFiles.length}):`);
    for (const f of snap.modifiedFiles) lines.push(`- ${f.path}`);
  } else if (!snap.evidenceAvailable) {
    lines.push('Modified files (actual changes): unavailable (session history not loaded)');
  } else {
    lines.push('Modified files (actual changes): none recorded');
  }
  if (snap.unappliedSuggestions.length > 0) {
    lines.push(`Unapplied suggestions (not written to disk, ${snap.unappliedSuggestions.length}):`);
    for (const u of snap.unappliedSuggestions) {
      lines.push(`- ${u.path}${u.reason ? ` — ${u.reason}` : ''}`);
    }
  }
  return lines.join('\n');
}
