// Lazy pages publish a reader for their selected item while mounted. The
// shell pays nothing for tracking editor activity until the picker opens.
import type { IdeSymbolNode } from './api/types';
import type { BuildLink, EditorLink, TaskScope } from './workspaceTasks';

export type EditorSnapshot = {
  files: EditorLink[];
  symbols: Record<string, IdeSymbolNode[]>;
  open: (file: EditorLink, line?: number) => void;
};

type TaskTargetReaders = {
  editorSearch?: (workspace: string) => EditorSnapshot | undefined;
  ide?: (workspace: string) => EditorLink[];
  ci?: (workspace: string) => BuildLink | null;
};

// A console can mount after a recording starts. Subscribers must see the
// reader being attached or removed as well as the selection it returns.
export const taskTargets: TaskTargetReaders = $state({});
export const taskPicker = $state<{ scope: TaskScope | null; revision: number }>({ scope: null, revision: 0 });
