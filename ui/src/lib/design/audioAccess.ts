// Voice Studio is hosted by Design Hall. Its audio APIs still use Product
// grants even on devices where the optional Product page is turned off.
import { auth } from '../stores/auth.svelte';
import { ws } from '../stores/workspace.svelte';

export function canViewAudio(): boolean {
  return auth.can('product', 'view');
}

export function canEditAudio(workspace = ws.currentId): boolean {
  const role = workspace && ws.workspaceById.get(workspace)?.my_role;
  return auth.can('product', 'edit') && (role === 'editor' || role === 'admin');
}
