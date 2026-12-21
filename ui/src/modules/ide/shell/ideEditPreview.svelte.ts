// A language server's multi-file / multi-step edit waiting in the Rename preview
// (IdeRenameModal), answered by Apply or Cancel (shell/ideServerEdits.ts).

import type { IdeRenameEdit } from '../store/ideTypes';
import type { RefactorUndoConflictResolution, RefactorUndoPlan } from './ideRefactorUndo';
import type { FileDiffPreview } from './ideTextEdits';

export type IdePreviewOperation =
  | {
      id: string;
      step: number;
      kind: 'create';
      path: string;
      overwrite?: boolean;
      skipped?: boolean;
    }
  | {
      id: string;
      step: number;
      kind: 'rename';
      path: string;
      oldPath: string;
      newPath: string;
      overwrite?: boolean;
      skipped?: boolean;
    }
  | {
      id: string;
      step: number;
      kind: 'edit';
      path: string;
      occurrences: number;
      preview_lines: { line: number; before: string; after: string }[];
      diff: FileDiffPreview;
    };

export interface IdeEditPreview {
  title: string;
  files: IdeRenameEdit[];
  /** Ordered create / edit / rename steps in exact execution order. */
  operations?: IdePreviewOperation[];
  /** The files written straight to disk, which ⌘Z in the editor does not undo. */
  note?: string;
  decide: (apply: boolean) => void;
  /** Unified multi-file refactor undo plan preview (OT-16.02). */
  undo?: {
    plan: RefactorUndoPlan;
    decide: (resolutions: Record<string, RefactorUndoConflictResolution> | null) => void;
  };
}

export const ideEditPreview = $state<{ current: IdeEditPreview | null }>({ current: null });
