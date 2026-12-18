import { formatTime } from './intlCache.ts';
import { mount, unmount } from 'svelte';
import AgentHandoff from './components/AgentHandoff.svelte';
import { ws, SCRATCH_WORKSPACE_ID } from './stores/workspace.svelte';
import { auth } from './stores/auth.svelte';
import { toasts } from './toast.svelte';
import { availableTarget, type HandoffSource } from './agentHandoff';

let open = false;
export function openHandoff(source: HandoffSource) {
  if (open || !source.current()) return;
  const scope = ws.currentId;
  const workspace = scope ? ws.current : { id: SCRATCH_WORKSPACE_ID, name: 'Scratch' };
  const owner = auth.me?.id;
  const route = location.hash;
  if (!workspace || !owner || !auth.can('agents', 'edit')) {
    toasts.error('Couldn’t prepare handoff', 'Open a workspace where you can use agents.');
    return;
  }
  const targets = (scope ? ws.plainAgentSessions : ws.scratchSessions).filter(s => availableTarget(s, workspace.id) && ws.canEditSession(s) &&
    (s.created_by === owner || auth.isRoot || ws.myRole === 'admin')).map(s => ({ ...s }));
  const sessionId = targets.find(s => s.id === ws.activeSessionId)?.id ?? '';
  const app = mount(AgentHandoff, {
    target: document.body,
    props: {
      source, targets, sessionId, workspaceName: workspace.name, capturedAt: formatTime(Date.now()),
      inScope: () => ws.currentId === scope && owner === auth.me?.id && auth.can('agents', 'edit') && location.hash === route,
      onclose() {
        if (!open) return;
        open = false;
        void unmount(app);
      },
    },
  });
  open = true;
}
