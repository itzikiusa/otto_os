// The computers of My computers, this Mac as one that others control, and one
// open computer. The list is shared, so going back to Rooms shows it at once.
import { remoteWorkApi } from '../../../lib/api/remoteWork';
import type { RemoteComputer, RemoteHost, RemoteHostPatch } from '../../../lib/api/types';
import { openPopout } from '../../../lib/desktop';
import { loadErrorText } from '../../../lib/loadError';
import type { Rect } from '../../../lib/nativeBrowser';
import { nativeScreen, type HostState, type ScreenEvent, type ScreenStats, type SentShortcut } from '../../../lib/nativeScreen';
import { router } from '../../../lib/router.svelte';
import { safeJsonParse } from '../../../lib/safeJson';
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import {
  afterClose, appTabs, chordTab, comesBack, computerLine, ELSEWHERE, firstTarget, maxSide, NO_NETWORK, parseRemembered, reconnectWait,
  rememberShown, screenTabs, type ComputerLine, type Remembered, type Shown,
} from './model';

const rememberedKey = (id: string): string => `otto.computer.${id}`;
/** Written to ask a window that already shows the computer for another tab. */
export const askKey = (id: string): string => `otto.computer.${id}.show`;
/** Written to ask any other window that shows the computer to give it up. */
export const moveKey = (id: string): string => `otto.computer.${id}.move`;

export function remembered(id: string): Remembered {
  return parseRemembered(lsGet(rememberedKey(id)));
}

function remember(id: string, r: Remembered): void {
  lsSet(rememberedKey(id), JSON.stringify(r));
}

class Computers {
  list = $state.raw<RemoteComputer[]>([]);
  loading = $state(true);
  error = $state('');
  private seq = 0;

  /** This Mac; null until it was read. */
  host = $state.raw<RemoteHost | null>(null);
  hostError = $state('');
  hostLoading = $state(true);
  /** What is being changed on this Mac now; '' = nothing. */
  busy = $state('');
  private hostSeq = 0;

  async load(): Promise<boolean> {
    const mine = ++this.seq;
    if (!this.list.length) this.loading = true;
    try {
      const next = await remoteWorkApi.computers();
      if (mine !== this.seq) return true;
      this.list = next;
      this.error = '';
      return true;
    } catch (e) {
      if (mine === this.seq) this.error = loadErrorText(e);
      return false;
    } finally {
      if (mine === this.seq) this.loading = false;
    }
  }

  async loadHost(): Promise<boolean> {
    const mine = ++this.hostSeq;
    if (!this.host) this.hostLoading = true;
    try {
      const next = await remoteWorkApi.host();
      if (mine !== this.hostSeq) return true;
      this.host = next;
      this.hostError = '';
      return true;
    } catch (e) {
      if (mine === this.hostSeq) this.hostError = loadErrorText(e);
      return false;
    } finally {
      if (mine === this.hostSeq) this.hostLoading = false;
    }
  }

  /** One change of this Mac at a time. Returns what went wrong, or ''. */
  async change(what: string, run: () => Promise<unknown>): Promise<string> {
    if (this.busy) return '';
    this.busy = what;
    try {
      await run();
      return '';
    } catch (e) {
      return loadErrorText(e);
    } finally {
      this.busy = '';
      await this.loadHost();
    }
  }

  setHost(what: string, patch: RemoteHostPatch): Promise<string> {
    return this.change(what, () => remoteWorkApi.setHost(patch));
  }

  async remove(id: string): Promise<void> {
    await remoteWorkApi.removeComputer(id);
    lsRemove(rememberedKey(id));
    lsRemove(askKey(id));
    lsRemove(moveKey(id));
    this.list = this.list.filter((c) => c.id !== id);
    await this.load();
  }
}

export const computers = new Computers();

export const computerRoute = (id: string): string => `rooms/computer/${encodeURIComponent(id)}`;

/** Open a computer in its own window, or bring that window forward. */
export async function openComputer(id: string, name: string, target?: Shown): Promise<void> {
  if (target) {
    const r = remembered(id);
    remember(id, { ...r, recent: rememberShown(r.recent, target) });
    // A window that is already open hears this; a new one reads `recent`.
    lsSet(askKey(id), JSON.stringify({ id: target.id, at: Date.now() }));
  }
  if (!(await openPopout(computerRoute(id), name))) router.go(computerRoute(id));
}

/** Show it in this window. One that shows it already gives it up first. */
export function openHere(id: string): void {
  lsSet(moveKey(id), String(Date.now()));
  router.go(computerRoute(id));
}

/** `opening`: nothing was shown yet. `waiting`: it was, and Otto connects again
 *  by itself. `live`: there is a picture, or the reason why not (`blank`).
 *  `closed`: a person has to decide (`problem` says about what). */
