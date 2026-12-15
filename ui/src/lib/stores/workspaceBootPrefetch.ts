// Parallel boot prefetch for workspaces + cached workspace sessions (S-4).
//
// Starts `/workspaces`, `/workspaces/__scratch__`, and the saved workspace's
// `/sessions` requests right alongside `auth.boot()` when a token is already
// stored, eliminating the serial `auth.boot() -> shell mount -> ws.load()`
// waterfall before the first agent terminal can open its WebSocket.

import { api } from '../api/client';
import type { Session, Workspace, WorkspaceWithRole } from '../api/types';
import { lsGet } from '../storage';
import { winKey } from '../win';
import { SCRATCH_WORKSPACE_ID } from './sessionScope';

const LS_CURRENT = 'otto_workspace';
const PREFETCH_MAX_AGE_MS = 10_000;

export interface WorkspaceBootPrefetch {
  token: string;
  saved: string | null;
  startedAt: number;
  workspaces: Promise<WorkspaceWithRole[]>;
  scratch: Promise<Workspace | null>;
  ownSessions: Promise<Session[]> | null;
  scratchSessions: Promise<Session[]> | null;
}

let inflight: WorkspaceBootPrefetch | null = null;

/** Kick off workspace + saved-workspace session fetches in parallel with
 *  `auth.boot()`. Safe to call before auth settles: rejections are caught
 *  silently here and re-observed only if `ws.load()` consumes the entry. */
export function prefetchWorkspaceBoot(token: string | null): void {
  if (!token) return;
  if (inflight && inflight.token === token && Date.now() - inflight.startedAt < PREFETCH_MAX_AGE_MS) return;
  const saved = lsGet(winKey(LS_CURRENT));
  const workspaces = api.get<WorkspaceWithRole[]>('/workspaces');
  workspaces.catch(() => {});
  const scratch = api.get<Workspace>(`/workspaces/${SCRATCH_WORKSPACE_ID}`).catch(() => null);
  let ownSessions: Promise<Session[]> | null = null;
  let scratchSessions: Promise<Session[]> | null = null;
  if (saved && saved !== SCRATCH_WORKSPACE_ID) {
    ownSessions = api.get<Session[]>(`/workspaces/${saved}/sessions`);
    ownSessions.catch(() => {});
    scratchSessions = api.get<Session[]>(`/workspaces/${SCRATCH_WORKSPACE_ID}/sessions`).catch(() => [] as Session[]);
  }
  inflight = { token, saved, startedAt: Date.now(), workspaces, scratch, ownSessions, scratchSessions };
}

/** Consume the prefetched boot requests once if they match the current token. */
export function takeWorkspaceBootPrefetch(token: string | null): WorkspaceBootPrefetch | null {
  const entry = inflight;
  inflight = null;
  if (!entry || !token || entry.token !== token) return null;
  if (Date.now() - entry.startedAt > PREFETCH_MAX_AGE_MS) return null;
  return entry;
}

export function clearWorkspaceBootPrefetch(): void {
  inflight = null;
}

(globalThis as { __ottoTakeWsBoot?: typeof takeWorkspaceBootPrefetch }).__ottoTakeWsBoot = takeWorkspaceBootPrefetch;
