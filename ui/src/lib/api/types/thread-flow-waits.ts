// What a flow run waits for and how its plan changes while it is open.
// Mirrors crates/otto-flows/src/types.rs (docs/contracts/api.md "Thread
// Flows": "What runs long", "Changes to the plan").
import type { Id } from './core';

/** `command`: a check's command Otto runs. `turn`: an agent's turn. `tool`:
 *  the command, query or tool an agent waits for. */
export type FlowWaitKind = 'command' | 'turn' | 'tool';
/** `look`: look closer, then ask again. `again`: stop it and run it again.
 *  `without`: stop it and go on without it. */
export type FlowWaitWord = 'wait' | 'look' | 'again' | 'without';

export interface FlowWaitAnswer {
  word: FlowWaitWord;
  reason: string;
  /** Another command, or what the agent does instead. */
  how: string;
  look_again_minutes: number | null;
  /** A user id, `ai` or `otto`. */
  by: string;
  at: string;
  /** How long it had run then, and the last line it had printed. */
  elapsed_secs: number;
  last_line: string;
}

/** Something a run waits for. No clock ends it: the lead or a person decides. */
export interface FlowWait {
  id: Id;
  owner: Id;
  key: string;
  kind: FlowWaitKind;
  /** `''` for a `tool` when this reader may not open the run's threads. */
  what: string;
  agent_id: Id | null;
  task_id: Id | null;
  started_at: string;
  ended_at: string | null;
  /** null = unknown. */
  expected_secs: number | null;
  /** Where the expected time comes from. */
  expected_from: string;
  asked_at: string | null;
  facts: string;
  last_line: string;
  /** The question waits for a person. */
  asks_person: boolean;
  look_again_secs: number | null;
  /** The run cannot go on without it: `without` runs it again. */
  needed?: boolean;
  answers: FlowWaitAnswer[];
}

/** `POST /thread-flows/{run_id}/waits/{wait_id}/answer`. */
export interface AnswerFlowWaitReq {
  word: FlowWaitWord;
  reason?: string;
  how?: string;
  look_again_minutes?: number;
}

export interface FlowPlanRepo {
  path: string;
  /** Its folder in the run, once it was added. */
  name: string;
  reason: string;
  work: string;
}

/** A change to an open run's plan: who asked, what the lead decided, what it did. */
export interface FlowPlanChange {
  id: Id;
  status: 'requested' | 'waiting' | 'applied' | 'refused';
  asked_by: string[];
  user: Id | null;
  asked_at: string;
  reason: string;
  evidence: string;
  waiting: Id[];
  repos: FlowPlanRepo[];
  wants: string[];
  decided_at: string | null;
  decision: string;
  agreed_by: string | null;
  added: string[];
  edited: string[];
  dropped: string[];
  checks_added: Id[];
  checks_dropped: Id[];
  notes: string[];
  /** Set while it is open and decided beside the tasks at work. `holds`: the
      tasks that start only after it is applied (`*`: all), null until decided. */
  ahead?: { batch: Id; holds: Id[] | null };
}