export type RoomPhase = 'opening' | 'live' | 'waiting' | 'closed';

const NOWHERE: Rect = { x: 0, y: 0, width: 1, height: 1 };

/** One other Mac, open in this window. */
export class OpenComputer {
  phase = $state<RoomPhase>('opening');
  name = $state('');
  /** The session whose native view exists; '' while there is none. */
  view = $state('');
  /** The link is silent; the view shows its last picture, dimmed. */
  silent = $state(false);
  state = $state.raw<HostState | null>(null);
  stats = $state.raw<ScreenStats | null>(null);
  path = $state<RemoteComputer['path']>(null);
  /** The tab asked for, until its picture is there. */
  pending = $state('');
  /** A sentence from the other Mac about what it could not show. */
  note = $state('');
  /** Connected, and nothing to see there: the other Mac's sentence about why.
   *  Stays until there is a picture. */
  blank = $state('');
  /** Why it is closed, and the way on. */
  problem = $state.raw<ComputerLine | null>(null);
  /** The picture, for while the native view is off screen. */
  picture = $state('');
  /** What was known when it was opened, until its first state says how it is. */
  private lookOnly = $state(false);
  /** The choice made here. */
  viewOnly = $state(false);
  /** macOS on this Mac keeps ⌘Tab and the like from Otto. */
  noGrab = $state(false);
  /** macOS on this Mac keeps Otto off the local network; it goes on trying. */
  noNetwork = $state(false);
  kept = $state.raw<Remembered>(parseRemembered(null));
  /** Give the keyboard to the other Mac as soon as its view is on screen. */
  wantsKeyboard = false;

  readonly id: string;
  private readonly rect: () => Rect | null;
  private readonly onleave: (chord: 'leave' | 'fullscreen') => void;
  private session = '';
  /** No state of this session said yet what there is to show. */
  private fresh = true;
  private turn = 0;
  private tries = 0;
  private wasLive = false;
  /** When the session first reached the other Mac; 0 = it never did. */
  private liveAt = 0;
  private lastNote = '';
  private timer: ReturnType<typeof setTimeout> | undefined;
  private pendingTimer: ReturnType<typeof setTimeout> | undefined;

  /** `rect`: where the picture goes. `onleave`: a shortcut meant for the window. */
  constructor(id: string, rect: () => Rect | null, onleave: (chord: 'leave' | 'fullscreen') => void) {
    this.id = id;
    this.rect = rect;
    this.onleave = onleave;
    this.kept = remembered(id);
    this.name = computers.list.find((c) => c.id === id)?.name || this.kept.name;
  }

  get screens(): Shown[] { return this.state ? screenTabs(this.state.screens) : []; }
  get apps(): Shown[] { return this.state ? appTabs(this.state.apps, this.kept.apps, this.state.showing) : []; }
  get tabs(): string[] { return [...this.screens, ...this.apps].map((t) => t.id); }
  /** The tab that is, or is about to be, on screen. */
  get tab(): string { return this.pending || (this.state?.showing ?? ''); }
  /** With a limit to chosen apps no screen is listed. While that Mac is locked
   *  nothing at all is shown then, so there is nothing to choose either. */
  get choices(): Shown[] {
    return this.blank && this.state && !this.state.screens.length && !this.state.locked ? this.state.apps : [];
  }
  /** Its lock screen is on view and takes the password. */
  get canUnlock(): boolean {
    return !!this.state?.locked && !this.blank && this.state.screens.length > 0 && !this.looking;
  }
  /** No screen is listed: only chosen apps are shown there, and the shortcuts
   *  for the whole Mac are ignored. */
  get limited(): boolean { return !!this.state && !this.state.screens.length; }
  /** Closing a tab has to lead somewhere: with a limit to chosen apps the last
   *  one stays. */
  get closable(): boolean { return this.screens.length > 0 || this.apps.length > 1; }
  /** The other Mac lets this one only look. It may allow more at any time. */
  get barred(): boolean { return this.state ? !this.state.can_control : this.lookOnly; }
  get looking(): boolean { return this.barred || this.viewOnly; }

  private keep(change: Partial<Remembered>): void {
    // Another window may have written its own part meanwhile.
    this.kept = { ...remembered(this.id), ...change };
    remember(this.id, this.kept);
  }

