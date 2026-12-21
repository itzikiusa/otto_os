// The toolbar builds all rows synchronously so nothing shifts under the pointer.
// Only a council needs the relay composer, answer reader and model labels.
import type { RuntimeProviderOrSlug, RuntimeSession } from '../../../lib/api/types';
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { loadErrorText } from '../../../lib/loadError';
import { agentProviders, harnessLabel, providerReadiness, sessionProviderSlug } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { relayTargets } from '../threadRelayTargets';
import { threads } from '../threadsStore.svelte';
import { councilMembers, councilOf } from './council';
import { isRuntimeProvider, runtimeThreads } from './runtimeThreads.svelte';

const membersOf = (id: string) => councilMembers(Object.values(runtimeThreads.byId), id);
const loadActions = () => import('./councilStore.svelte');
type Actions = Awaited<ReturnType<typeof loadActions>>;

/** Capture the same owner and council for the menu, chunk load and any retry.
 *  Offer to retry only the import, never replay a command that already ran. */
function seatAction(id: string) {
  const owner = auth.me?.id;
  const council = councilOf(runtimeThreads.get(id))?.id;
  const current = () => {
    const seat = runtimeThreads.get(id);
    return owner === auth.me?.id && !!seat && councilOf(seat)?.id === council;
  };
  return (run: (actions: Actions) => void | Promise<void>) => {
    const invoke = () => {
      if (!current()) return;
      void loadActions().then(
        (actions) => { if (current()) return run(actions); },
        (error) => {
          if (current()) toasts.push('error', 'Couldn’t load council actions', loadErrorText(error), 12000,
            { action: { label: 'Try again', run: invoke } });
        },
      ).catch((e) => toastError('Couldn’t run council action', e));
    };
    return invoke;
  };
}

/** The agents that may judge `id`'s council: seat 1's first. */
export function judgeChoices(id: string): string[] {
  const c = membersOf(id);
  const first = c?.seats[0] ? sessionProviderSlug(c.seats[0]) : 'claude';
  return [first, ...agentProviders().filter((p) => p !== first && isRuntimeProvider(p, auth.meta))];
}

/** A seat's or the synthesis's result actions (its chip menu, its ⋯). */
export function answerItems(id: string): MenuItem[] {
  // Warm the chunk while the menu is open. A failed prefetch is retried on selection.
  void loadActions().catch(() => {});
  const onSelect = seatAction(id);
  const own = new Set([id, ...(membersOf(id)?.seats ?? []).map((s) => s.id)]);
  const targets = relayTargets(id).filter((t) => !own.has(t.id)).slice(0, 12);
  return [
    { label: 'Copy answer', icon: 'copy', action: onSelect((a) => a.copyAnswer(id)) },
    { label: 'Keep this seat', icon: 'check', action: onSelect((a) => a.keepSeat(id)) },
    { label: 'Continue with this answer', icon: 'edit', action: onSelect((a) => a.continueWithAnswer(id)) },
    {
      label: 'Send to a thread',
      icon: 'send',
      disabled: targets.length === 0,
      title: targets.length ? undefined : 'No other open threads',
      children: targets.map((t) => ({ label: t.title, action: onSelect((a) => a.sendAnswer(id, t.id)) })),
    },
  ];
}

/** The council items of a council thread's ⋯ (none for any other thread). */
export function councilMenuItems(id: string): MenuItem[] {
  const c = membersOf(id);
  if (!c) return [];
  const onSelect = seatAction(id);
  const busy = (s: RuntimeSession) => s.status === 'working' || s.status === 'starting' || s.status === 'awaiting_permission';
  const waiting = c.seats.filter(busy).length;
  const why = c.synthesis && busy(c.synthesis)
    ? 'Waiting for the last comparison'
    : waiting === 1 ? 'One model is still working' : waiting ? `${waiting} models are still working` : undefined;
  return [
    { label: 'Open side by side', icon: 'grid', action: onSelect((a) => threads.openGroup(a.sideBySideIds(c.seats, c.synthesis))) },
    { label: 'Ask every model…', icon: 'send', action: onSelect((a) => a.askEverySeat(id)) },
    {
      label: 'Compare answers with',
      icon: 'sparkle',
      disabled: !!why,
      title: why,
      children: judgeChoices(id).map((p) => ({
        label: harnessLabel(p),
        disabled: !providerReadiness(p).available,
        action: onSelect((a) => a.synthesizeWith(id, p as RuntimeProviderOrSlug)),
      })),
    },
    ...answerItems(id),
  ];
}
