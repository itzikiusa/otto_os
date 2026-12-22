// One status vocabulary for the whole app (patterns.md §1). Pure mapping —
// domain state in, `{ key, label, tone }` out — so a session reads the same in
// the sidebar, the tab strip, a tile, the pane header and the composer, and a
// run reads the same in Workflows, Swarm, Mission Control, Scheduled Tasks and
// Reviews. `StatusBadge` / `StatusDot` / `EnvBadge` render these; tones map to
// the SEMANTIC tokens (--success/--warning/--danger/--info + -soft), never to
// the --status-* indicator colours (those are for dots only).
//
// Kept free of Svelte/DOM imports so node:test can cover it (unit/status.test.ts).

/** Semantic tone of a status. `neutral` = --text-dim on a --surface-2 tint. */
export type Tone = 'neutral' | 'info' | 'success' | 'warning' | 'danger';

export interface StatusInfo {
  /** Stable, normalised key — safe for `data-status` / class names / tests. */
  key: string;
  /** Sentence-case human label ("Needs you", "Succeeded"). */
  label: string;
  tone: Tone;
  /** Live and moving right now — the dot pulses (unless reduced motion). */
  live?: boolean;
  /** Longer explanation for a tooltip / status line. */
  hint?: string;
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/** Mirrors `SessionStatus` in api/types.ts (kept structural so this module has
 *  no app imports). */
export type RawSessionStatus = 'running' | 'working' | 'idle' | 'exited' | 'reconnectable';

export type SessionStateKey =
  | 'working'
  | 'needs-you'
  | 'running'
  | 'idle'
  | 'suspended'
  | 'ended'
  | 'failed'
  | 'stopped'
  | 'stale';

/** What `StatusDot` draws for a session state. */
export type DotKind = SessionStateKey;

export interface SessionStateInfo extends StatusInfo {
  key: SessionStateKey;
  /** Parked but resumable: opening (or Resume) brings it back via `--resume`. */
  resumable: boolean;
  /** No live process: show Resume/Reconnect instead of an input. */
  inactive: boolean;
}

export interface SessionLike {
  kind?: string | null;
  provider_session_id?: string | null;
  status?: RawSessionStatus | string | null;
  /** A structured Threads row carries its runtime attention here
   *  (`runtimeThreads.asThreadSession`): `runtime_waiting` (an approval,
   *  question or secret is pending), `last_turn_status` / `last_error_class`
   *  (how the latest turn ended). Read by {@link sessionState}, so every
   *  surface that already derives a thread's state gets them for free. */
  meta?: Record<string, unknown> | null;
  /** What a live PTY agent waits on its owner for (`Session.waiting`). */
  waiting?: { kind: 'approval' | 'question'; text: string | null } | null;
  /** How the status is known (`Session.status_source`). */
  status_source?: StatusSource;
  /** The agents that keep it working after its own turn ended
   *  (`Session.working_agents`). */
  working_agents?: number;
  /** Its turn is over, and it goes on by itself when its own command ends
   *  (`Session.waits_for_command`). */
  waits_for_command?: boolean;
}

export type StatusSource = 'turns' | 'screen' | null;

/** The word for an idle session. Otto can't tell that a `screen` agent has
 *  finished, only that its terminal shows nothing new. */
export function idleWord(source: StatusSource | undefined): 'Idle' | 'Quiet' {
  return source === 'screen' ? 'Quiet' : 'Idle';
}

/** How the latest turn of a structured thread ended, as a state — null when
 *  it completed (or nothing is known: an older daemon leaves the fields out).
 *  `errorClass` names the failure: `usage_limit`, `auth`, anything else is a
 *  provider failure. */
export function turnOutcomeState(
  outcome: string | null | undefined,
  errorClass?: string | null,
): SessionStateInfo | null {
  const base = { resumable: false, inactive: false };
  if (outcome === 'failed') {
    if (errorClass === 'usage_limit') {
      return { ...base, key: 'failed', label: 'Limited', tone: 'warning', hint: 'The last turn hit the agent’s usage limit' };
    }
    if (errorClass === 'auth') {
      return { ...base, key: 'failed', label: 'Not signed in', tone: 'danger', hint: 'The last turn failed: the agent isn’t signed in' };
    }
    return { ...base, key: 'failed', label: 'Failed', tone: 'danger', hint: 'The last turn failed — open the thread to see why' };
  }
  if (outcome === 'interrupted' || outcome === 'cancelled') {
    return { ...base, key: 'stopped', label: 'Stopped', tone: 'neutral', hint: 'The last turn was stopped before it finished' };
  }
  return null;
}

export interface SessionStateOpts {
  /** The events stream is not connected — live claims can't be trusted. */
  stale?: boolean;
  /** Process exit code when known (a terminal `exit` frame). */
  exitCode?: number | null;
}

export const SUSPENDED_HINT = 'Suspended — resumes on open';

/** A session is "suspended / resumable" when it is `reconnectable`, or an
 *  exited AGENT session that still carries its provider session id (opening it
 *  runs `--resume`). A plain exited shell is genuinely ended. */
export function isResumable(session: SessionLike | null | undefined, status: string | null | undefined): boolean {
  if (status === 'reconnectable') return true;
  return status === 'exited' && session?.kind === 'agent' && session?.provider_session_id != null;
}

/** A session with no live process: failed (non-zero exit), suspended
 *  (resumable) or ended. Used by `sessionState` and the terminal's exit
 *  overlay, which knows the exit code. */
export function exitState(exitCode: number | null | undefined, resumable: boolean): SessionStateInfo {
  const base = { resumable, inactive: true };
  if (exitCode != null && exitCode !== 0) {
    return {
      ...base,
      key: 'failed',
      label: `Failed (exit ${exitCode})`,
      tone: 'danger',
      hint: resumable ? `Exited with code ${exitCode} — resume to continue` : `Exited with code ${exitCode}`,
    };
  }
  if (resumable) return { ...base, key: 'suspended', label: 'Suspended', tone: 'neutral', hint: SUSPENDED_HINT };
  return { ...base, key: 'ended', label: 'Ended', tone: 'neutral', hint: 'This session has ended' };
}

/** Its own turn is over and it is Working only for the agents it started, or for
 *  its own background command. It sits at its composer: it takes messages, and
 *  there is no turn to stop. */
export function onlyAgentsWork(session: SessionLike | null | undefined, liveStatus?: string | null): boolean {
  return (liveStatus ?? session?.status) === 'working' && ((session?.working_agents ?? 0) > 0 || session?.waits_for_command === true);
}

/** What the session waits on its owner for. A turn that started since then
 *  answered it; the agents of a turn that ended did not. */
function openRequest(session: SessionLike | null | undefined, status: string): SessionLike['waiting'] {
  return status === 'idle' || onlyAgentsWork(session, status) ? session?.waiting : null;
}

/** The agent ended its turn with a question: it needs you but runs no turn, so
 *  an action that interrupts a turn must leave it alone. An approval dialog
 *  holds a turn open. */
export function asksQuestion(session: SessionLike | null | undefined, liveStatus?: string | null): boolean {
  return openRequest(session, liveStatus ?? session?.status ?? '')?.kind === 'question';
}

/**
 * The one session state every surface shows.
 *
 * - `liveStatus` is the events-fed `ws.statusMap[id]`; falls back to the row's
 *   own `status`, then `idle`.
 * - `needsYou` (the sticky operator flag) wins over every LIVE state, but a
 *   session with no process left reads as suspended/ended, not "needs you".
 * - `session.waiting` says the same for a row whose turn is over: a dialog on
 *   its screen, or the question its last turn ended with (the hint quotes it).
 * - `session.working_agents`: Working for the agents it started; the hint says
 *   how many. `waits_for_command`: for its own background command.
 * - `stale`: while the events socket is down a "working"/"running" claim may
 *   be minutes old — say "Reconnecting…" and stop pulsing (patterns.md §1).
 * - `session.status_source`: an idle agent Otto only reads from the screen is
 *   "Quiet". The key stays `idle`: filters and counts treat it as idle.
 * - A structured thread's `meta` (see {@link SessionLike}): a pending request
 *   is needs-you; an idle thread whose last turn failed reads Failed (Usage
 *   limit / Not signed in), one stopped mid-turn reads Stopped. Working and
 *   needs-you outrank how the last turn ended.
 */
export function sessionState(
  session: SessionLike | null | undefined,
  liveStatus?: RawSessionStatus | string | null,
  needsYou = false,
  opts: SessionStateOpts = {},
): SessionStateInfo {
  const status = liveStatus ?? session?.status ?? 'idle';
  const resumable = isResumable(session, status);
  const base = { resumable, inactive: false };
  const meta = session?.meta ?? null;

  if (status === 'exited' || status === 'reconnectable') return exitState(opts.exitCode, resumable);

  // A pending request on the row itself is "needs you" after a reload too,
  // without the live event that raises the sticky flag.
  const waiting = openRequest(session, status);
  if (needsYou || waiting || meta?.runtime_waiting === true) {
    return {
      ...base,
      key: 'needs-you',
      label: 'Needs you',
      tone: 'warning',
      live: !opts.stale,
      hint: waiting?.kind === 'question' && waiting.text ? `Asks: ${waiting.text}` : 'Waiting on you — input or a permission',
    };
  }

  if (opts.stale && (status === 'working' || status === 'running')) {
    return {
      ...base,
      key: 'stale',
      label: 'Reconnecting…',
      tone: 'neutral',
      hint: 'Live updates paused — last known state may be out of date',
    };
  }

  switch (status) {
    case 'working': {
      const agents = session?.working_agents ?? 0;
      const command = session?.waits_for_command ? 'Working: its own command is running' : 'Working';
      const hint = agents > 0 ? `Working: ${agents} ${agents === 1 ? 'agent' : 'agents'} running` : command;
      return { ...base, key: 'working', label: 'Working', tone: 'success', live: true, hint };
    }
    case 'running':
      return { ...base, key: 'running', label: 'Running', tone: 'info', hint: 'Running — alive, not producing output' };
    default: {
      const ended = turnOutcomeState(
        typeof meta?.last_turn_status === 'string' ? meta.last_turn_status : null,
        typeof meta?.last_error_class === 'string' ? meta.last_error_class : null,
      );
      const label = idleWord(session?.status_source);
      const hint = label === 'Quiet' ? 'No new output. This agent doesn’t report when it finishes.' : label;
      return ended ?? { ...base, key: 'idle', label, tone: 'neutral', hint };
    }
  }
}

// ---------------------------------------------------------------------------
// Runs (workflows, swarm, mission control, scheduled tasks, reviews, evals)
// ---------------------------------------------------------------------------

export type RunStatusKey =
  | 'succeeded'
  | 'failed'
  | 'queued'
  | 'waiting'
  | 'running'
  | 'cancelled'
  | 'skipped';

const RUN_ALIASES: Record<string, RunStatusKey> = {
  success: 'succeeded',
  succeeded: 'succeeded',
  successful: 'succeeded',
  ok: 'succeeded',
  done: 'succeeded',
  completed: 'succeeded',
  complete: 'succeeded',
  passed: 'succeeded',
  pass: 'succeeded',
  finished: 'succeeded',
  error: 'failed',
  errored: 'failed',
  failed: 'failed',
  failure: 'failed',
  fail: 'failed',
  timeout: 'failed',
  timed_out: 'failed',
  pending: 'queued',
  queued: 'queued',
  scheduled: 'queued',
  waiting: 'waiting',
  waiting_approval: 'waiting',
  awaiting_approval: 'waiting',
  blocked: 'waiting',
  paused: 'waiting',
  running: 'running',
  in_progress: 'running',
  started: 'running',
  starting: 'running',
  active: 'running',
  working: 'running',
  cancelled: 'cancelled',
  canceled: 'cancelled',
  stopped: 'cancelled',
  aborted: 'cancelled',
  killed: 'cancelled',
  skipped: 'skipped',
};

const RUN_INFO: Record<RunStatusKey, Omit<StatusInfo, 'key'>> = {
  succeeded: { label: 'Succeeded', tone: 'success' },
  failed: { label: 'Failed', tone: 'danger' },
  queued: { label: 'Queued', tone: 'neutral' },
  waiting: { label: 'Waiting', tone: 'warning' },
  running: { label: 'Running', tone: 'info', live: true },
  cancelled: { label: 'Canceled', tone: 'neutral' },
  skipped: { label: 'Skipped', tone: 'neutral' },
};

/** "waiting_on_user" → "Waiting on user". */
export function sentenceCase(raw: string): string {
  const s = raw.replace(/[_-]+/g, ' ').trim().toLowerCase();
  return s ? s[0].toUpperCase() + s.slice(1) : s;
}

/** Normalise any run/step/job status word into the shared vocabulary. Unknown
 *  words keep their own (sentence-cased) label with a neutral tone. */
export function runStatus(raw: string | null | undefined): StatusInfo {
  const k = (raw ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_');
  const key = RUN_ALIASES[k];
  if (key) return { key, ...RUN_INFO[key] };
  return { key: k || 'unknown', label: k ? sentenceCase(k) : 'Unknown', tone: 'neutral' };
}

// ---------------------------------------------------------------------------
// Environments
// ---------------------------------------------------------------------------

export type EnvKey = 'prod' | 'staging' | 'dev';

/** prod → danger, staging → warning, dev (and anything unknown) → neutral. */
export function envTone(env: string | null | undefined): StatusInfo & { key: EnvKey | string } {
  const e = (env ?? '').trim().toLowerCase();
  if (e === 'prod' || e === 'production' || e === 'prd' || e === 'live') {
    return { key: 'prod', label: 'prod', tone: 'danger', hint: 'Production' };
  }
  if (e === 'staging' || e === 'stage' || e === 'stg' || e === 'preprod' || e === 'uat') {
    return { key: 'staging', label: 'staging', tone: 'warning', hint: 'Staging' };
  }
  if (e === '' || e === 'dev' || e === 'development' || e === 'local' || e === 'test') {
    return { key: 'dev', label: 'dev', tone: 'neutral', hint: 'Development' };
  }
  return { key: e, label: e, tone: 'neutral' };
}

// ---------------------------------------------------------------------------
// Product story stages
// ---------------------------------------------------------------------------

/** The lifecycle stages an operator sets by hand (the Overview stage picker).
 *  The daemon also writes intermediate stages as agents work (`imported`,
 *  `analyzed`, `refined`, `tests_drafted`, `planned`). */
export const STORY_STAGES = ['draft', 'review', 'approved', 'done'] as const;

const STAGE_INFO: Record<string, Omit<StatusInfo, 'key'>> = {
  draft: { label: 'Draft', tone: 'neutral', hint: 'Draft — not reviewed yet' },
  imported: { label: 'Imported', tone: 'neutral', hint: 'Imported from the source, not analyzed yet' },
  analyzed: { label: 'Analyzed', tone: 'info', hint: 'Agents analyzed the story' },
  refined: { label: 'Refined', tone: 'info', hint: 'An agent suggested a rewrite' },
  tests_drafted: { label: 'Tests drafted', tone: 'info', hint: 'Test cases were generated' },
  planned: { label: 'Planned', tone: 'info', hint: 'An implementation plan exists' },
  review: { label: 'Review', tone: 'warning', hint: 'Waiting on a review' },
  approved: { label: 'Approved', tone: 'success', hint: 'Approved — ready to send to a swarm' },
  done: { label: 'Done', tone: 'success', hint: 'Delivered' },
};

/** One mapping for a Product story's `stage` — the story list rows, the
 *  Overview stage picker and the epic Children board all read it. Unknown
 *  stages keep their own sentence-cased label with a neutral tone. Done is
 *  success, never the accent (accent means selected). */
export function storyStage(raw: string | null | undefined): StatusInfo {
  const k = (raw ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_');
  const info = STAGE_INFO[k];
  if (info) return { key: k, ...info };
  return { key: k || 'unknown', label: k ? sentenceCase(k) : 'Unknown', tone: 'neutral' };
}

// ---------------------------------------------------------------------------
// Design Hall review status
// ---------------------------------------------------------------------------

const DESIGN_INFO: Record<string, Omit<StatusInfo, 'key'>> = {
  draft: { label: 'Draft', tone: 'neutral' },
  review: { label: 'In review', tone: 'warning' },
  approved: { label: 'Approved', tone: 'success' },
  shipped: { label: 'Shipped', tone: 'info' },
  archived: { label: 'Archived', tone: 'neutral' },
};

/** A Design Hall artifact's review status (the artifact header's status menu,
 *  cards, the graph strip, brand-kit "used in"). Unknown statuses keep their
 *  own sentence-cased label with a neutral tone. */
export function designStatus(raw: string | null | undefined): StatusInfo {
  const k = (raw ?? '').trim().toLowerCase();
  const info = DESIGN_INFO[k];
  if (info) return { key: k, ...info };
  return { key: k || 'unknown', label: k ? sentenceCase(k) : 'Unknown', tone: 'neutral' };
}

// ---------------------------------------------------------------------------
// Badge tones (lib/components/Badge.svelte)
// ---------------------------------------------------------------------------

/** The `.chip` tone vocabulary `Badge` renders. `accent` marks a selection or
 *  "yours", never a status. */
export type BadgeTone = 'ok' | 'warn' | 'bad' | 'info' | 'neutral' | 'accent';

const BADGE_OF: Record<Tone, BadgeTone> = {
  success: 'ok',
  warning: 'warn',
  danger: 'bad',
  info: 'info',
  neutral: 'neutral',
};

/** Semantic status tone → the Badge / `.chip` tone. */
export function badgeTone(tone: Tone): BadgeTone {
  return BADGE_OF[tone];
}

/** `hello_ack.boot_restore` (ws.md): what the daemon's boot restore did. */
export interface BootRestoreLike {
  kept_running?: number;
  suspended?: number;
}

/**
 * The "Otto restarted" toast body, or null when the restart touched no
 * session (nothing worth interrupting the user for).
 */
export function restartSummaryText(r: BootRestoreLike | null | undefined): string | null {
  const kept = Math.max(0, r?.kept_running ?? 0);
  const suspended = Math.max(0, r?.suspended ?? 0);
  if (kept === 0 && suspended === 0) return null;
  const plural = (n: number) => (n === 1 ? 'session' : 'sessions');
  const parts: string[] = [];
  if (kept > 0) parts.push(`${kept} ${plural(kept)} kept running`);
  if (suspended > 0) {
    parts.push(
      `${suspended}${kept > 0 ? '' : ` ${plural(suspended)}`} suspended — ${suspended === 1 ? 'it resumes' : 'they resume'} when you open ${suspended === 1 ? 'it' : 'them'}`,
    );
  }
  return parts.join(' · ');
}
