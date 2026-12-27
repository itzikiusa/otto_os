// Control for the native view that shows another Mac (Rooms): its picture, and
// this Mac's mouse and keyboard over it. The page only places the view and says
// what to show; pictures, keys and copied text never pass through here.
// Contract: docs/contracts/desktop.md ("Another Mac's screen").

import { isDesktopApp, isEmbedded } from './desktop';
import type { Rect } from './nativeBrowser';

/** A pane inside another window can't hold a native view: it opens a window. */
export const nativeScreenAvailable = isDesktopApp && !isEmbedded;

/** A connected display there; `x` and `y` are its place on that desktop. */
export interface HostScreen {
  id: string;
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  main: boolean;
}

export interface HostApp {
  id: string;
  name: string;
}

/** The controlled Mac, sent whole when something in it changes. Mirrors
 *  `HostState` (crates/otto-screen-link/src/msg.rs). */
export interface HostState {
  screens: HostScreen[];
  apps: HostApp[];
  /** `screen:<id>` or `app:<bundle id>`. Empty while there is no picture: each
   *  session starts so, and `note` says why when it stays so. */
  showing: string;
  /** Of the picture, in pixels. */
  width: number;
  height: number;
  locked: boolean;
  can_control: boolean;
  can_capture: boolean;
  /** The person there uses it now: what is typed here waits. */
  paused: boolean;
  /** Why there is no picture of what was asked for, as a sentence. */
  note: string | null;
  encoder: string;
}

export interface ScreenStats {
  fps: number;
  /** From their screen to this one. `slow_ms`: the slowest 5%. */
  delay_ms: number;
  slow_ms: number;
  /** The network, there and back. */
  link_ms: number;
  mbps: number;
  /** Share of packets that did not arrive the first time, 0 to 1. */
  loss: number;
}

export type LinkPhase = 'connecting' | 'connected' | 'reconnecting' | 'ended';

/** `previous`, `next`, `1` to `9`, `leave`, `fullscreen`. */
export type ScreenChord = string;

export type ScreenEvent =
  | ({ kind: 'state' } & HostState)
  /** `code`: `replaced` with `ended`, when this Mac opened the same computer in
   *  another window. `network` while macOS on this Mac keeps Otto off the local
   *  network: it goes on trying for a minute. */
  | { kind: 'link'; phase: LinkPhase; why: string | null; code: string | null }
  /** Whether ⌘Tab and the like really reach the other Mac, when that was asked
   *  for: macOS on this Mac has to let Otto take them. */
  | { kind: 'grab'; on: boolean }
  | ({ kind: 'stats' } & ScreenStats)
  | { kind: 'chord'; chord: ScreenChord };

export interface ScreenOptions {
  view_only: boolean;
  /** ⌘Tab, ⌘Space and the like go to the other Mac too. */
  all_shortcuts: boolean;
  /** One pixel there is one pixel here, instead of fitting the window. */
  actual: boolean;
  /** Longest side of the picture, in pixels. */
  max_side: number;
  clipboard: boolean;
}

/** Shortcuts macOS keeps for the Mac you sit at. */
export type SentShortcut = 'lock' | 'spotlight' | 'switch_app' | 'mission_control' | 'force_quit';

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const core = await import('#desktop/core');
  return core.invoke<T>(cmd, args);
}

async function call<T = void>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> {
  if (!nativeScreenAvailable) return undefined;
  try {
    return await invoke<T>(cmd, args);
  } catch {
    return undefined;
  }
}

export const nativeScreen = {
  /** Open the view for a session the daemon granted. Rejects with the reason. */
  open: (session: string, r: Rect) => invoke<void>('screen_open', { session, ...r }),
  bounds: (session: string, r: Rect) => call('screen_bounds', { session, ...r }),
  visible: (session: string, visible: boolean) => call('screen_visible', { session, visible }),
  /** Give the keyboard to the other Mac. */
  focus: (session: string) => call('screen_focus', { session }),
  show: (session: string, target: string) => call('screen_show', { session, target }),
  options: (session: string, o: ScreenOptions) => call('screen_options', { session, ...o }),
  /** Rejects with the reason: a person asked for it. */
  send: (session: string, shortcut: SentShortcut) => invoke<void>('screen_send', { session, shortcut }),
  /** Open the page of System Settings that lets Otto take ⌘Tab and the like on
   *  this Mac. Rejects with the reason. */
  askShortcuts: () => invoke<void>('screen_ask_shortcuts'),
  /** The last picture as a data URL, or undefined. */
  snapshot: (session: string) => call<string>('screen_snapshot', { session }),
  /** Switch this window's full screen. Rejects with the reason. */
  fullscreen: (session: string) => invoke<void>('screen_fullscreen', { session }),
  close: (session: string) => call('screen_close', { session }),
  /** Everything a view in this window reports. Returns an unlisten fn. */
  onEvent: async (cb: (session: string, event: ScreenEvent) => void): Promise<() => void> => {
    if (!nativeScreenAvailable) return () => {};
    // Per window, as the shell sends a view's events to its own window only.
    const { getCurrentWebviewWindow } = await import('#desktop/webviewWindow');
    return getCurrentWebviewWindow().listen<[string, ScreenEvent]>('otto://screen', (e) => cb(e.payload[0], e.payload[1]));
  },
};
