// Canvas, design and budget updates. Keep the run buses in runBuses.svelte.ts.
import type { OttoEvent } from '../api/types';

export class BudgetBus {
  workspaceId: string = $state('');
  dismissed = $state(0);
  tick: number = $state(0);
  provider: string = $state('');
  spendUsd: number = $state(0);
  capUsd: number = $state(0);
  direction: string = $state('');
  apply(provider: string, spendUsd: number, capUsd: number, direction: string, workspaceId = ''): void {
    this.workspaceId = workspaceId;
    this.provider = provider; this.spendUsd = spendUsd; this.capUsd = capUsd; this.direction = direction; this.tick += 1;
  }
}
export const budgetBus = new BudgetBus();

// ---------------------------------------------------------------------------
// canvas_updated — live canvas-document push. The server broadcasts the scene's
// source doc on every file change while an agent edits (and once committed); the
// open Canvas editor subscribes and re-renders the matching scene in place.
// ---------------------------------------------------------------------------

/** Holds the most-recent canvas-document update. The Canvas editor subscribes,
 *  renders `doc` when `sceneId` matches the open scene, and ignores the rest. */
export class CanvasDocBus {
  tick: number = $state(0);
  sceneId: string = $state('');
  /** The opaque canvas doc (`{type:'otto-canvas',format,source,…}`). */
  doc: unknown = $state.raw(null);

  apply(sceneId: string, doc: unknown): void {
    this.sceneId = sceneId;
    this.doc = doc;
    this.tick += 1;
  }
}

export const canvasDocBus = new CanvasDocBus();

// ---------------------------------------------------------------------------
// canvas_refs_changed — a session's referenced Canvas scenes changed. The
// session's Canvas panel subscribes and re-fetches when `sessionId` matches
// the open session.
// ---------------------------------------------------------------------------

export class CanvasRefsBus {
  tick: number = $state(0);
  sessionId: string = $state('');

  apply(sessionId: string): void {
    this.sessionId = sessionId;
    this.tick += 1;
  }
}

export const canvasRefsBus = new CanvasRefsBus();

// ---------------------------------------------------------------------------
// design_artifact_updated / design_link_updated / design_learning_update —
// the Design Hall graph. Events land in a short, sequenced log (several can
// arrive in one tick — a save emits artifact + link events together) so every
// open view processes each one exactly once: it remembers the last `seq` it
// handled and reads `since(lastSeq)` when `seq` changes. A WS reconnect bumps
// `resyncTick` (events were lost → views reload).
// ---------------------------------------------------------------------------

export type DesignBusEvent = Extract<
  OttoEvent,
  { type: 'design_artifact_updated' } | { type: 'design_link_updated' } | { type: 'design_learning_update' }
>;

export class DesignBus {
  /** Sequence number of the newest event (0 = none yet). */
  seq: number = $state(0);
  /** Bumped when events may have been missed (WS reconnect). */
  resyncTick: number = $state(0);
  private log: { seq: number; ev: DesignBusEvent }[] = [];

  apply(ev: DesignBusEvent): void {
    const seq = this.seq + 1;
    this.log.push({ seq, ev });
    if (this.log.length > 200) this.log.splice(0, this.log.length - 200);
    // Only the newest few entries keep their inline `content` (views consume
    // events within a tick); older ones drop it so the log can't pin
    // 200 document bodies — a late reader falls back to re-fetching.
    const old = this.log.length - 1 - DesignBus.KEEP_CONTENT;
    if (old >= 0) {
      const e = this.log[old];
      if (e.ev.type === 'design_artifact_updated' && e.ev.content != null) {
        e.ev = { ...e.ev, content: null };
      }
    }
    this.seq = seq;
  }
  private static readonly KEEP_CONTENT = 16;

  /** Events newer than `after`, oldest first. */
  since(after: number): DesignBusEvent[] {
    return this.log.filter((e) => e.seq > after).map((e) => e.ev);
  }

  resync(): void {
    this.resyncTick += 1;
  }
}

export const designBus = new DesignBus();

// design_assist_updated / design_variants_ready — the design-assist pipeline
// (agent turns + variant runs). Same sequenced-log shape as `designBus`, kept
// separate so graph views don't refresh on every turn state change; the Otto
// panel and the lobby hand-off read it.
export type DesignAssistBusEvent = Extract<
  OttoEvent,
  { type: 'design_assist_updated' } | { type: 'design_variants_ready' }
>;

export class DesignAssistBus {
  seq: number = $state(0);
  resyncTick: number = $state(0);
  private log: { seq: number; ev: DesignAssistBusEvent }[] = [];

  apply(ev: DesignAssistBusEvent): void {
    const seq = this.seq + 1;
    this.log.push({ seq, ev });
    if (this.log.length > 200) this.log.splice(0, this.log.length - 200);
    this.seq = seq;
  }

  since(after: number): DesignAssistBusEvent[] {
    return this.log.filter((e) => e.seq > after).map((e) => e.ev);
  }

  resync(): void {
    this.resyncTick += 1;
  }
}

export const designAssistBus = new DesignAssistBus();
