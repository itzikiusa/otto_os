import type { Id } from '../api/types';
import { activity } from './activity.svelte';
import { auth } from './auth.svelte';
import { loadedEdits } from './loadedEdits.svelte';
import { transcript } from './transcript.svelte';
import { ws } from './workspace.svelte';
import {
  buildTakeoverSnapshot,
  toWorkspaceTakeoverSummary,
  type TakeoverReason,
  type TakeoverSnapshot,
} from './takeoverAccountability';

export * from './takeoverAccountability';

class TakeoverAccountabilityStore {
  bySession: Record<Id, TakeoverSnapshot> = $state.raw({});

  forSession(id: Id | null): TakeoverSnapshot | null {
    return id ? (this.bySession[id] ?? null) : null;
  }

  private actorName(override?: string): string {
    if (override?.trim()) return override.trim();
    const me = auth.me;
    return me?.display_name?.trim() || me?.username?.trim() || 'You';
  }

  /** Compute a live pre-handoff or pre-takeover accountability snapshot without
   *  mutating store state or restarting any command. */
  preview(sessionId: Id, opts?: { actor?: string; reason?: TakeoverReason; now?: string }): TakeoverSnapshot | null {
    const session = ws.getAnySession(sessionId);
    if (!session) return null;
    const isStructured = session.meta?.runtime === 'structured';
    const conv = transcript.peek(sessionId);
    const hasTranscriptEvidence = Boolean(
      conv && !conv.missed && !conv.error && !conv.unavailable && (conv.transcript != null || conv.turns.length > 0),
    );
    const turns = hasTranscriptEvidence ? conv!.turns : [];
    const liveDraft = conv?.liveDraft ?? '';
    const runtimeRaw = loadedEdits.runtime?.(sessionId);
    const hasRuntimeEvidence = Array.isArray(runtimeRaw);
    const runtimeItems = runtimeRaw ?? [];
    const evidenceAvailable = isStructured ? hasRuntimeEvidence : hasTranscriptEvidence;
    const evidenceUnavailableReason = evidenceAvailable
      ? null
      : isStructured
        ? 'Runtime thread history has not loaded yet.'
        : conv?.error
          ? `Transcript unavailable: ${conv.error}`
          : 'Conversation transcript has not loaded yet.';
    return buildTakeoverSnapshot({
      session,
      liveStatus: ws.statusMap[sessionId] ?? session.status,
      actor: this.actorName(opts?.actor),
      reason: opts?.reason ?? 'handover',
      now: opts?.now,
      tasks: activity.tasks(sessionId),
      summary: activity.summary(sessionId),
      trail: activity.trail(sessionId),
      turns,
      runtimeItems,
      liveDraft,
      evidenceAvailable,
      evidenceUnavailableReason,
    });
  }

  /** Record a human takeover / interruption snapshot and mirror its compact
   *  summary onto `ws.takeovers` so status transitions never silently clear it.
   *  Never restarts a command automatically. */
  capture(sessionId: Id, reason: TakeoverReason, opts?: { actor?: string; now?: string }): TakeoverSnapshot | null {
    const snap = this.preview(sessionId, { ...opts, reason });
    if (!snap) return null;
    this.bySession = { ...this.bySession, [sessionId]: snap };
    ws.recordTakeover(sessionId, toWorkspaceTakeoverSummary(snap));
    return snap;
  }

  /** Explicitly mark the takeover accountability notice as resolved by the human. */
  resolve(sessionId: Id): void {
    if (sessionId in this.bySession) {
      const next = { ...this.bySession };
      delete next[sessionId];
      this.bySession = next;
    }
    ws.clearTakeover(sessionId);
  }
}

export const takeoverAccountability = new TakeoverAccountabilityStore();
