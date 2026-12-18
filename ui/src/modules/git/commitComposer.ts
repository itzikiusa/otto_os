// The WIP commit composer's text and in-flight agent draft, kept OUTSIDE the
// panel so they survive navigation: leaving the Git page (or picking a commit)
// unmounts WipPanel, which used to throw away a typed summary/description and
// — worse — the agent draft the person asked for (its reply landed in a dead
// component). Per repo: localStorage for the text, so a quit, an update or a
// second window keeps it (G-137; entries untouched for DRAFT_TTL_MS go),
// module memory for the request.
// A draft starts only on the person's press, and ends with Cancel or when its
// purpose does: the repo's tab closes, a commit lands, or nothing is left to
// draft (lib/wipEnd.ts) — a tab switch never throws it away.
//
// Kept apart from the git store on purpose: this is composer state, not
// repo/fetch state.

import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { api, postNdjsonStream } from '../../lib/api/client';
import { toasts } from '../../lib/toast.svelte';
import { onWipEnd } from '../../lib/wipEnd';
import type { DraftCommitMessageResp, DraftCommitStreamLine, RepoStatusResp, ResetResp } from '../../lib/api/types';

export interface ComposerText {
  subject: string;
  body: string;
  /** When the agent's message landed (the byline), null when hand-written. */
  draftedAt: number | null;
  /** The fields hold what the running draft streamed, untouched by hand — a
   *  panel remounted mid-stream (or after it ended) keeps them the agent's. */
  agent?: boolean;
}

interface Stored extends ComposerText {
  branch?: string;
  staged?: string[];
  stagedCount?: number;
  at?: number;
  /** A draft that finished while no panel was showing this repo. */
  pending?: DraftCommitMessageResp | null;
}

const EMPTY: ComposerText = { subject: '', body: '', draftedAt: null };
const key = (repoId: string): string => `otto_commit_composer:${repoId}`;
const DRAFT_TTL_MS = 14 * 24 * 3600_000;

// The most recent entry stays at the old key, readable by older builds.
// Keep siblings in the same atomic write so switching branches cannot make
// one draft overwrite another, even if the two messages happen to match.
const active = new Map<string, string>();
function entries(repoId: string): Stored[] {
  try {
    const raw = localStorage.getItem(key(repoId)) ?? sessionStorage.getItem(key(repoId));
    if (!raw) return [];
    const parsed = safeJsonParseObject<Record<string, unknown>>(raw, {});
    if (Object.keys(parsed).length === 0) return [];
    const { others, ...first } = parsed as unknown as Stored & { others?: Stored[] };
    return [first, ...(Array.isArray(others) ? others : [])]
      .filter((v) => v && (typeof v.at !== 'number' || Date.now() - v.at <= DRAFT_TTL_MS))
      .map((v) => ({
        ...v,
        subject: typeof v.subject === 'string' ? v.subject : '',
        body: typeof v.body === 'string' ? v.body : '',
        draftedAt: typeof v.draftedAt === 'number' ? v.draftedAt : null,
        agent: v.agent === true,
        pending: v.pending && typeof v.pending.message === 'string' ? v.pending : null,
      }));
  } catch { return []; }
}

function read(repoId: string, branch = active.get(repoId)): Stored {
  const all = entries(repoId);
  return (branch === undefined ? all[0] : all.find((s) => s.branch === branch || s.branch === undefined)) ?? { ...EMPTY };
}

function write(repoId: string, s: Stored, branch = active.get(repoId)): void {
  try {
    const all = entries(repoId).filter((v) => v.branch !== undefined && v.branch !== branch);
    if (s.subject || s.body || s.pending) all.unshift({ ...s, branch, at: Date.now() });
    const [first, ...others] = all;
    if (!first) localStorage.removeItem(key(repoId));
    else localStorage.setItem(key(repoId), JSON.stringify({ ...first, others }));
    sessionStorage.removeItem(key(repoId));
  } catch {
    /* blocked / over quota — the composer still works, it just won't persist */
  }
}

/** Only suggest a cross-branch copy, never silently apply it. */
export function activateComposer(repoId: string, branch: string): Stored | undefined {
  if (active.has(repoId) && active.get(repoId) !== branch && inflight.has(repoId)) cancelDraft(repoId);
  active.set(repoId, branch);
  return entries(repoId).find((d) => d.branch && d.branch !== branch && (d.subject || d.body));
}

/** The saved summary / description for `repoId` (empty when none). */
export function readComposer(repoId: string): ComposerText {
  const { subject, body, draftedAt, agent } = read(repoId);
  return { subject, body, draftedAt, agent };
}

/** Save what the composer shows now (empty text clears the entry). */
export function writeComposer(repoId: string, text: ComposerText, staged?: string[], stagedCount = staged?.length): void {
  write(repoId, { ...text, staged, stagedCount, pending: read(repoId).pending ?? null });
}

/** A draft that finished while the panel was away — handed out once. */
export function takePendingDraft(repoId: string): DraftCommitMessageResp | null {
  const s = read(repoId);
  if (!s.pending) return null;
  write(repoId, { ...s, pending: null });
  return s.pending;
}

const inflight = new Map<string, Promise<DraftCommitMessageResp>>();
// What a running draft has streamed so far, and the panels showing its repo:
// a panel remounted (or opened) mid-stream follows it live, not the dead one.
const live = new Map<string, string>();
const sinks = new Map<string, Set<(text: string) => void>>();
const controllers = new Map<string, AbortController>();
type CommitListener = (message: string, next: ComposerText) => void;
const watchers = new Map<string, Set<CommitListener>>();

