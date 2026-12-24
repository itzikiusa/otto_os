// The right-click menu of a terminal row in the Agents list. A thread's row
// has the Threads menu; this one keeps its order: open, copy, rename, share,
// then what ends the session.
import type { Session } from '../../lib/api/types';
import { copyWithToast } from '../../lib/clipboard';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { popoutItems } from '../../lib/popoutMenu';
import { ui } from '../../lib/stores/ui.svelte';
import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
import { toastError } from '../../lib/toastError';
import { newScratchSession, newSessionIn } from '../../shell/workspaceActions';

export interface AgentsRowActions {
  onselectmany?: () => void;
  onrename: () => void;
  onshare: () => void;
  /** Manual order only: put the row first. */
  ontop?: () => void;
  workspaceName: (id: string) => string;
}

export function agentsRowMenu(s: Session, { onselectmany, onrename, onshare, ontop, workspaceName }: AgentsRowActions): MenuItem[] {
  const edit = ws.canEditSession(s);
  const other = s.workspace_id !== ws.currentId && s.workspace_id !== SCRATCH_WORKSPACE_ID;
  const status = ws.statusMap[s.id] ?? s.status;
  const home = s.workspace_id && s.workspace_id !== SCRATCH_WORKSPACE_ID ? s.workspace_id : ws.currentId;
  const fresh: MenuItem[] = [
    { separator: true },
    home
      ? { label: `New session in “${workspaceName(home)}”…`, icon: 'plus', action: () => void newSessionIn(home) }
      : { label: 'New session…', icon: 'plus', action: () => (ui.newSessionOpen = true) },
    { label: 'New session (no workspace)…', icon: 'home', action: newScratchSession },
  ];
  const select: MenuItem[] = onselectmany ? [{ label: 'Select', icon: 'square', action: onselectmany }] : [];
  const remove: MenuItem = { label: 'Delete…', icon: 'trash', danger: true, action: () => void ws.requestDeleteSession(s.id) };
  if (s.archived) {
    return edit
      ? [...select, { label: 'Unarchive', icon: 'refresh', action: () => void ws.unarchiveSession(s.id) }, remove, ...fresh]
      : fresh.slice(1);
  }
  return [
    ...select,
    ...(other ? [] : [{ label: 'Open beside', icon: 'split' as const, action: () => void ws.openInSplit(s.id) }]),
    ...(s.cwd ? [{ label: 'Copy folder path', icon: 'copy' as const, action: () => void copyWithToast(s.cwd!, 'folder path') }] : []),
    ...(edit ? [{ label: 'Rename…', icon: 'edit' as const, action: onrename }] : []),
    ...(ontop ? [{ label: 'Move to top', icon: 'arrowUp' as const, action: ontop }] : []),
    ...(other ? [] : [{ separator: true }, { label: 'Share…', icon: 'share' as const, action: onshare }, ...popoutItems(`agents/${s.id}`, s.title)]),
    ...(edit
      ? [
          { separator: true },
          ...(s.kind === 'agent' && (status === 'running' || status === 'working')
            ? [{ label: 'Restart session', icon: 'refresh' as const, action: () => void ws.requestRestart(s.id) }]
            : []),
          { label: 'End session…', icon: 'stop' as const, title: ws.endTitle(s.id), action: () => void ws.requestCloseTab(s.id) },
          { label: 'Archive', icon: 'archive' as const, action: () => void ws.requestArchive(s.id).catch((err: unknown) => toastError('Couldn’t archive the session', err)) },
          remove,
        ]
      : []),
    ...fresh,
  ];
}
