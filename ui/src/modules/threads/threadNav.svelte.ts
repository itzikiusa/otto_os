// Getting to the thread that needs you in one move: every Threads list row
// derives its state here (lib/status.ts `sessionState` over the row, which
// carries a runtime thread's pending request and last turn outcome), the
// sidebar publishes the order it shows threads in, and "Next that needs
// you" / next / previous thread walk that order. `openNextNeedsYou` is the
// one call other pages use (Home, a notification): it works before Threads
// has loaded, from the persisted waiting list. Logic is pure in
// threadAttention.ts (unit/threadsAttention.test.ts).
import type { Session } from '../../lib/api/types';
import { mcpAsks } from './runtime/mcpAsksStore.svelte';
import { events } from '../../lib/events.svelte';
import { keyContext } from '../../lib/keys';
import { router } from '../../lib/router.svelte';
import { sessionState, type SessionStateInfo } from '../../lib/status';
import { inboxClass, type InboxClass } from '../../lib/statusWords';
import { isRuntimeWaiting, runtimeWaiting } from '../../lib/stores/runtimeAttention.svelte';
import { ui } from '../../lib/stores/ui.svelte';
import { viewport } from '../../lib/stores/viewport.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toasts } from '../../lib/toast.svelte';
import { initialThread, nextNeedsYou, stepThread, threadChord, urgency } from './threadAttention';
import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { withBackgroundState } from './runtime/taskStop';
import { threads } from './threadsStore.svelte';
import { threadsChrome } from './threadsChrome.svelte';
import { revealThread } from './threadReveal';
import { inboxLive } from './threadInbox.svelte';
import { threadOrigin } from './threadOrigins';
import { threadRunStates } from './threadRunStates.svelte';

/** A thread waits on the person: its runtime row has a pending request, the
 *  sticky flag is up (a terminal thread's prompt, a live event), or the
 *  Factory run it leads needs an answer. */
export function threadNeedsYou(id: string): boolean {
  return ws.needsYou[id] === true || runtimeThreads.get(id)?.status === 'awaiting_permission' || isRuntimeWaiting(id) || threadRunStates.waits(id);
}

/** The lead thread of a Factory run says what its run waits for: the thread
 *  itself is idle then. A waiting run outranks everything but the thread's
 *  own request; a failed one only speaks for a calm thread. */
function withRunState(s: Session, st: SessionStateInfo): SessionStateInfo {
  const run = threadRunStates.of(s.id);
  if (!run || s.archived || st.key === 'needs-you' || st.key === 'stale') return st;
  if (run === 'waiting_input') return { ...st, key: 'needs-you', label: 'Needs you', tone: 'warning', hint: 'Its Factory run waits for your answer' };
  // The person's own thread, where a flow once ran, moved on; a run's lead has not.
  if (urgency(st) < 3 || threadOrigin(s) !== 'factory') return st;
  return { ...st, key: 'failed', label: 'Failed', tone: 'danger', hint: 'Its Factory run failed. Open the run to see why' };
}

function stateWithConnectivity(s: Session, stale: boolean): SessionStateInfo {
  const needs = ws.needsYou[s.id] === true || runtimeThreads.get(s.id)?.status === 'awaiting_permission' || mcpAsks.waiting(s.id);
  return withRunState(s, withBackgroundState(
    sessionState(s, ws.statusMap[s.id] ?? s.status, needs, { stale }),
    runtimeThreads.get(s.id)?.background_tasks?.length ?? 0,
  ));
}

/** The one state a Threads list row shows for `s` (dot, label, tooltip). */
export function threadRowState(s: Session): SessionStateInfo {
  return stateWithConnectivity(s, events.state !== 'connected');
}

/** Ordering can use the last observed state while the event stream reconnects. */
export function threadLastKnownState(s: Session): SessionStateInfo {
  return stateWithConnectivity(s, false);
}

/** Where a thread row belongs in an inbox — THE needs-you derivation, shared
 *  by the Threads sidebar and the Agents inbox: its row state plus the requests
 *  this client knows wait on the person (a live approval, an MCP card), which
 *  count even while the provider still says "working". */
