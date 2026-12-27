// The words and the rules of another Mac in Rooms, pure
// (unit/remoteScreen.test.ts).
import type { RemoteComputer, RemoteHost } from '../../../lib/api/types';
import type { Rect } from '../../../lib/nativeBrowser';
import type { HostApp, HostScreen, HostState, ScreenStats } from '../../../lib/nativeScreen';
import { safeJsonParse } from '../../../lib/safeJson.ts';
import type { BadgeTone } from '../../../lib/status';

export type ControlView = RemoteHost['control'];
type ComputerLike = Pick<RemoteComputer, 'name' | 'state' | 'detail' | 'control' | 'path'>;

/** What the one button of a computer does. */
export type ComputerAction = 'open' | 'take_over' | 'again' | 'add' | 'here' | 'network';

export interface ComputerLine {
  /** Stable, for tests and styles. */
  key: string;
  label: string;
  tone: BadgeTone;
  /** What to do about it, in one sentence; empty when nothing. */
  hint: string;
  action: ComputerAction;
}

/** The switch another Mac's owner looks for, by its name there. */
export const LET_CONTROL = 'Let my other Macs control this one';

export function pathWord(path: RemoteComputer['path']): string {
  switch (path) {
    case 'local': return 'On this network';
    case 'direct': return 'Direct';
    case 'relayed': return 'Relayed';
    default: return '';
  }
}

/** A computer in one line: how it is, and the one thing to do about it. */
export function computerLine(c: ComputerLike): ComputerLine {
  const on = c.name;
  switch (c.state) {
    case 'identity_changed': return {
      key: 'identity_changed', label: 'Another computer answered', tone: 'bad', action: 'add',
      hint: `Nothing was sent. If Otto was installed again on ${on}, remove it here and add it again.`,
    };
    case 'refused': return {
      key: 'refused', label: 'Not allowed any more', tone: 'warn', action: 'add',
      hint: `${on} no longer accepts this Mac. Add it again.`,
    };
    case 'offline': return {
      key: 'offline', label: 'Not reachable', tone: 'neutral', action: 'again',
      hint: 'Wake it, and check that it is online and Otto is open there. If it has a new address, use “Change address…” in My computers.',
    };
  }
  const control = c.control;
  if (!control) return {
    key: 'update', label: 'Needs an update', tone: 'warn', action: 'again',
    hint: `Update Otto on ${on} to open it from here.`,
  };
  if (control.state === 'off') return {
    key: 'off', label: 'Control is off there', tone: 'neutral', action: 'again',
    hint: `On ${on}, open Rooms and turn on “${LET_CONTROL}”.`,
  };
  if (!control.allowed) return {
    key: 'not_allowed', label: 'Not allowed yet', tone: 'warn', action: 'again',
    hint: `On ${on}, open Rooms and choose Allow next to the name of this Mac.`,
  };
  switch (control.state) {
    case 'ready': return {
      key: 'ready', label: pathWord(c.path) || 'Ready', tone: 'ok', action: 'open',
      hint: control.view_only ? viewOnlyHint(on) : c.path === 'relayed' ? 'Works, with a little more delay than a direct connection.' : '',
    };
    case 'locked': return {
      key: 'locked', label: 'Locked', tone: 'info', action: 'open',
      hint: control.view_only ? viewOnlyHint(on) : 'Open it and type its password.',
    };
    // Its Otto opens by itself when this Mac asks.
    case 'no_app': return { key: 'no_app', label: 'Ready', tone: 'ok', action: 'open', hint: 'Opens Otto there first.' };
    case 'in_use': return {
      key: 'in_use', label: control.used_by ? `In use by ${control.used_by}` : 'In use', tone: 'warn', action: 'take_over', hint: '',
    };
    case 'stopped': return {
      key: 'stopped', label: 'Stopped there', tone: 'warn', action: 'again',
      hint: `Someone at ${on} pressed Stop. They can choose Allow again in Rooms there.`,
    };
    case 'no_capture': return {
      key: 'no_capture', label: 'Can’t show its screen', tone: 'warn', action: 'again',
      hint: `On ${on}, open Rooms and allow Screen Recording.`,
    };
    // A newer Otto may know a state this one does not.
    default: return { key: 'other', label: 'Not ready', tone: 'neutral', action: 'again', hint: c.detail ?? `Look at Rooms in Otto on ${on}.` };
  }
}