  async connect(takeOver = false): Promise<void> {
    const mine = ++this.turn;
    clearTimeout(this.timer);
    this.phase = this.wasLive ? 'waiting' : 'opening';
    this.noNetwork = false;
    this.problem = null;
    let session = '';
    try {
      const s = await remoteWorkApi.openScreen(this.id, takeOver);
      session = s.session;
      if (mine !== this.turn) return this.giveBack(session);
      this.name = s.name;
      this.keep({ name: s.name });
      this.lookOnly = s.view_only;
      // The tabs of the connection before stay; whether it may control is news.
      if (this.state) this.state = { ...this.state, can_control: !s.view_only };
      this.fresh = true;
      this.stats = null;
      this.lastNote = '';
      this.liveAt = 0;
      this.session = session;
      await nativeScreen.open(session, this.rect() ?? NOWHERE);
      if (mine !== this.turn) {
        void nativeScreen.close(session);
        return this.giveBack(session);
      }
      this.wantsKeyboard = true;
      this.view = session;
      this.sendOptions();
      void this.readPath();
    } catch (e) {
      if (session) this.giveBack(session);
      if (mine !== this.turn) return;
      this.session = '';
      await this.failed(mine, loadErrorText(e));
    }
  }

  private giveBack(session: string): void {
    void remoteWorkApi.closeScreen(this.id, session).catch(() => {});
  }

  private async readPath(): Promise<void> {
    await computers.load();
    this.path = computers.list.find((c) => c.id === this.id)?.path ?? this.path;
  }

  /** It did not open. The list knows why, in words with a way on. */
  private async failed(mine: number, why: string): Promise<void> {
    const read = await computers.load();
    if (mine !== this.turn) return;
    const c = computers.list.find((x) => x.id === this.id);
    if (read && !c) {
      this.close({ key: 'gone', label: 'Not in your list', tone: 'neutral', hint: 'It was removed from My computers. Add it again to open it.', action: 'add' });
      return;
    }
    if (c) this.name = c.name;
    const line = c && read ? computerLine(c) : null;
    // What worked a moment ago comes back by itself. What never opened says why.
    if (this.wasLive && (!line || comesBack(line))) return this.later();
    if (line && line.action !== 'open') this.close(line);
    else this.broken(why);
  }

  private later(): void {
    this.phase = 'waiting';
    this.timer = setTimeout(() => void this.connect(), reconnectWait(this.tries++) * 1000);
  }

  /** Another window has it now. Only a person moves it back: two windows that
   *  connect by themselves would end each other for ever. */
  async replaced(): Promise<void> {
    if (this.phase !== 'closed') await this.stopFor(ELSEWHERE);
  }

  /** Over, until a person does something about it here. */
  private async stopFor(line: ComputerLine): Promise<void> {
    clearTimeout(this.timer);
    this.close(line);
    await this.letGo();
  }

  /** The person wants it in this window. */
  async bringHere(): Promise<void> {
    lsSet(moveKey(this.id), String(Date.now()));
    await this.connect();
  }

  /** Nothing can be shown in this window at all. */
  broken(why: string): void {
    this.close({ key: 'failed', label: `Couldn’t open ${this.name || 'this Mac'}`, tone: 'bad', hint: why, action: 'again' });
  }

  /** Another window of Otto asked for this tab. */
  asked(raw: string | null): void {
    const id = safeJsonParse<{ id?: unknown } | null>(raw, null)?.id;
    if (typeof id !== 'string') return;
    if (id.startsWith('app:')) this.openApp(id);
    else this.show(id);
  }

  private close(line: ComputerLine): void {
    this.phase = 'closed';
    this.problem = line;
    this.tries = 0;
  }

  hear(session: string, e: ScreenEvent): void {
    if (session !== this.session) return;
    if (e.kind === 'state') this.heardState(e);
    else if (e.kind === 'stats') this.stats = e;
    else if (e.kind === 'chord') this.chord(e.chord);
    else if (e.kind === 'grab') this.grabbed(e.on);
    else if (e.phase === 'ended') void (e.code === 'replaced' ? this.replaced() : e.code === 'network' ? this.stopFor(NO_NETWORK) : this.ended(e.why ?? ''));
    else {
      this.noNetwork = e.code === 'network';
      this.silent = e.phase === 'reconnecting';
      // Reached; it is live once there is something to see or to say.
      if (e.phase === 'connected') {
        this.wasLive = true;
        this.liveAt ||= Date.now();
      }
    }
  }

  private heardState(next: HostState): void {
    const note = next.note ?? '';
    const first = this.fresh && !!(next.screens.length || next.apps.length || note);
    if (first) this.fresh = false;
    const barred = this.barred;
    this.state = next;
    if (barred !== this.barred) this.sendOptions();
    // Neither a picture nor a reason: it is on its way. What is here stays.
    if (next.showing || note) {
      this.blank = next.showing ? '' : note;
      this.phase = 'live';
    }
    if (note !== this.lastNote) {
      this.lastNote = note;
      this.note = note;
    }
    // Answered: by the picture, or by a sentence about why there is none.
    if (this.pending && (next.showing === this.pending || note)) this.pending = '';
    if (first) {
      const last = firstTarget(this.kept.recent, next);
      if (last && last !== next.showing) return this.show(last);
      this.pending = '';
    }
    if (!this.pending) this.used(next.showing);
  }

