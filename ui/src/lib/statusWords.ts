// The status WORDS every list row shows (docs/design/guidelines/patterns.md
// "Inbox rows, status words"): one vocabulary app-wide on top of lib/status.ts,
// so a row never shows a bare dot or colour alone.
//   Thread / session rows: Approval · Question (or Needs you) · Failed ·
//     Limited · Working 18 s · Done (Quiet) · Idle (Quiet) · Stopped.
//   Resources (connections, accounts, clusters; resourceWords.ts): Connected ·
//     Reachable · Can’t connect · Needs sign-in · Not checked.
// Each word carries one tone (the semantic tokens --warning / --danger /
// --success; '' is the calm --text-dim). Pure, import-free (unit/statusWords.test.ts).

/** The tone a word is drawn in; '' = calm (no colour). */
export type WordTone = 'warning' | 'danger' | 'success' | '';

/** A word and its tone, ready for a row's status slot. */
export interface StatusWord {
  word: string;
  tone: WordTone;
}

/** Where a row belongs, from its derived state key and unread flag. */
export type InboxClass = 'needs' | 'failed' | 'done' | 'working' | 'rest';

/** `pending`: requests this client knows are waiting on the person for the
 *  thread (its runtime approvals / questions from live events, an MCP
 *  approval card — threadInbox.svelte.ts `kindsOf`) or a subagent of it
 *  that waits: any one makes it "needs you", whatever the row's own status
 *  still says (a provider that keeps running while it waits, an MCP ask). */
export function inboxClass(key: string | null | undefined, unread: boolean, pending = 0): InboxClass {
  if (key === 'needs-you' || pending > 0) return 'needs';
  if (key === 'failed') return 'failed';
  // `running`: alive but idle — a thread whose agent is done while a background
  // command or timer runs (taskStop.ts `withBackgroundState`) stays calm. A
  // background agent makes the thread "Working" (runtimeAgents.ts).
  if (key === 'working' || key === 'stale') return 'working';
  return unread ? 'done' : 'rest';
}

/** The pending requests' kinds → the word a waiting row shows: Question when
 *  every one is a question (or an MCP form), else Approval. */
export function waitingWord(kinds: readonly string[]): 'Approval' | 'Question' {
  return kinds.length > 0 && kinds.every((k) => k === 'question' || k === 'mcp_elicitation') ? 'Question' : 'Approval';
}

/** The status word of a subagent row (a thread working under another one):
 *  exactly Working · Needs you · Done · Failed · Limited · Stopped (Limited:
 *  a failure on the usage limit — `limited`, the state label lib/status.ts gives it),
 *  or Quiet for Done when Otto can't tell that it finished (`quiet`, the same label). */
export function subagentWord(key: string | null | undefined, opts?: { limited?: boolean; quiet?: boolean }): 'Working' | 'Needs you' | 'Done' | 'Quiet' | 'Failed' | 'Limited' | 'Stopped' {
  if (key === 'needs-you') return 'Needs you';
  if (key === 'working' || key === 'running' || key === 'stale') return 'Working';
  if (key === 'failed') return opts?.limited ? 'Limited' : 'Failed';
  if (key === 'stopped') return 'Stopped';
  return opts?.quiet ? 'Quiet' : 'Done';
}

/** "18s", "4m", "1h 5m" for a positive span. `long` (as in `rel`): "18 s",
 *  "4 min", "1 h 5 min". */
export function elapsed(ms: number, opts: { long?: boolean } = {}): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const [sec, min, hour] = opts.long ? [' s', ' min', ' h'] : ['s', 'm', 'h'];
  if (s < 60) return `${s}${sec}`;
  if (s < 3600) return `${Math.floor(s / 60)}${min}`;
  const m = Math.floor((s % 3600) / 60);
  return `${Math.floor(s / 3600)}${hour}${m ? ` ${m}${min}` : ''}`;
}

/** The one status word a row shows, or null (it shows the relative time).
 *  The vocabulary is fixed: Approval · Question · Failed · Limited · Done ·
 *  Working. Limited: a failed turn that hit the provider's usage limit
 *  (`limited`, from the row's state label — lib/status.ts). `quiet` (from the
 *  same label): the agent can't say it finished, so a finished-unread row
 *  reads Quiet instead of Done. */
export function statusWord(
  cls: InboxClass,
  opts: { kinds?: readonly string[]; workingSince?: number | null; now?: number; limited?: boolean; quiet?: boolean } = {},
): string | null {
  switch (cls) {
    case 'needs':
      return waitingWord(opts.kinds ?? []);
    case 'failed':
      return opts.limited ? 'Limited' : 'Failed';
    case 'done':
      return opts.quiet ? 'Quiet' : 'Done';
    case 'working':
      return opts.workingSince && opts.now ? `Working ${elapsed(opts.now - opts.workingSince, { long: true })}` : 'Working';
    default:
      return null;
  }
}

const WARNING_WORDS = new Set(['Approval', 'Question', 'Needs you', 'Limited', 'Needs sign-in']);
const DANGER_WORDS = new Set(['Failed', 'Can’t connect']);
const SUCCESS_WORDS = new Set(['Done', 'Connected']);

/** The one tone of a word of this vocabulary ("Working 18 s" is calm). */
export function wordTone(word: string | null | undefined): WordTone {
  if (!word) return '';
  if (WARNING_WORDS.has(word)) return 'warning';
  if (DANGER_WORDS.has(word)) return 'danger';
  if (SUCCESS_WORDS.has(word)) return 'success';
  return '';
}

/** A session / thread state as lib/status.ts derives it (structural). */
export interface StateLike {
  key: string;
  label?: string;
}

/**
 * The word a session row shows on a page that is not the Threads sidebar
 * (Home, Agents): like {@link statusWord}, but a calm row still says what it
 * is — Idle (Quiet when lib/status.ts says so), or Stopped once its process
 * has ended — instead of a time.
 * `unread`: it finished while you looked elsewhere (Done; still Quiet when
 * Otto can't tell that it finished). `kinds`: the
 * pending requests' kinds (Approval vs Question); none known → Needs you.
 */
export function sessionWord(
  state: StateLike,
  opts: { unread?: boolean; kinds?: readonly string[]; workingSince?: number | null; now?: number } = {},
): StatusWord {
  if (state.key === 'stale') return { word: state.label ?? 'Reconnecting…', tone: '' };
  const limited = state.label === 'Limited';
  const quiet = state.label === 'Quiet';
  const cls = inboxClass(state.key, opts.unread === true, opts.kinds?.length ?? 0);
  let word: string;
  if (cls === 'needs') word = opts.kinds?.length ? waitingWord(opts.kinds) : 'Needs you';
  else if (cls === 'rest') word = state.key === 'stopped' || state.key === 'ended' ? 'Stopped' : quiet ? 'Quiet' : 'Idle';
  else word = statusWord(cls, { workingSince: opts.workingSince, now: opts.now, limited, quiet }) ?? 'Idle';
  return { word, tone: wordTone(word) };
}