/** Start (or join) the agent draft for `repoId` — on the person's press only.
 *  If no panel is watching the repo when it lands, the reply is parked for
 *  {@link takePendingDraft}. */
export function startDraft(
  repoId: string,
  run: (signal: AbortSignal) => Promise<DraftCommitMessageResp>,
): Promise<DraftCommitMessageResp> {
  const running = inflight.get(repoId);
  if (running) return running;
  const ctl = new AbortController();
  controllers.set(repoId, ctl);
  const p = run(ctl.signal);
  inflight.set(repoId, p);
  p.then(
    (d) => {
      if (!ctl.signal.aborted && !watchers.get(repoId)) write(repoId, { ...read(repoId), pending: d });
    },
    () => {},
  ).finally(() => {
    if (inflight.get(repoId) === p) { inflight.delete(repoId); live.delete(repoId); }
    if (controllers.get(repoId) === ctl) controllers.delete(repoId);
  });
  return p;
}

/** Draft from the diff, streamed: `onText` gets the message so far (subject
 *  first, then body) as the model writes it. A plain JSON answer (an older
 *  daemon) is the draft itself. */
export async function streamCommitDraft(
  repoId: string,
  onText: (text: string) => void,
  signal: AbortSignal,
): Promise<DraftCommitMessageResp> {
  let text = '';
  let done: DraftCommitMessageResp | null = null;
  await postNdjsonStream(`/repos/${repoId}/draft-commit-message`, { stream: true }, (raw) => {
    const line = raw as DraftCommitStreamLine | DraftCommitMessageResp;
    if ('delta' in line) onText((text += line.delta));
    else if ('error' in line) throw new Error(line.error);
    else done = 'done' in line ? line.done : line;
  }, signal);
  if (!done) throw new Error('the draft ended before the message did');
  return done;
}

/** Abort and forget the agent draft for `repoId` — running or parked. */
export function cancelDraft(repoId: string): void {
  controllers.get(repoId)?.abort();
  controllers.delete(repoId);
  inflight.delete(repoId);
  live.delete(repoId);
  const s = read(repoId);
  if (s.pending) write(repoId, { ...s, pending: null });
}
export function composerMessage(subject: string, body: string): string {
  return subject.trim() + (body.trim() ? `\n\n${body.trim()}` : '');
}

// Status can unmount the panel before its reactive save runs. Retire the
// submitted text synchronously on local success, before status or push, but
// preserve a different draft typed while the request was in flight.
onWipEnd((repoId, committed, branch) => {
  if (branch && active.get(repoId) !== branch) {
    const old = read(repoId, branch);
    if (committed !== undefined && composerMessage(old.subject, old.body) === committed) write(repoId, EMPTY, branch);
    return;
  }
  cancelDraft(repoId);
  if (committed === undefined) return;
  const saved = read(repoId);
  const submitted = composerMessage(saved.subject, saved.body) === committed;
  if (submitted) write(repoId, EMPTY);
  // Another window may have saved a different draft in the meantime. A
  // mounted panel must not overwrite it with its own reactive empty save.
  for (const notify of watchers.get(repoId) ?? []) notify(committed, submitted ? EMPTY : saved);
});

/** The running draft for `repoId` streamed `text` so far: every panel showing it hears. */
export function draftText(repoId: string, text: string): void {
  live.set(repoId, text);
  for (const f of sinks.get(repoId) ?? []) f(text);
}

/** The text the running draft has streamed so far ('' when none). */
export const liveDraftText = (repoId: string): string => live.get(repoId) ?? '';

/** A panel showing `repoId` hears its draft's text; returns the unsubscribe. */
export function onDraftText(repoId: string, fn: (text: string) => void): () => void {
  const set = sinks.get(repoId) ?? new Set();
  sinks.set(repoId, set.add(fn));
  return () => {
    if (set.delete(fn) && !set.size) sinks.delete(repoId);
  };
}

/** The draft still running for `repoId`, if any (a remounted panel resumes
 *  its spinner on it). */
export function draftInFlight(repoId: string): Promise<DraftCommitMessageResp> | null {
  return inflight.get(repoId) ?? null;
}

/** A panel shows `repoId`: replies land in it, not the parking slot. */
export function watchComposer(repoId: string, oncommit: CommitListener = () => {}): () => void {
  const set = watchers.get(repoId) ?? new Set<CommitListener>();
  watchers.set(repoId, set.add(oncommit));
  return () => {
    if (set.delete(oncommit) && !set.size) watchers.delete(repoId);
  };
}

/** G-139: Undo of a commit just made — a soft reset to its parent that keeps
 *  the changes staged; the daemon refuses (409) once the commit is on a
 *  remote or when HEAD moved since. */
export async function undoCommit(repoId: string, sha: string, submitted: ComposerText, branch: string): Promise<RepoStatusResp> {
  // expected_head alone cannot distinguish a new branch made at the same tip.
  const current = await api.get<RepoStatusResp>(`/repos/${repoId}/status?fresh=true`, undefined, { noDedupe: true });
  if (!branch || current.branch !== branch || current.status_error) throw new Error('Return to the original branch before undoing this commit.');
  const r = await api.post<ResetResp>(`/repos/${repoId}/reset`, { sha: `${sha}~1`, mode: 'soft', expected_head: sha, unpublished_only: true });
  // The panel normally unmounted when History selected the new commit.
  // A new message or a draft that started in the meantime takes precedence.
  const saved = read(repoId, branch);
  const drafting = active.get(repoId) === branch && inflight.has(repoId);
  if (!saved.subject && !saved.body && !saved.pending && !drafting) write(repoId, submitted, branch);
  toasts.info('Commit undone', 'Its changes are staged again.');
  return r.status;
}
