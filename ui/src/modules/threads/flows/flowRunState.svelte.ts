// Minimal live status mirror for Thread Flows, safe to import from page:threads
// without pulling threadFlowsStore / flowModel / thread-flows API into the main chunk.
import type { FlowRunStatus } from '../../../lib/api/types';

export interface FlowSessionRef {
  runId: string;
  rootSessionId: string | null;
  status: FlowRunStatus;
  presetName?: string;
  createdAt?: string;
  updatedAt?: string;
}

class FlowRunState {
  bySession = $state.raw<Record<string, FlowSessionRef>>({});

  sync(sessionId: string, ref: FlowSessionRef, live = false): void {
    const cur = this.bySession[sessionId];
    // Compare creation across runs, and revisions within one run.
    const key = cur?.runId === ref.runId ? 'updatedAt' : 'createdAt';
    if (cur && Date.parse(ref[key] ?? '') < Date.parse(cur[key] ?? '')) return;
    if (cur?.runId === ref.runId) {
      ref = { ...ref, presetName: ref.presetName ?? cur.presetName, createdAt: ref.createdAt ?? cur.createdAt, updatedAt: ref.updatedAt ?? cur.updatedAt };
    }
    if (!live && cur && cur.runId === ref.runId && cur.rootSessionId === ref.rootSessionId &&
        cur.status === ref.status && cur.createdAt === ref.createdAt && cur.updatedAt === ref.updatedAt) return;
    this.bySession = { ...this.bySession, [sessionId]: ref };
  }

  forSession(sessionId: string): FlowSessionRef | null {
    return this.bySession[sessionId] ?? null;
  }
}

export const flowRunState = new FlowRunState();
