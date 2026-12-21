// Lazy pages publish a reader for their selected item while mounted. The
// shell pays nothing for tracking editor activity until the picker opens.
import type { IdeSymbolNode } from './api/types';
import type { BuildLink, EditorLink, TaskScope } from './workspaceTasks';

export type EditorSnapshot = {
  files: EditorLink[];
  symbols: Record<string, IdeSymbolNode[]>;
  open: (file: EditorLink, line?: number) => void;
};

export type EditorExclusionReason =
  | 'remote-ssh'
  | 'collab-room'
  | 'workspace-mismatch'
  | 'outside-root'
  | 'unsaved'
  | 'unavailable'
  | 'virtual';

export type EditorExcludedTab = {
  file: string;
  label: string;
  reason: EditorExclusionReason;
  explanation: string;
  targetKind: 'local' | 'ssh';
  connectionId?: string | null;
  connectionName?: string | null;
};

export type EditorCaptureReport = {
  included: EditorLink[];
  excluded: EditorExcludedTab[];
  owningConnection: { id: string; name: string; root: string } | null;
};

type TaskTargetReaders = {
  editorSearch?: (workspace: string) => EditorSnapshot | undefined;
  ide?: (workspace: string) => EditorLink[];
  ideCaptureReport?: (workspace: string) => EditorCaptureReport;
  ci?: (workspace: string) => BuildLink | null;
  // The workflow recorder and report backlinks interpret ci as Jenkins.
  github?: (workspace: string) => BuildLink | null;
};

// A console can mount after a recording starts. Subscribers must see the
// reader being attached or removed as well as the selection it returns.
export const taskTargets: TaskTargetReaders = $state({});
export const taskPicker = $state<{ scope: TaskScope | null; revision: number }>({ scope: null, revision: 0 });
