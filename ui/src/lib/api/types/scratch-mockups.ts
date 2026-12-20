import type { IdeTargetSpec } from './ide';

/** Private per-user HTML reviews in the built-in Scratches project. */
export interface ScratchFile {
  path: string;
  size: number;
  modified_at: string;
}

export interface ScratchMockupIndex {
  files: ScratchFile[];
  open: Record<string, number>;
  truncated: boolean;
}

export interface ScratchMockup {
  path: string;
  entry: string;
  pages: string[];
  assets: string[];
  skipped: number;
}

export interface ScratchMockupCopy {
  target: IdeTargetSpec;
  path: string;
  folder: boolean;
}

export interface ScratchPin {
  x: number;
  y: number;
  label: string;
}

export interface ScratchComment {
  id: string;
  path: string;
  entry: string;
  body: string;
  fragment: string;
  pin: ScratchPin | null;
  created_at: string;
  resolved: boolean;
}
