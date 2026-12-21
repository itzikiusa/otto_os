// Contract mirror: reaching a running workflow step (steer, answer by attention id, typical
// times). Part of lib/api/types (see ../types.ts, the barrel); mirrors docs/contracts/api.md.

/** `RunOverview` fields for the run page's reach. */
export interface RunOverviewReach {
  /** Running steps whose thread takes a person's message now (`steerWorkflowStep`). */
  can_steer?: string[];
  /** Running steps with work in flight: Pause stops them and Resume starts them again. */
  pause_restarts?: string[];
  /** Per step id: median duration over the workflow's last 20 successful runs (≥ 3 samples). */
  steps_typical_ms?: Record<string, number>;
}

/** `HumanEntry` fields for an answer by id and a live steer. */
export interface HumanEntryReach {
  /** `answer`: the runtime request it answered (the attention's `request_id`). */
  request_id?: string;
  /** A live `steer`: into the running turn, or the same step's next turn boundary. */
  delivered?: 'now' | 'queued';
}

/** `POST /workflow-runs/{id}/nodes/{node_id}/steer`. */
export interface SteerWorkflowStepResp {
  delivered: 'now' | 'queued';
}

/** `POST /workflow-runs/{id}/attention/{attention_id}/answer`. */
export interface AnswerWorkflowAttentionResp {
  node_id: string;
  /** The question already had this answer (a repeat). */
  already: boolean;
}
