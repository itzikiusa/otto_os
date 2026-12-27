/** Which tab of a room shows: its session or one shared screen. */
import type { RoomPresentation } from '../../lib/api/room-types';

/** The session's tab. Screens use the id of the presentation. */
export const SESSION = 'session';

export interface TabView {
  /** The room has a session to go back to. */
  session: boolean;
  /** This member: your own screen never opens by itself. */
  me: string;
  /** This member can type in the terminal, so nothing may cover it. */
  typing: boolean;
  /** The screen next to the open one: it stays when the open one ends. */
  beside?: string;
}

/** The tab to show after the shared screens changed. `known` are the screens
 * there were before. A new screen opens by itself only over a session you are
 * watching, never over a terminal you type in or a screen you chose. */
export function followTab(now: string, known: readonly string[], screens: readonly Pick<RoomPresentation, 'id' | 'member_id'>[], view: TabView): string {
  const others = screens.filter(s => s.member_id !== view.me);
  const fresh = others.filter(s => !known.includes(s.id)).at(-1);
  if (now === SESSION && view.session) return fresh && !view.typing ? fresh.id : SESSION;
  if (screens.some(s => s.id === now)) return now;
  if (now !== SESSION && view.beside && screens.some(s => s.id === view.beside)) return view.beside;
  return (fresh ?? others.at(-1))?.id ?? (view.session ? SESSION : screens[0]?.id ?? SESSION);
}

/** Every shared screen, the one looked at last first. A screen nobody opened yet
 * goes to the end, so it never pushes away one that is on view; of several,
 * the newest of someone else comes first and your own last. */
export function recentScreens(recent: readonly string[], shown: string, screens: readonly Pick<RoomPresentation, 'id' | 'member_id'>[], me: string): string[] {
  const added = screens.filter(s => !recent.includes(s.id)).reverse();
  const order = [shown, ...recent, ...added.filter(s => s.member_id !== me).map(s => s.id), ...added.filter(s => s.member_id === me).map(s => s.id)];
  return order.filter((id, i) => order.indexOf(id) === i && screens.some(s => s.id === id));
}

/** The screens on view, in the order of their tabs: the open one and, side by
 * side, the one looked at before it. None while the session is open. */
export function visibleScreens(shown: string, recent: readonly string[], screens: readonly Pick<RoomPresentation, 'id'>[], sideBySide: boolean): string[] {
  const ids = screens.map(s => s.id);
  if (!ids.includes(shown)) return [];
  const beside = sideBySide ? recent.find(id => id !== shown && ids.includes(id)) : undefined;
  return ids.filter(id => id === shown || id === beside);
}