  /** Ticked, and macOS on this Mac says no: a tick that does nothing misleads. */
  private grabbed(on: boolean): void {
    if (on) this.noGrab = false;
    else if (this.kept.allShortcuts) {
      this.noGrab = true;
      this.set({ allShortcuts: false });
    }
  }

  private used(id: string): void {
    if (!id || this.kept.recent[0]?.id === id) return;
    const t = [...this.screens, ...this.apps].find((x) => x.id === id);
    if (t) this.keep({ recent: rememberShown(this.kept.recent, t) });
  }

  /** The session is over. What was on screen stays, dimmed, until it is back. */
  private async ended(why: string): Promise<void> {
    this.phase = this.wasLive ? 'waiting' : 'opening';
    if (!(await this.letGo())) return;
    if (!this.liveAt) return this.failed(this.turn, why || 'The two Macs could not reach each other directly. Check that both are online.');
    // Asking again is safe: after Stop, or when somebody took over, the other
    // Mac refuses, and the refusal says so here. A session that ended as soon as
    // it began is not asked for in a tight circle.
    if (Date.now() - this.liveAt < 10_000) return this.later();
    this.tries = 0;
    await this.connect();
  }

  /** Give the session back and keep its last picture. False: it was opened or
   *  left meanwhile. */
  private async letGo(): Promise<boolean> {
    const session = this.session;
    const mine = ++this.turn;
    this.session = '';
    if (session) {
      const shot = this.picture ? undefined : await nativeScreen.snapshot(session);
      if (shot && mine === this.turn) this.picture = shot;
      void nativeScreen.close(session);
      this.giveBack(session);
    }
    if (mine !== this.turn) return false;
    this.view = '';
    this.silent = false;
    this.stats = null;
    this.pending = '';
    return true;
  }

  show(target: string): void {
    if (!target) return;
    this.note = '';
    clearTimeout(this.pendingTimer);
    if (!this.session) {
      // Not connected now: the first one shown when it is.
      this.pending = target;
      const t = [...this.screens, ...this.apps].find((x) => x.id === target);
      if (t) this.keep({ recent: rememberShown(this.kept.recent, t) });
      return;
    }
    if (target !== this.state?.showing) {
      this.pending = target;
      this.pendingTimer = setTimeout(() => (this.pending = ''), 4000);
    } else this.pending = '';
    void nativeScreen.show(this.session, target);
  }

  openApp(id: string): void {
    if (!this.kept.apps.includes(id)) this.keep({ apps: [...this.kept.apps, id] });
    this.show(id);
  }

  closeApp(id: string): void {
    if (!this.closable) return;
    const next = this.tab === id ? afterClose(id, this.tabs, this.state?.screens ?? []) : null;
    this.keep({ apps: this.kept.apps.filter((a) => a !== id) });
    if (next) this.show(next);
  }

  chord(chord: string): void {
    if (chord === 'leave' || chord === 'fullscreen') return this.onleave(chord);
    const to = chordTab(chord, this.tabs, this.tab);
    if (to && to !== this.tab) this.show(to);
  }

  /** Change what is remembered for this computer, and apply it. */
  set(change: Partial<Pick<Remembered, 'sharpness' | 'actual' | 'allShortcuts' | 'clipboard'>>): void {
    if (change.allShortcuts) this.noGrab = false;
    this.keep(change);
    this.sendOptions();
  }

  setViewOnly(on: boolean): void {
    this.viewOnly = on;
    this.sendOptions();
  }

  private sendOptions(): void {
    if (!this.session) return;
    void nativeScreen.options(this.session, {
      view_only: this.looking,
      all_shortcuts: this.kept.allShortcuts,
      actual: this.kept.actual,
      max_side: maxSide(this.kept.sharpness),
      clipboard: this.kept.clipboard && !this.looking,
    });
  }

  /** Returns what went wrong, or ''. */
  async send(shortcut: SentShortcut): Promise<string> {
    if (!this.session) return 'The connection is not open.';
    try {
      await nativeScreen.send(this.session, shortcut);
      return '';
    } catch (e) {
      return loadErrorText(e);
    }
  }

  /** Close for good: Disconnect, or the page goes away. */
  leave(): void {
    this.turn++;
    clearTimeout(this.timer);
    clearTimeout(this.pendingTimer);
    const session = this.session;
    this.session = '';
    this.view = '';
    if (!session) return;
    void nativeScreen.close(session);
    this.giveBack(session);
  }
}
