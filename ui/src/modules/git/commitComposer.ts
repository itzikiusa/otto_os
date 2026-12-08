// The WIP commit composer's text and in-flight agent draft, kept OUTSIDE the
// panel so they survive navigation: leaving the Git page (or picking a commit)
// unmounts WipPanel, which used to throw away a typed summary/description and
// — worse — the agent draft the person asked for (its reply landed in a dead
// component). Per repo, per window: sessionStorage for the text (a reload
// keeps it, another window doesn't share it), module memory for the request.
// A draft starts only on the person's press, and ends with Cancel or when its
// purpose does: the repo's tab closes, a commit lands, or nothing is left to
// draft (lib/wipEnd.ts) — a tab switch never throws it away.
//
// Kept apart from the git store on purpose: this is composer state, not
// repo/fetch state.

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
  /** A draft that finished while no panel was showing this repo. */
  pending?: DraftCommitMessageResp | null;
}

const EMPTY: ComposerText = { subject: '', body: '', draftedAt: null };
const key = (repoId: string): string => `otto_commit_composer:${repoId}`;

function read(repoId: string): Stored {
  try {
    const raw = sessionStorage.getItem(key(repoId));
    if (!raw) return { ...EMPTY };
    const v = JSON.parse(raw) as Partial<Stored>;
    return {
      subject: typeof v.subject === 'string' ? v.subject : '',
      body: typeof v.body === 'string' ? v.body : '',
      draftedAt: typeof v.draftedAt === 'number' ? v.draftedAt : null,
      agent: v.agent === true,
      pending: v.pending && typeof v.pending.message === 'string' ? v.pending : null,
    };
  } catch {
    return { ...EMPTY };
  }
}

function write(repoId: string, s: Stored): void {
  try {
    if (!s.subject && !s.body && !s.pending) sessionStorage.removeItem(key(repoId));
    else sessionStorage.setItem(key(repoId), JSON.stringify(s));
  } catch {
    /* blocked / over quota — the composer still works, it just won't persist */
  }
}


/** The saved summary / description for `repoId` (empty when none). */
export function readComposer(repoId: string): ComposerText {
  const { subject, body, draftedAt, agent } = read(repoId);
  return { subject, body, draftedAt, agent };
}

/** Save what the composer shows now (empty text clears the entry). */
export function writeComposer(repoId: string, text: ComposerText): void {
  write(repoId, { ...text, pending: read(repoId).pending ?? null });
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
const watchers = new Map<string, number>();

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
// Its tab closed, a commit landed, or nothing is left to draft: the message
// it was writing has no purpose any more.
onWipEnd(cancelDraft);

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
export function watchComposer(repoId: string): () => void {
  watchers.set(repoId, (watchers.get(repoId) ?? 0) + 1);
  let done = false;
  return () => {
    if (done) return;
    done = true;
    const n = (watchers.get(repoId) ?? 1) - 1;
    if (n <= 0) watchers.delete(repoId);
    else watchers.set(repoId, n);
  };
}

/** G-139: Undo of a commit just made — a soft reset to its parent that keeps
 *  the changes staged; the daemon refuses (409) once the commit is on a
 *  remote or when HEAD moved since. */
export async function undoCommit(repoId: string, sha: string): Promise<RepoStatusResp> {
  const r = await api.post<ResetResp>(`/repos/${repoId}/reset`, { sha: `${sha}~1`, mode: 'soft', expected_head: sha, unpublished_only: true });
  toasts.info('Commit undone', 'Its changes are staged again.');
  return r.status;
}