/** Two windows that both connect by themselves would end each other for ever. */
export const ELSEWHERE: ComputerLine = {
  key: 'replaced', label: 'Open in another window', tone: 'neutral', action: 'here',
  hint: 'One window at a time shows this Mac.',
};

/** macOS on this Mac, not on the other one. */
export const NO_NETWORK: ComputerLine = {
  key: 'no_network', label: 'macOS keeps Otto off your network', tone: 'warn', action: 'network',
  hint: 'On this Mac, turn on Otto under Local Network. Then it connects.',
};

export function viewOnlyHint(name: string): string {
  return `You can look but not control. On ${name}, open Rooms and allow the mouse and keyboard.`;
}

/** Worth asking again without a person: it may just wake up or restart. */
export function comesBack(line: ComputerLine): boolean {
  return line.key === 'offline' || line.action === 'open';
}

/** Seconds before try `n` (from 0) to connect again. */
export function reconnectWait(n: number): number {
  return [1, 2, 4, 8, 15][n] ?? 30;
}

/** Does `a` cover a part of `b`? */
export function overlaps(a: Rect, b: Rect): boolean {
  return a.width > 0 && a.height > 0 && a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;
}

// ── Tabs ────────────────────────────────────────────────────────────────────

export interface Shown {
  id: string;
  name: string;
}

/** Two displays of one model get a number, left to right. */
export function screenTabs(screens: readonly HostScreen[]): Shown[] {
  const sorted = [...screens].sort((a, b) => a.x - b.x || a.y - b.y);
  const nameOf = (s: HostScreen): string => s.name.trim() || 'Screen';
  const total = new Map<string, number>();
  for (const s of sorted) total.set(nameOf(s), (total.get(nameOf(s)) ?? 0) + 1);
  const seen = new Map<string, number>();
  return sorted.map((s) => {
    const name = nameOf(s);
    const n = (seen.get(name) ?? 0) + 1;
    seen.set(name, n);
    return { id: s.id, name: (total.get(name) ?? 1) > 1 ? `${name} ${n}` : name };
  });
}

/** The apps opened as tabs that still run, in the order they were opened. The
 *  one on screen has a tab in any case. */
export function appTabs(apps: readonly HostApp[], opened: readonly string[], showing: string): Shown[] {
  const ids = opened.includes(showing) ? opened : [...opened, showing];
  return ids.flatMap((id) => apps.filter((a) => a.id === id).map((a) => ({ id, name: a.name })));
}

/** The tab a kept shortcut leads to, or null when there is none. */
export function chordTab(chord: string, ids: readonly string[], now: string): string | null {
  if (/^[1-9]$/.test(chord)) return ids[Number(chord) - 1] ?? null;
  if ((chord !== 'next' && chord !== 'previous') || !ids.length) return null;
  const at = ids.indexOf(now);
  if (at < 0) return ids[0];
  return ids[(at + (chord === 'next' ? 1 : ids.length - 1)) % ids.length];
}

/** The same shortcuts while the keyboard is with Otto's own page. By `code`:
 *  Option changes what a key types. */
export function keyChord(e: Pick<KeyboardEvent, 'code' | 'ctrlKey' | 'altKey' | 'metaKey' | 'shiftKey'>): string | null {
  if (!e.ctrlKey || !e.altKey || e.metaKey || e.shiftKey) return null;
  const digit = /^Digit([1-9])$/.exec(e.code);
  if (digit) return digit[1];
  return ({ ArrowLeft: 'previous', ArrowRight: 'next', Escape: 'leave', KeyF: 'fullscreen' } as Record<string, string>)[e.code] ?? null;
}

