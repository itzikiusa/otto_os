// The permission requests of a Thread Flow run (docs/contracts/api.md "Thread Flows").
import type { Id } from './core';

/** A command an agent's CLI would not run without permission. Allowed means once: this request only.
 *  For a reader who may not open the run's threads (not the person it works for, a workspace admin
 *  or root) `command` and `why` are '', `reason` is null and `holds` is []. */
export interface FlowPermission {
  id: Id;
  request_id: Id;
  thread_id: Id;
  agent_id: Id;
  task_id: Id | null;
  asked_by: string;
  /** The whole command, or the tool and what it was given; known secrets are masked. */
  command: string;
  /** Why the CLI asked, in its own words. */
  reason: string | null;
  /** `deciding`: Otto's check or the deciding AI has it. `waiting`: it waits for a person. */
  status: 'deciding' | 'waiting' | 'allowed' | 'denied' | 'withdrawn';
  /** Why it was decided so or, while it waits, why a person decides. */
  why: string;
  /** A user id, `ai` (a turn of another role) or `otto` (the fixed check). */
  decided_by: string | null;
  /** What it would delete or replace, counted before the decision. */
  holds: { path: string; files: number; bytes: number; uncommitted: number }[];
  /** Answered in Otto's approvals, not on the run. */
  elsewhere: boolean;
  asked_at: string;
  decided_at: string | null;
}
