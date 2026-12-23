// Contract mirror: what the workflow list says about each workflow (what starts it, its newest
// run). Part of lib/api/types (see ../types.ts, the barrel); mirrors docs/contracts/api.md.

import type { Id } from './core';

/** What starts a workflow: a trigger without its credential or prompt. */
export interface WorkflowStart {
  kind: string;
  spec: Record<string, unknown>;
}

export interface WorkflowLastRun {
  id: Id;
  status: string;
  /** The stored `overview.state` (absent on rows of older builds). */
  overview_state: string | null;
  attention: boolean;
  ended_at: string | null;
  duration_ms: number | null;
}