/** What to show first: the last one used, when it is there now. */
export function firstTarget(recent: readonly Shown[], state: Pick<HostState, 'screens' | 'apps'>): string | null {
  const there = new Set([...state.screens, ...state.apps].map((t) => t.id));
  return recent.length && there.has(recent[0].id) ? recent[0].id : null;
}

/** Where closing the tab on screen leads. */
export function afterClose(id: string, ids: readonly string[], screens: readonly HostScreen[]): string | null {
  const main = screens.find((s) => s.main) ?? screens[0];
  return main?.id ?? ids.find((t) => t !== id) ?? null;
}

// ── What this Mac remembers about a computer ────────────────────────────────

export type Sharpness = 'automatic' | 'sharp' | 'light';

export const SHARPNESS: readonly { id: Sharpness; label: string; hint: string; side: number }[] = [
  { id: 'automatic', label: 'Automatic', hint: 'Sharp and fast', side: 2560 },
  { id: 'sharp', label: 'Sharp', hint: 'Every detail', side: 3840 },
  { id: 'light', label: 'Light', hint: 'Slow connections', side: 1600 },
];

export function maxSide(s: Sharpness): number {
  return (SHARPNESS.find((x) => x.id === s) ?? SHARPNESS[0]).side;
}

export interface Remembered {
  name: string;
  /** Last shown first, at most three. */
  recent: Shown[];
  /** Apps kept as tabs. */
  apps: string[];
  sharpness: Sharpness;
  actual: boolean;
  allShortcuts: boolean;
  clipboard: boolean;
}

export const NOTHING_REMEMBERED: Remembered = {
  name: '', recent: [], apps: [], sharpness: 'automatic', actual: false, allShortcuts: false, clipboard: true,
};

const isShown = (t: unknown): t is Shown =>
  typeof t === 'object' && t !== null && typeof (t as Shown).id === 'string' && typeof (t as Shown).name === 'string';

export function parseRemembered(raw: string | null): Remembered {
  const v = safeJsonParse<Partial<Remembered> | null>(raw, null);
  if (!v || typeof v !== 'object') return { ...NOTHING_REMEMBERED };
  return {
    name: typeof v.name === 'string' ? v.name : '',
    recent: Array.isArray(v.recent) ? v.recent.filter(isShown).slice(0, 3) : [],
    apps: Array.isArray(v.apps) ? v.apps.filter((a): a is string => typeof a === 'string') : [],
    sharpness: SHARPNESS.some((s) => s.id === v.sharpness) ? (v.sharpness as Sharpness) : 'automatic',
    actual: v.actual === true,
    allShortcuts: v.allShortcuts === true,
    clipboard: v.clipboard !== false,
  };
}

export function rememberShown(recent: readonly Shown[], next: Shown): Shown[] {
  return [{ id: next.id, name: next.name }, ...recent.filter((r) => r.id !== next.id)].slice(0, 3);
}

// ── Numbers ─────────────────────────────────────────────────────────────────

/** "60 fps · 35 ms · Direct" */
export function statsLine(s: Pick<ScreenStats, 'fps' | 'delay_ms'> | null, path: RemoteComputer['path']): string {
  const parts: string[] = [];
  if (s) {
    parts.push(`${Math.round(s.fps)} fps`);
    if (s.delay_ms > 0) parts.push(`${Math.round(s.delay_ms)} ms`);
  }
  if (pathWord(path)) parts.push(pathWord(path));
  return parts.join(' · ');
}

// ── This Mac, controlled by others ──────────────────────────────────────────

/** Why nobody can control this Mac now, and what to do. `here`: a person sits
 *  at it. */
export function offText(v: Pick<NonNullable<ControlView>, 'changed_outside' | 'no_keychain'>, here: boolean): string {
  if (v.no_keychain) return 'Nobody can control this Mac now, because Otto can’t read its Keychain. Unlock the Keychain, and it works again.';
  if (v.changed_outside) return `Off, because something other than Otto changed these settings. ${here ? 'Turn it on again, then allow your Macs again.' : 'Turn it on again at this Mac.'}`;
  return here ? 'Off. You approve each Mac with a code.' : 'Turn it on at this Mac.';
}

