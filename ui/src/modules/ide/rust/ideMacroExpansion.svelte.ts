// The Macro Expansion dock tab's state (rc.7 should #7): rust-analyzer's recursive
// expansion of the macro at the caret, shown read-only until the next one.

import type { EditorView } from '@codemirror/view';
import { expandMacroInView } from '../../../lib/components/cm-ide-lsp-macro';
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';

class IdeMacroExpansion {
  name = $state('');
  expansion = $state('');
  /** Where it was expanded: the file and the 1-based line. */
  path = $state('');
  line = $state(0);

  /** Expand the macro at the caret of `view` (the file at `path`); true when there was one. */
  async expandAt(view: EditorView, path: string): Promise<boolean> {
    const head = view.state.selection.main.head;
    const at = view.state.doc.lineAt(head);
    try {
      const res = await expandMacroInView(view, at.number, head - at.from + 1);
      if (res === null) {
        toasts.info('rust-analyzer isn’t ready for this file', 'Wait for it to finish indexing, then try again.');
        return false;
      }
      if (res === 'none') {
        toasts.info('No macro to expand here', 'Put the caret on a macro call (vec!, println!) or on a derive’s name. rust-analyzer does not expand built-in derives such as Debug.');
        return false;
      }
      Object.assign(this, { name: res.name, expansion: res.expansion, path, line: at.number });
      return true;
    } catch (e) {
      toasts.error('Couldn’t expand the macro', loadErrorText(e));
      return false;
    }
  }
}

export const ideMacroExpansion = new IdeMacroExpansion();
