import type { IdeTargetKind } from './ide';

/** GET /ide/fs/file-range reads an inclusive, one-based range for search previews. */
export interface IdeFileRangeQuery {
  kind?: IdeTargetKind;
  workspace_id?: string;
  connection_id?: string;
  root: string;
  path: string;
  start_line: number;
  end_line: number;
}

export interface IdeFileRangeResp {
  path: string;
  start_line: number;
  end_line: number;
  total_lines: number;
  total_bytes: number;
  lines: string[];
}
