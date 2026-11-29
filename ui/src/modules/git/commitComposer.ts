// The WIP commit composer's text and in-flight agent draft, kept OUTSIDE the
// panel: leaving the Git page (or picking a commit) unmounts WipPanel, which
// used to throw away a typed summary/description. Per repo, per window:
// sessionStorage for the text (a reload keeps it, another window doesn't share
// it), module memory for the request. A draft runs only when the person asks,
// and closing the last panel showing its repo cancels it — the agent never
// keeps spending tokens on a message nobody is waiting for.
//
// Kept apart from the git store on purpose: this is composer state, not
// repo/fetch state.

import { postNdjsonStream } from '../../lib/api/client';
import type { DraftCommitMessageResp, DraftCommitStreamLine } from '../../lib/api/types';

export interface ComposerText {
  subject: string;
  body: string;
  /** When the agent's message landed (the byline), null when hand-written. */
  draftedAt: number | null;
  /** The fields hold what the running draft streamed, untouched by hand — a
   *  panel remounted mid-stream (or after it ended) keeps them the agent's. */
  agent?: boolean;
}

const EMPTY: ComposerText = { subject: '', body: '', draftedAt: null };
const key = (repoId: string): string => `otto_commit_composer:${repoId}`;

/** The saved summary / description for `repoId` (empty when none). */
export function readComposer(repoId: string): ComposerText {
  try {
    const raw = sessionStorage.getItem(key(repoId));
    if (!raw) return { ...EMPTY };
    const v = JSON.parse(raw) as Partial<ComposerText>;
    return {
      subject: typeof v.subject === 'string' ? v.subject : '',
      body: typeof v.body === 'string' ? v.body : '',
      draftedAt: typeof v.draftedAt === 'number' ? v.draftedAt : null,
      agent: v.agent === true,
    };
  } catch {
    return { ...EMPTY };
  }
}

/** Save what the composer shows now (empty text clears the entry). */
export function writeComposer(repoId: string, s: ComposerText): void {
  try {
    if (!s.subject && !s.body) sessionStorage.removeItem(key(repoId));
    else sessionStorage.setItem(key(repoId), JSON.stringify(s));
  } catch {
    /* blocked / over quota — the composer still works, it just won't persist */
  }
}


const inflight = new Map<string, Promise<DraftCommitMessageResp>>();
// What a running draft has streamed so far, and the panels showing its repo:
// a second panel on the same repo follows it live.
const live = new Map<string, string>();
const sinks = new Map<string, Set<(text: string) => void>>();
const controllers = new Map<string, AbortController>();
const watchers = new Map<string, number>();

/** Start (or join) the agent draft for `repoId` — on the person's request only. */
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
  p.catch(() => {}).finally(() => {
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

/** Abort and forget any in-flight agent draft for `repoId`. */
export function cancelDraft(repoId: string): void {
  controllers.get(repoId)?.abort();
  controllers.delete(repoId);
  inflight.delete(repoId);
  live.delete(repoId);
}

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

/** The draft still running for `repoId`, if any (another panel on the repo
 *  shows its spinner). */
export function draftInFlight(repoId: string): Promise<DraftCommitMessageResp> | null {
  return inflight.get(repoId) ?? null;
}

/** A panel shows `repoId`; the returned unwatch is its close. When the last
 *  panel closes (and none reopens in the same turn — a remount), the running
 *  draft is cancelled: its request aborts and the daemon stops the agent. */
export function watchComposer(repoId: string): () => void {
  watchers.set(repoId, (watchers.get(repoId) ?? 0) + 1);
  let done = false;
  return () => {
    if (done) return;
    done = true;
    const n = (watchers.get(repoId) ?? 1) - 1;
    if (n > 0) return void watchers.set(repoId, n);
    watchers.delete(repoId);
    setTimeout(() => { if (!watchers.get(repoId)) cancelDraft(repoId); }, 0);
  };
}
