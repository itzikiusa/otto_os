// Actions for an existing council. The new-thread picker lives in councilStage.
import { api } from '../../../lib/api/client';
import { copyWithToast } from '../../../lib/clipboard';
import { loadErrorText } from '../../../lib/loadError';
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { withQuote } from '../../../lib/quote/quote';
import { agentProviders, harnessLabel, providerReadiness, sessionProviderSlug } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import type { RuntimeProviderOrSlug, RuntimeSession } from '../../../lib/api/types';
import { messageThread } from '../relatedMessage';
import { fanOut, relayTargets } from '../threadRelay';
import { threads } from '../threadsStore.svelte';
import { answerOf } from './childThreads';
import { councilMembers } from './council';
import { paneMessage } from './paneMessage.svelte';
import { askSeatsText, councilErrorText, sideBySideIds } from './paneStrip';
import { paneSeatLabel, seatNamer } from './paneSeatLabel';
export { paneSeatLabel, seatNamer };
import { asThreadSession, isRuntimeProvider, runtimeThreads } from './runtimeThreads.svelte';
import { runtimeViews } from './runtimeView.svelte';
import { stopThreadWork } from './taskStops.svelte';

/** The council `id` sits on, from the loaded threads. */
const membersOf = (id: string) => councilMembers(Object.values(runtimeThreads.byId), id);

/** "Ask every seat…": the same text to each open seat, queued behind a turn
 *  that still runs (one prompt per seat, like typing it in each); a stopped
 *  seat restarts to take it, and the sheet says so. */
export async function askEverySeat(id: string): Promise<void> {
  const seats = (membersOf(id)?.seats ?? []).filter((s) => s.status !== 'closed');
  if (!seats.length) return;
  const text = await paneMessage.ask({
    title: 'Ask every model',
    intro: `Send the same message to ${askSeatsText(seats)}, each as its next turn.`,
    confirmLabel: `Ask ${seats.length}`,
    placeholder: 'Follow-up question',
  });
  if (text) await fanOut(seats.map(asThreadSession), text, null, 'seat');
}

/** The agents that may judge `id`'s council: seat 1's first. */
export function judgeChoices(id: string): string[] {
  const c = membersOf(id);
  const first = c?.seats[0] ? sessionProviderSlug(c.seats[0]) : 'claude';
  return [first, ...agentProviders().filter((p) => p !== first && isRuntimeProvider(p, auth.meta))];
}

/** Synthesize with `provider`: the judge opens beside the seats (with four
 *  seats, beside the three most recent — sideBySideIds). */
