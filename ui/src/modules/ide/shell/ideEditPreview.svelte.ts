// A language server's multi-file edit waiting in the Rename preview (IdeRenameModal),
// answered by Apply or Cancel (shell/ideServerEdits.ts).

import type { IdeRenameEdit } from '../store/ideTypes';

export interface IdeEditPreview {
  title: string;
  files: IdeRenameEdit[];
  /** The files written straight to disk, which ⌘Z in the editor does not undo. */
  note?: string;
  decide: (apply: boolean) => void;
}

export const ideEditPreview = $state<{ current: IdeEditPreview | null }>({ current: null });
