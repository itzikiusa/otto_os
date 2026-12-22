// Parallel boot prefetch for workspaces + cached workspace sessions (S-4).
//
// Starts `/workspaces`, `/workspaces/__scratch__`, and the saved workspace's
// `/sessions` requests right alongside `auth.boot()` when a token is already
// stored, eliminating the serial `auth.boot() -> shell mount -> ws.load()`
// waterfall before the first agent terminal can open its WebSocket.

import { api, ApiError } from '../api/client';
import { transientStatus } from '../daemonReads';
import type { Session, Workspace, WorkspaceWithRole } from '../api/types';
import { lsGet } from '../storage';
import { winKey } from '../win';
import { SCRATCH_WORKSPACE_ID } from './sessionScope';
import { shownListQuery } from './sessionBuckets';
import type { SessionUpdates } from './sessionPatch';

const LS_CURRENT = 'otto_workspace';
const PREFETCH_MAX_AGE_MS = 10_000;

export interface WorkspaceBootPrefetch {
  token: string;
  saved: string | null;
  startedAt: number;
  sessionQuery: string;
  workspaces: Promise<WorkspaceWithRole[]> | null;
  scratch: Promise<Workspace | null> | null;
  ownSessions: Promise<Session[]> | null;
  scratchSessions: Promise<Session[]> | null;
}

/** Boot-time shown-list requests for the saved workspace (perf G3). */
export interface BootSessions {
  updates: SessionUpdates;
  key: string;
  own: Promise<Session[]>;
  scratch: Promise<Session[]>;
}

let inflight: (WorkspaceBootPrefetch & { controller: AbortController }) | null = null;

/** Kick off workspace + saved-workspace session fetches in parallel with
 *  `auth.boot()`. Safe to call before auth settles: rejections are caught
 *  silently here and re-observed only if `ws.load()` consumes the entry. */
export function prefetchWorkspaceBoot(token: string | null): void {
  if (!token) return;
  if (inflight && inflight.token === token && Date.now() - inflight.startedAt < PREFETCH_MAX_AGE_MS) return;
  clearWorkspaceBootPrefetch();
  const controller = new AbortController();
  const { signal } = controller;
  // If identity takes longer than the retry window, an already-failed
  // speculative read says nothing about the now-authenticated daemon.
  // Discard only that read, preserving refusals and any successful work.
  const observe = (key: 'workspaces' | 'scratch' | 'ownSessions' | 'scratchSessions', error: unknown) => {
    if (inflight?.controller !== controller) return;
    if (error instanceof TypeError || (error instanceof ApiError && transientStatus(error.status))) inflight[key] = null;
  };
  const saved = lsGet(winKey(LS_CURRENT));
  // Use the sidebar's exact query. An unfiltered request downloads every
  // hidden session only to be discarded when the shell starts its own read.
  const sessionQuery = shownListQuery();
  const workspaces = api.get<WorkspaceWithRole[]>('/workspaces', signal);
  workspaces.catch(error => observe('workspaces', error));
  const scratch = api.get<Workspace>(`/workspaces/${SCRATCH_WORKSPACE_ID}`, signal).catch(error => {
    observe('scratch', error);
    return null;
  });
  let ownSessions: Promise<Session[]> | null = null;
  let scratchSessions: Promise<Session[]> | null = null;
  if (saved && saved !== SCRATCH_WORKSPACE_ID) {
    ownSessions = api.get<Session[]>(`/workspaces/${saved}/sessions${sessionQuery}`, signal);
    ownSessions.catch(error => observe('ownSessions', error));
    scratchSessions = api.get<Session[]>(`/workspaces/${SCRATCH_WORKSPACE_ID}/sessions${sessionQuery}`, signal).catch(error => {
      observe('scratchSessions', error);
      return [] as Session[];
    });
  }
  inflight = { controller, token, saved, startedAt: Date.now(), sessionQuery, workspaces, scratch, ownSessions, scratchSessions };
}

/** Consume the prefetched boot requests once if they match the current token. */
export function takeWorkspaceBootPrefetch(token: string | null): WorkspaceBootPrefetch | null {
  const entry = inflight;
  inflight = null;
  if (!entry || !token || entry.token !== token || Date.now() - entry.startedAt > PREFETCH_MAX_AGE_MS) {
    entry?.controller.abort();
    return null;
  }
  return entry;
}

export function clearWorkspaceBootPrefetch(): void {
  inflight?.controller.abort();
  inflight = null;
}

(globalThis as { __ottoTakeWsBoot?: typeof takeWorkspaceBootPrefetch }).__ottoTakeWsBoot = takeWorkspaceBootPrefetch;
