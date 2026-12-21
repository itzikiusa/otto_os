import { confirmer } from '../../lib/confirm.svelte';

export function createSkillDraftGuard(name: () => string, ondirty: (dirty: boolean) => void) {
  // Unsaved edits in the Edit tab: leaving the tab (or the copy) unmounts the
  // editor, so ask first instead of silently dropping the draft.
  let editorDirty = $state(false);
  function setDirty(d: boolean): void {
    editorDirty = d;
    ondirty(d);
  }
  async function confirmDiscard(): Promise<boolean> {
    if (!editorDirty) return true;
    const ok = await confirmer.ask(`You have unsaved changes to ${name()}. Leaving the editor discards them.`, { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' });
    if (ok) setDirty(false);
    return ok;
  }
  return { setDirty, confirmDiscard };
}
