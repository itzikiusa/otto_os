// Ownership evidence and selective stop results from otto-sessions.
export type ProcessOwnership = 'owned_attached' | 'owned_detached' | 'unrelated';

export type OwnershipEvidence =
  | 'session_root'
  | 'direct_descendant'
  | 'same_process_group'
  | 'same_session_id'
  | 'env_session_marker'
  | 'descendant_of_marked_detached'
  | 'no_verified_link';

export interface ProcessSnapshot {
  pid: number;
  ppid: number;
  pgid: number;
  sid: number;
  command: string;
  cwd?: string | null;
  env_session_marker?: string | null;
  listening_ports: number[];
  start_time: number;
}

export interface SessionTreeTarget {
  session_id: string;
  root_pid: number;
  root_pgid: number;
  root_sid?: number | null;
  session_start_time?: number | null;
  workspace_cwd?: string | null;
}

export interface ClassifiedProcess {
  snapshot: ProcessSnapshot;
  ownership: ProcessOwnership;
  evidence: OwnershipEvidence;
  selectable: boolean;
  default_selected: boolean;
  effect_summary: string;
}

export interface SessionStopPlan {
  session_id: string;
  root_pid: number;
  processes: ClassifiedProcess[];
  selected_pids: number[];
  skipped_owned_detached_pids: number[];
  protected_unrelated_pids: number[];
  affected_ports: number[];
  preserved_ports: number[];
}

export type StopSignalResult = 'signaled' | 'already_exited';

export type StopAction =
  | 'stopped'
  | 'already_exited'
  | 'skipped_unselected'
  | 'protected_unrelated'
  | 'failed';

export interface ProcessStopOutcome {
  pid: number;
  command: string;
  ownership: ProcessOwnership;
  action: StopAction;
  detail: string;
}

export interface SelectiveStopReport {
  session_id: string;
  stopped_pids: number[];
  skipped_pids: number[];
  protected_pids: number[];
  failed_pids: number[];
  outcomes: ProcessStopOutcome[];
}

export interface InspectProcessesResponse {
  target: SessionTreeTarget;
  snapshots: ProcessSnapshot[];
  plan: SessionStopPlan;
}
