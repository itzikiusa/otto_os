// Contract mirror for docs/contracts/execution-operations.md.
export type * from './ci-analysis';
export type * from './flow-insights';

export interface SubmissionStatusResp {
  submission_id: string;
  status: 'delivered' | 'queued' | 'not_found';
  turn_id?: string;
  queued_id?: string;
  sequence?: number;
}

/** A missing key means the prompt has no prerequisites or has left the queue. */
export type QueueDependencies = Record<string, string[]>;

export interface SetQueueDependenciesReq {
  /** An empty list or omitted field clears all prerequisites. */
  depends_on?: string[];
}

export interface SetQueueDependenciesResp {
  ok: true;
  sequence: number;
}
