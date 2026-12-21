import type { Session } from '../../lib/api/types';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { canSwitchSessionSurface, openSessionSurface } from '../../lib/sessionSurface';
import { phoneHandoff } from '../../lib/stores/phoneHandoff.svelte';
import { sessionRoute } from '../../lib/stores/sessionBuckets';
import { takeoverAccountability } from '../../lib/stores/takeoverAccountability.svelte';
import { toasts } from '../../lib/toast.svelte';
import { ws } from '../../lib/stores/workspace.svelte';

export function sessionHandoffItems(session: Session | null): MenuItem[] {
  if (!session) return [];
  const status = ws.statusMap[session.id] ?? session.status;
  const activeAgent = session.kind === 'agent' && (status === 'working' || ws.needsYou[session.id] === true);
  const items: MenuItem[] = [];
  if (activeAgent) {
    items.push({
      label: 'Take over (keep unfinished work)',
      icon: 'hand',
      title: 'Record outstanding requests, last confirmed command, and modified files without restarting any command',
      action: () => {
        const snap = takeoverAccountability.capture(session.id, 'manual_takeover');
        if (snap) {
          toasts.info(
            'Takeover recorded',
            'Unfinished work preserved above the terminal. Interrupted commands are not restarted automatically.',
          );
        }
      },
    });
  }
  if (canSwitchSessionSurface(session)) {
    items.push({
      label: 'Open in Threads',
      icon: 'comment',
      title: 'Same agent and conversation in a chat view',
      action: () => void openSessionSurface(session, 'threads'),
    });
  }
  // Where the session lives (a delegated Threads worker opens as a thread);
  // a terminal link on a light-version phone gets the gate's one-visit way in.
  items.push(...phoneHandoff.menuItem(sessionRoute(session, session.id, ws.sessionById), 'this session'));
  return items;
}
