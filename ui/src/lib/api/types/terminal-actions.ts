// Terminal session actions and input provenance
import type { WsTermInputTrailEntry as RuntimeInputTrailEntry } from '../../components/termProtocol';

export type {
  InspectProcessesResponse as RuntimeInspectProcessesResp,
  SelectiveStopReport as RuntimeSelectiveStopReport,
} from './processes';
export type { RuntimeInputTrailEntry };
export type RuntimeInputTrailFrame =
  | ({ type: 'input_trail' } & RuntimeInputTrailResp)
  | { type: 'input_origin'; entry: RuntimeInputTrailEntry };

export interface RuntimeStopProcessesReq {
  selected_pids: number[];
}

export interface RuntimeInputTrailResp {
  entries: RuntimeInputTrailEntry[];
}

export interface RuntimeStayAwakeResp {
  scope: RuntimeStayAwakeScope;
  keeps_awake: boolean;
}

export type RuntimeStayAwakeScope =
  | { mode: 'off' }
  | { mode: 'until_build_exits'; build_id: string; command: string; armed_at_ms: number }
  | { mode: 'pinned' };

export interface RuntimeSetStayAwakeReq {
  mode: 'off' | 'until_build_exits';
  build_id?: string | null;
  command?: string | null;
}

export interface RuntimeBuildExitReq {
  build_id?: string | null;
  exit_code?: number;
}

export interface RuntimeBuildExitResp {
  released: boolean;
  scope: RuntimeStayAwakeScope;
  keeps_awake: boolean;
}
