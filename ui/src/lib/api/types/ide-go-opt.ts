// IDE Go Optimization tools (`/ide/go-opt/*`, crates/otto-ide/src/go_opt).
import type { IdeTargetSpec } from './ide';

export interface GoOptRunReq {
  target: IdeTargetSpec;
  /** Files or folders; empty = every Go module in the project. */
  paths?: string[];
  run_id?: string;
}

export type GoEscapeKind = 'escape' | 'moved' | 'leak' | 'stack' | 'inline' | 'other';

export interface GoEscapeItem { path: string; line: number; col: number; kind: GoEscapeKind; message: string }

export interface GoEscapeResp { items: GoEscapeItem[]; truncated: boolean; error?: string }

export interface GoStructField { name: string; type: string; size: number; align: number }

export interface GoReorderEdit { start_line: number; end_line: number; old_text: string; new_text: string }

export interface GoStructItem {
  path: string;
  package: string;
  name: string;
  line: number;
  size: number;
  optimal_size: number;
  fields: GoStructField[];
  optimal_order: string[];
  edit?: GoReorderEdit;
}

export interface GoStructsResp { items: GoStructItem[]; scanned: number; error?: string }

export type GoProfileKind = 'cpu' | 'heap' | 'allocs' | 'goroutine' | 'block' | 'mutex';

export type GoProfileSource =
  | { source: 'test'; package: string; run?: string; bench?: string; benchtime?: string }
  | { source: 'url'; url: string; seconds?: number };

export type GoProfileCaptureReq = { target: IdeTargetSpec; kind: GoProfileKind; run_id?: string } & GoProfileSource;

export type GoProfileMeta = { id: string; kind: GoProfileKind; created_at: number; bytes: number; label: string } & GoProfileSource;

export interface GoProfilesResp { profiles: GoProfileMeta[] }

export interface GoProfileTopRow { name: string; file?: string; line: number; flat: number; cum: number }

export interface GoFlameNode { name: string; file?: string; line: number; value: number; children?: GoFlameNode[] }

export interface GoProfileView {
  meta: GoProfileMeta;
  sample_types: string[];
  sample_index: string;
  unit: string;
  total: number;
  top: GoProfileTopRow[];
  flame: GoFlameNode;
}