export function threadClass(s: Session, unread: boolean, state = threadRowState(s)): InboxClass {
  return inboxClass(state.key, unread, inboxLive.kindsOf(s.id).length);
}

/** `threadRowState` for a thread known only by id (a family's child); null
 *  while its row has not loaded. */
export function threadStateById(id: string): SessionStateInfo | null {
  const rt = runtimeThreads.get(id);
  const s = ws.getAnySession(id) ?? (rt ? asThreadSession(rt) : ws.archivedSessions.find((row) => row.id === id));
  return s ? threadRowState(s) : null;
}

/** Sort key for the inbox order (threadFamilies.ts `inboxOrder`). */
export function threadUrgency(s: Session): number {
  return urgency(threadRowState(s));
}

class ThreadNav {
  /** The live threads in the order the sidebar shows them (set by ThreadSidebar). */
  order = $state<string[]>([]);
}

export const threadNav = new ThreadNav();

function open(id: string): void {
  if (router.module !== 'threads') router.go(`threads/${encodeURIComponent(id)}`);
  else { revealThread(id); threads.selectThread(id); }
}

/** The order to walk: the sidebar's when it is mounted, else the waiting
 *  threads, most recent first. */
function walkOrder(): string[] {
  return threadNav.order.length > 0 ? threadNav.order : runtimeWaiting().map((w) => w.id);
}

/** The thread "Next that needs you" opens (never the one in front of you). */
export function nextNeedsYouId(): string | null {
  const current = router.module === 'threads' && !threads.newDraftMode ? threads.focusedSessionId : null;
  return (
    nextNeedsYou(walkOrder(), current, threadNeedsYou) ??
    runtimeWaiting().find((w) => w.id !== current)?.id ??
    null
  );
}

/** Open the next thread that needs you; false when none other does. */
export function openNextNeedsYou(opts?: { notify?: boolean }): boolean {
  const id = nextNeedsYouId();
  if (!id) {
    if (opts?.notify) toasts.info('All caught up', 'No other threads need your attention right now.');
    return false;
  }
  open(id);
  return true;
}

/** Open the next (1) / previous (-1) thread in the sidebar's order. */
export function openAdjacentThread(dir: 1 | -1): boolean {
  const id = stepThread(threadNav.order, threads.focusedSessionId, dir);
  if (!id || id === threads.focusedSessionId) return false;
  open(id);
  return true;
}

/** The thread Threads opens on with nothing in the route: in Needs You mode or on a phone, the
 *  most recent one that needs you; otherwise (and when none does) the most
 *  recently active one. `liveNewestFirst`: the live threads, newest first. */
export function initialThreadId(liveNewestFirst: readonly string[]): string | null {
  if (!viewport.isPhone && !threadsChrome.onlyNeedsYou) return liveNewestFirst[0] ?? null;
  const flagged = liveNewestFirst.filter((id) => ws.needsYou[id] === true || runtimeThreads.get(id)?.status === 'awaiting_permission');
  return initialThread(liveNewestFirst, [...runtimeWaiting().map((w) => w.id), ...flagged]);
}

/** The Threads chords, shown in titles and ⌘K. ⌥⌘ chords: the app's global
 *  map has none (keys.ts drops ⌥-augmented ⌘ chords), the browser and the
 *  desktop shell bind no ⌥⌘↑/↓/N, and a focused terminal or editor keeps them. */
export const THREAD_KEYS = { next: '⌥⌘↓', previous: '⌥⌘↑', needsYou: '⌥⌘N' } as const;

function onThreadKey(e: KeyboardEvent): void {
  if (router.module !== 'threads' || ui.overlayOpen || keyContext.terminalFocused) return;
  const chord = threadChord(e);
  if (!chord) return;
  const el = document.activeElement as HTMLElement | null;
  if (el?.closest?.('.xterm, .cm-editor')) return;
  e.preventDefault();
  if (chord === 'needsYou') openNextNeedsYou({ notify: true });
  else openAdjacentThread(chord === 'next' ? 1 : -1);
}

// Installed once, with the Threads code: works from anywhere on the Threads
// page, with the sidebar hidden or folded into the phone's drawer too.
if (typeof window !== 'undefined') window.addEventListener('keydown', onThreadKey);
