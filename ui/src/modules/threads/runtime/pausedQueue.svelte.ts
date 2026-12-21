// Client-side dependent-prompt pause buffer for runtime threads (OT-03.04):
// When a required queued message fails, newly queued dependent prompts are
// parked here instead of firing blindly past the failed prerequisite, and
// downstream server-queued prompts stay paused until explicitly resumed or
// discarded. Cleared on account/identity change so nothing crosses sessions.

import type { ComposerFile } from './runtimeComposer';
import type { QueuedExecutionSettings } from './queuedDrafts';
import type { FailedRequiredPrompt } from './queueRows';

export interface PausedDependentPrompt {
  id: string;
  text: string;
  /** Original raw composer text (before context assembly) for clean Edit restore. */
  draftText: string;
  attachments: ComposerFile[];
  settings: QueuedExecutionSettings;
  created_at: string;
  pausedBy: FailedRequiredPrompt;
  /** Explicit prerequisite IDs for this locally parked prompt. */
  dependsOn?: string[];
}

const EMPTY_PAUSED: readonly PausedDependentPrompt[] = [];
const EMPTY_RESUMED: ReadonlySet<string> = new Set();
const EMPTY_DEPS: Readonly<Record<string, readonly string[]>> = {};

let seq = 0;

export class PausedQueueStore {
  private bySession = $state.raw<Record<string, PausedDependentPrompt[]>>({});
  private resumedBySession = $state.raw<Record<string, Set<string>>>({});
  private depsBySession = $state.raw<Record<string, Record<string, string[]>>>({});

  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.clear());
    }
  }

  clear(): void {
    this.bySession = {};
    this.resumedBySession = {};
    this.depsBySession = {};
  }

  forSession(sessionId: string): readonly PausedDependentPrompt[] {
    return this.bySession[sessionId] ?? EMPTY_PAUSED;
  }

  resumedFor(sessionId: string): ReadonlySet<string> {
    return this.resumedBySession[sessionId] ?? EMPTY_RESUMED;
  }

  dependenciesFor(sessionId: string): Readonly<Record<string, readonly string[]>> {
    return this.depsBySession[sessionId] ?? EMPTY_DEPS;
  }

  /** Set or clear explicit prerequisite IDs for a queued prompt while retaining it. */
  setDependencies(sessionId: string, promptId: string, dependsOn: readonly string[]): void {
    const cleaned = [...new Set(dependsOn.map((id) => id.trim()).filter((id) => id && id !== promptId))];
    const prevMap = this.depsBySession[sessionId] ?? {};
    this.depsBySession = {
      ...this.depsBySession,
      [sessionId]: { ...prevMap, [promptId]: cleaned },
    };
    // If rebinding a locally parked prompt, keep its entry in sync too.
    const localList = this.bySession[sessionId];
    if (localList && localList.some((p) => p.id === promptId)) {
      this.bySession = {
        ...this.bySession,
        [sessionId]: localList.map((p) => (p.id === promptId ? { ...p, dependsOn: cleaned } : p)),
      };
    }
    // Rebinding to a non-empty dependency clears any earlier resumed bypass for this ID.
    if (cleaned.length > 0 && this.resumedBySession[sessionId]?.has(promptId)) {
      const nextResumed = new Set(this.resumedBySession[sessionId]);
      nextResumed.delete(promptId);
      this.resumedBySession = { ...this.resumedBySession, [sessionId]: nextResumed };
    }
  }

  /** Seed server-persisted dependencies fetched from the daemon without overwriting
   *  explicit local edits. */
  syncServerDependencies(sessionId: string, map: Readonly<Record<string, readonly string[]>>): void {
    const cur = this.depsBySession[sessionId] ?? {};
    let changed = false;
    const next: Record<string, string[]> = { ...cur };
    for (const [id, deps] of Object.entries(map)) {
      const list = [...deps];
      const existing = cur[id];
      if (!existing || existing.length !== list.length || existing.some((v, i) => v !== list[i])) {
        next[id] = list;
        changed = true;
      }
    }
    if (changed) {
      this.depsBySession = { ...this.depsBySession, [sessionId]: next };
    }
  }

  enqueue(
    sessionId: string,
    entry: Omit<PausedDependentPrompt, 'id' | 'created_at'>,
  ): PausedDependentPrompt {
    const item: PausedDependentPrompt = {
      ...entry,
      id: `paused-${++seq}`,
      attachments: entry.attachments.map((a) => ({ ...a })),
      settings: { ...entry.settings },
      dependsOn: entry.dependsOn ? [...entry.dependsOn] : [entry.pausedBy.id],
      created_at: new Date().toISOString(),
    };
    const prev = this.bySession[sessionId] ?? [];
    this.bySession = { ...this.bySession, [sessionId]: [...prev, item] };
    return item;
  }

  pop(sessionId: string, id: string): PausedDependentPrompt | null {
    const prev = this.bySession[sessionId];
    if (!prev || prev.length === 0) return null;
    const idx = prev.findIndex((p) => p.id === id);
    if (idx < 0) return null;
    const [removed] = prev.slice(idx, idx + 1);
    const next = prev.filter((p) => p.id !== id);
    if (next.length === 0) {
      const { [sessionId]: _gone, ...rest } = this.bySession;
      this.bySession = rest;
    } else {
      this.bySession = { ...this.bySession, [sessionId]: next };
    }
    return removed;
  }

  discardAll(sessionId: string): PausedDependentPrompt[] {
    const prev = this.bySession[sessionId] ?? [];
    if (prev.length === 0) return [];
    const { [sessionId]: _gone, ...rest } = this.bySession;
    this.bySession = rest;
    return prev;
  }

  markServerResumed(sessionId: string, ids: readonly string[]): void {
    if (ids.length === 0) return;
    const next = new Set(this.resumedBySession[sessionId] ?? []);
    let changed = false;
    for (const id of ids) {
      if (!next.has(id)) {
        next.add(id);
        changed = true;
      }
    }
    if (changed) {
      this.resumedBySession = { ...this.resumedBySession, [sessionId]: next };
    }
  }

  /** Drop resumed markers for server IDs that have left the queue. */
  pruneServerResumed(sessionId: string, activeIds: readonly string[]): void {
    const cur = this.resumedBySession[sessionId];
    if (!cur || cur.size === 0) return;
    const active = new Set(activeIds);
    const next = new Set<string>();
    let changed = false;
    for (const id of cur) {
      if (active.has(id)) next.add(id);
      else changed = true;
    }
    if (!changed) return;
    if (next.size === 0) {
      const { [sessionId]: _gone, ...rest } = this.resumedBySession;
      this.resumedBySession = rest;
    } else {
      this.resumedBySession = { ...this.resumedBySession, [sessionId]: next };
    }
  }

  /** Dispatch one locally paused prompt via `dispatch`. Keeps it parked if
   *  dispatch throws so no prompt is lost. */
  async resumeOne(
    sessionId: string,
    id: string,
    dispatch: (entry: PausedDependentPrompt) => Promise<void>,
  ): Promise<boolean> {
    const entry = this.forSession(sessionId).find((p) => p.id === id);
    if (!entry) return false;
    await dispatch(entry);
    this.pop(sessionId, id);
    return true;
  }

  /** Dispatch all locally paused prompts in FIFO order, stopping immediately
   *  if any prompt fails so remaining downstream prompts stay paused. */
  async resumeAll(
    sessionId: string,
    dispatch: (entry: PausedDependentPrompt) => Promise<void>,
  ): Promise<{ resumed: number; remaining: number; failed: PausedDependentPrompt | null; error?: unknown }> {
    const snapshot = [...this.forSession(sessionId)];
    let resumed = 0;
    for (const entry of snapshot) {
      try {
        await dispatch(entry);
        this.pop(sessionId, entry.id);
        resumed++;
      } catch (error) {
        return {
          resumed,
          remaining: this.forSession(sessionId).length,
          failed: entry,
          error,
        };
      }
    }
    return { resumed, remaining: this.forSession(sessionId).length, failed: null };
  }
}

export const pausedQueue = new PausedQueueStore();