export async function synthesizeWith(id: string, provider: RuntimeProviderOrSlug): Promise<void> {
  try {
    const judge = await api.post<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}/council/synthesize`, { provider });
    runtimeThreads.put(judge);
    const c = membersOf(id);
    threads.openGroup(sideBySideIds(c?.seats ?? [], judge));
    threads.focusPane(judge.id);
  } catch (e) {
    toasts.error('Couldn’t compare the answers', councilErrorText(e));
  }
}

/** Stop every seat (and judge) of `ids` that still works or waits. */
export async function stopSeats(ids: readonly string[]): Promise<void> {
  const busy = (st?: string): boolean => st === 'working' || st === 'starting' || st === 'awaiting_permission';
  const r = await Promise.allSettled(
    ids.map((x) => stopThreadWork(x, { turnRunning: busy(runtimeThreads.get(x)?.status), taskIds: (runtimeThreads.get(x)?.background_tasks ?? []).map((b) => b.id) })),
  );
  const failed = r.find((x): x is PromiseRejectedResult => x.status === 'rejected');
  if (failed) toastError('Couldn’t stop every compared thread', failed.reason);
}

// Reading an unopened seat should not subscribe to updates or sync a draft.
async function answerFor(id: string): Promise<{ text: string; error?: string }> {
  const loaded = runtimeViews.projections[id];
  if (loaded) return { text: answerOf(loaded) };
  const owner = auth.me?.id;
  try {
    const { recentRuntimeMessages } = await import('../copyRecentTranscript');
    const page = await recentRuntimeMessages(id);
    if (owner !== auth.me?.id || !runtimeThreads.get(id)) return { text: '', error: 'The thread is no longer available.' };
    return { text: answerOf(page) };
  } catch (error) {
    return { text: '', error: loadErrorText(error) };
  }
}

/** "Continue with this answer": the new-thread stage in the thread's folder,
 *  the answer quoted in its draft and a line left for the instruction.
 *  Nothing is sent until the person presses Send. */
export async function continueWithAnswer(id: string): Promise<void> {
  const s = runtimeThreads.get(id);
  const { text, error } = await answerFor(id);
  if (error) {
    toasts.error('Couldn’t load the answer', error);
    return;
  }
  if (!s || !text.trim()) {
    toasts.info('No answer to continue with yet', 'Wait for it to answer, then try again.');
    return;
  }
  threads.startNewThread({ workspaceId: s.workspace_id, cwd: s.cwd, draft: withQuote('', text) });
}

/** "Send to a thread ▸ <thread>": the shared Message sheet opens with the
 *  answer quoted (the person edits it and presses Send). */
async function sendAnswer(id: string, target: string): Promise<void> {
  const { text, error } = await answerFor(id);
  if (error) {
    toasts.error('Couldn’t load the answer', error);
    return;
  }
  if (!text.trim()) {
    toasts.info('No answer to send yet', 'Wait for it to answer, then try again.');
    return;
  }
  await messageThread(id, target, withQuote('', text));
}

/** Copy a seat's or synthesis's last answer to the clipboard. */
export async function copyAnswer(id: string): Promise<void> {
  const { text, error } = await answerFor(id);
  if (error) {
    toasts.error('Couldn’t load the answer', error);
    return;
  }
  if (!text.trim()) {
    toasts.info('No answer to copy yet', 'Wait for it to answer, then try again.');
    return;
  }
  await copyWithToast(text, 'Copied answer');
}

/** Keep this seat as the sole focused thread (closes the other panes from Split/Grid). */
export function keepSeat(id: string): void {
  const label = paneSeatLabel(id) ?? runtimeThreads.get(id)?.title ?? 'seat';
  threads.openGroup([id]);
  toasts.info('Kept this seat', label);
}

/** A seat's or the synthesis's result actions (its chip menu, its ⋯). */
export function answerItems(id: string): MenuItem[] {
  const own = new Set([id, ...(membersOf(id)?.seats ?? []).map((s) => s.id)]);
  const targets = relayTargets(id).filter((t) => !own.has(t.id)).slice(0, 12);
  return [
    { label: 'Copy answer', icon: 'copy', action: () => void copyAnswer(id) },
    { label: 'Keep this seat', icon: 'check', action: () => keepSeat(id) },
    { label: 'Continue with this answer', icon: 'edit', action: () => void continueWithAnswer(id) },
    {
      label: 'Send to a thread',
      icon: 'send',
      disabled: targets.length === 0,
      title: targets.length ? undefined : 'No other open threads',
      children: targets.map((t) => ({ label: t.title, action: () => void sendAnswer(id, t.id) })),
    },
  ];
}

/** The council items of a council thread's ⋯ (none for any other thread). */
export function councilMenuItems(id: string): MenuItem[] {
  const c = membersOf(id);
  if (!c) return [];
  const ids = sideBySideIds(c.seats, c.synthesis);
  const busy = (s: RuntimeSession) => s.status === 'working' || s.status === 'starting' || s.status === 'awaiting_permission';
  const waiting = c.seats.filter(busy).length;
  const why = c.synthesis && busy(c.synthesis)
    ? 'Waiting for the last comparison'
    : waiting === 1 ? 'One model is still working' : waiting ? `${waiting} models are still working` : undefined;
  return [
    { label: 'Open side by side', icon: 'grid', action: () => threads.openGroup(ids) },
    { label: 'Ask every model…', icon: 'send', action: () => void askEverySeat(id) },
    {
      label: 'Compare answers with',
      icon: 'sparkle',
      disabled: !!why,
      title: why,
      children: judgeChoices(id).map((p) => ({
        label: harnessLabel(p),
        disabled: !providerReadiness(p).available,
        action: () => void synthesizeWith(id, p as RuntimeProviderOrSlug),
      })),
    },
    ...answerItems(id),
  ];
}
