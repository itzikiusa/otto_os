import type { Id } from './core';

export type TriggerKind = 'schedule' | 'webhook' | 'event' | 'chat';

/** Exact record passed as input.event for review_changed. */
export interface TriggerReviewIdentity {
  workspace_id: Id;
  review_id: Id;
  repo_id: Id;
  pr?: number;
  head_sha?: string;
}

/** A workflow trigger row from the database. */
export interface WorkflowTrigger {
  revision?: number; // Settings revision for optimistic updates on supported daemons.
  id: Id;
  workflow_id: Id;
  kind: TriggerKind;
  /** Event triggers accept queue_if_busy. Events and schedules accept max_queue_minutes. */
  spec: Record<string, unknown>;
  enabled: boolean;
  created_at: string;
  /** When the schedule was last (re)armed — created, resumed, or re-timed.
   *  Runs missed before it are never caught up. Null on pre-0151 rows. */
  armed_at?: string | null;
  /** When the trigger last fired or was refused. Null = never fired. */
  last_fired_at?: string | null;
  /** What that attempt came to. */
  last_outcome?: TriggerOutcome | null;
  /** Event deliveries for this trigger, on list responses. */
  event_stats?: {
    waiting: number; expired: number; overflow: number; duplicates: number;
    overlap_sha: string | null; no_op_runs: number;
  };
  /** The short reason of a `rejected` attempt. */
  last_detail?: string | null;
}

/** Outcome of a trigger's latest attempt: a run started, a run queued behind
 *  the parallel-run cap, or no run (`last_detail` says why). */
export type TriggerOutcome = 'started' | 'queued' | 'rejected';

export interface CreateTriggerReq {
  kind: TriggerKind;
  spec?: Record<string, unknown>;
  enabled?: boolean;
}

export interface UpdateTriggerReq {
  spec?: Record<string, unknown>;
  enabled?: boolean;
}
