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
  afterClose, appTabs, chordTab, comesBack, computerLine, firstTarget, maxSide, parseRemembered, reconnectWait,
  rememberShown, screenTabs, type ComputerLine, type Remembered, type Shown,
} from './model';

const rememberedKey = (id: string): string => `otto.computer.${id}`;
/** Written to ask a window that already shows the computer for another tab. */
export const askKey = (id: string): string => `otto.computer.${id}.show`;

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

/** `opening`: nothing was shown yet. `waiting`: it was, and Otto connects again
 *  by itself. `closed`: a person has to decide (`problem` says about what). */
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
  /** Why it is closed, and the way on. */
  problem = $state.raw<ComputerLine | null>(null);
  /** The picture, for while the native view is off screen. */
  picture = $state('');
  /** The other Mac's own limit, and the choice made here. */
  lookOnly = $state(false);
  viewOnly = $state(false);
  kept = $state.raw<Remembered>(parseRemembered(null));
  /** Give the keyboard to the other Mac as soon as its view is on screen. */
  wantsKeyboard = false;

  readonly id: string;
  private readonly rect: () => Rect | null;
  private readonly onleave: (chord: 'leave' | 'fullscreen') => void;
  private session = '';
  /** The next state is the first of its session. */
  private fresh = true;
  private turn = 0;
  private tries = 0;
  private wasLive = false;
  /** When the session's picture first came; 0 = it never did. */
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
  get looking(): boolean { return this.lookOnly || this.viewOnly || this.state?.can_control === false; }

  private keep(change: Partial<Remembered>): void {
    // Another window may have written its own part meanwhile.
    this.kept = { ...remembered(this.id), ...change };
    remember(this.id, this.kept);
  }

  async connect(takeOver = false): Promise<void> {
    const mine = ++this.turn;
    clearTimeout(this.timer);
    this.phase = this.wasLive ? 'waiting' : 'opening';
    this.problem = null;
    let session = '';
    try {
      const s = await remoteWorkApi.openScreen(this.id, takeOver);
      session = s.session;
      if (mine !== this.turn) return this.giveBack(session);
      this.name = s.name;
      this.keep({ name: s.name });
      this.lookOnly = s.view_only;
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
    else if (e.phase === 'ended') void this.ended(e.why ?? '');
    else {
      this.silent = e.phase === 'reconnecting';
      if (e.phase === 'connected') {
        this.phase = 'live';
        this.wasLive = true;
        this.liveAt ||= Date.now();
      }
    }
  }

  private heardState(next: HostState): void {
    const first = this.fresh;
    this.fresh = false;
    this.state = next;
    const note = next.note ?? '';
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

  private used(id: string): void {
    if (!id || this.kept.recent[0]?.id === id) return;
    const t = [...this.screens, ...this.apps].find((x) => x.id === id);
    if (t) this.keep({ recent: rememberShown(this.kept.recent, t) });
  }

  /** The session is over. What was on screen stays, dimmed, until it is back. */
  private async ended(why: string): Promise<void> {
    const session = this.session;
    const mine = ++this.turn;
    this.session = '';
    this.phase = this.wasLive ? 'waiting' : 'opening';
    const shot = this.picture ? undefined : await nativeScreen.snapshot(session);
    if (shot && mine === this.turn) this.picture = shot;
    void nativeScreen.close(session);
    this.giveBack(session);
    if (mine !== this.turn) return;
    this.view = '';
    this.silent = false;
    this.stats = null;
    this.pending = '';
    if (!this.liveAt) return this.failed(mine, why || 'The two Macs could not reach each other directly. Check that both are online.');
    // Asking again is safe: after Stop, or when somebody took over, the other
    // Mac refuses, and the refusal says so here. A session that ended as soon as
    // it began is not asked for in a tight circle.
    if (Date.now() - this.liveAt < 10_000) return this.later();
    this.tries = 0;
    await this.connect();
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
      view_only: this.lookOnly || this.viewOnly,
      all_shortcuts: this.kept.allShortcuts,
      actual: this.kept.actual,
      max_side: maxSide(this.kept.sharpness),
      clipboard: this.kept.clipboard && !this.lookOnly && !this.viewOnly,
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