export type CheckId = 'app' | 'reach' | 'capture' | 'control' | 'network' | 'awake';

export interface CheckLine {
  id: CheckId;
  done: boolean;
  title: string;
  /** While it is not done: why, and what the button does. */
  hint: string;
  button: string;
  /** Works without it, only less well: it is no step, and nobody waits for it.
   *  `nearby`: without it only the way over Tailscale works. */
  optional?: 'nearby' | 'comfort';
}

/** What this Mac still needs, in the order to do it. `restart`: this window
 *  can restart Otto itself. Quitting the app would not: Otto runs on behind it. */
export function checklist(v: NonNullable<ControlView>, restart: boolean): CheckLine[] {
  const p = v.permissions;
  const lines: CheckLine[] = [{
    id: 'reach', done: v.reachable && !v.restart_needed, title: 'Other Macs can reach this one',
    ...(v.restart_needed
      ? { hint: restart ? 'Otto has to restart once.' : 'In the Otto app on this Mac, open Rooms and choose “Restart Otto…”, once.', button: restart ? 'Restart Otto…' : '' }
      : { hint: 'Otto answers only on this Mac. Turn on its network access in Settings.', button: 'Open settings' }),
  }];
  if (!v.app_running || !p) {
    // Only the app can ask macOS, so nothing else is known yet.
    return [...lines, { id: 'app', done: false, title: 'The Otto app is open on this Mac', hint: 'Open it to continue. It asks macOS for what is needed.', button: '' }];
  }
  lines.push({
    id: 'capture', done: p.capture, title: 'Show this Mac’s screen', button: 'Allow…',
    hint: 'Turn on Otto under Screen Recording. macOS may ask to open Otto again.',
  }, {
    id: 'control', done: p.control, title: 'Use the mouse and keyboard', button: 'Allow…',
    hint: p.control_place === 'override'
      ? 'Turn on Otto under System & App Protection Override. macOS warns first, because this lets your other Mac press keys here. If Otto is not in the list, add it with +.'
      : 'Turn on Otto under Accessibility. If it is not in the list, add it with +.',
  }, {
    id: 'awake', done: p.stays_awake, title: 'Stay awake while plugged in', button: 'Keep awake', optional: 'comfort',
    hint: 'A sleeping Mac can’t be reached.',
  });
  // Null: macOS did not say. Then there is nothing to ask a person for.
  if (p.network !== null) lines.splice(-1, 0, {
    id: 'network', done: p.network, title: 'Talk to Macs on the same network', button: 'Allow…', optional: 'nearby',
    hint: 'macOS asks once; after that, turn on Otto under Local Network. Over Tailscale it works without this.',
  });
  return lines;
}

/** The lines on show: all of them while a step is left, then only what still
 *  keeps the Macs at home apart. The rest waits under More options. */
export function openChecks(lines: readonly CheckLine[]): CheckLine[] {
  if (lines.some((l) => !l.done && !l.optional)) return [...lines];
  return lines.filter((l) => !l.done && l.optional === 'nearby');
}

export interface AppChoice {
  id: string;
  name: string;
}

/** The apps to choose from. `first` are the ones on top: those chosen when the
 *  list was opened, so that no row moves while a person ticks. A chosen app that
 *  is not installed any more stays, by its id, or it could not be taken off. */
export function appChoices(installed: readonly AppChoice[], first: readonly string[], query: string): AppChoice[] {
  const known = new Map(installed.map((a) => [a.id, a]));
  const top = first.map((id) => known.get(id) ?? { id, name: id });
  const by = (x: AppChoice, y: AppChoice): number => x.name.localeCompare(y.name);
  const all = [...top.sort(by), ...installed.filter((a) => !first.includes(a.id))];
  const q = query.trim().toLowerCase();
  return q ? all.filter((a) => a.name.toLowerCase().includes(q) || a.id.toLowerCase().includes(q)) : all;
}

/** Null: everything. The order does not matter. */
export function sameApps(a: readonly string[] | null, b: readonly string[] | null): boolean {
  if (!a || !b) return a === b;
  return a.length === b.length && a.every((id) => b.includes(id));
}
