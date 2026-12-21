import type { Connection } from '../../lib/api/types';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { connectionList } from '../../lib/stores/connectionList.svelte';

type CopyTools = typeof import('./connectionCopy');
let copyTools: CopyTools | undefined;
export async function loadCopyTools() {
  return copyTools ??= await import('./connectionCopy');
}

export function showProfileMenu(e: MouseEvent, c: Connection, actions: (c: Connection, tools?: CopyTools) => MenuItem[]): void {
  if (copyTools) { ctxMenu.show(e, actions(c, copyTools)); return; }
  // Preserve the trigger and focus synchronously on a cold right-click.
  // Resolve actions before selection so WebKit can perform clipboard
  // writes directly inside the user's click handler.
  ctxMenu.show(e, [{ label: 'Loading actions…', disabled: true }]);
  const seq = ctxMenu.seq;
  const current = connectionList.captureRevision(c);
  const show = (tools?: CopyTools) => {
    if (!ctxMenu.open || ctxMenu.seq !== seq) return;
    if (!current()) { ctxMenu.close(); return; }
    ctxMenu.items = actions(c, tools);
    ctxMenu.seq++;
  };
  void loadCopyTools().then(show, () => show());
}
