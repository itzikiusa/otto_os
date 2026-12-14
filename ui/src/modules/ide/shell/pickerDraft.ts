/** Mobile and desktop shells can remount the IDE during a resize. Keep the
 * unfinished selection on the in-memory picker, never in durable storage. */
export function newPickerDraft(
  mode: 'create' | 'attach',
  projectId: string | null,
  root: string,
  local: boolean,
  roots: readonly { path: string }[],
) {
  const clean = root.replace(/\/+$/, '');
  const slash = clean.lastIndexOf('/');
  const selectedMap: Record<string, boolean> = {};
  if (mode === 'attach' && local) {
    for (const folder of roots) selectedMap[folder.path] = true;
  }
  return {
    mode, projectId, root, selectedMap, projectName: '', primaryRoot: '',
    parentInput: local && slash > 0 ? clean.slice(0, slash) : '~',
    allFolders: false, filter: '', saving: false, saveIssue: '', editingPath: false,
  };
}
