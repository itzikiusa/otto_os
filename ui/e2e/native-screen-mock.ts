import type { Page } from '@playwright/test';
import type { HostState, ScreenEvent } from '../src/lib/nativeScreen';

/** The desktop shell's screen commands, acted out in the page: each is logged
 *  and answered with the events docs/contracts/desktop.md names, so a spec
 *  drives Otto's side of another Mac without a native view or another Mac. */
export interface ScreenCall { command: string; args: Record<string, unknown> }

const START: HostState = {
  // Not in order: the page sorts them as they stand there.
  screens: [
    { id: 'screen:1', name: 'Built-in Display', x: 0, y: 0, width: 1512, height: 982, main: true },
    { id: 'screen:3', name: 'Sidecar Display', x: 1512, y: 0, width: 1366, height: 1024, main: false },
    { id: 'screen:2', name: 'LG HDR 4K', x: -2560, y: 0, width: 2560, height: 1440, main: false },
  ],
  apps: [{ id: 'app:com.google.Chrome', name: 'Google Chrome' }, { id: 'app:com.jetbrains.goland', name: 'GoLand' }],
  showing: 'screen:1', width: 2560, height: 1662, locked: false, can_control: true, can_capture: true, paused: false, note: null, encoder: 'HEVC',
};

/** A session starts as the real one does: a first state with nothing on show and
 *  no note, then `start`. */
export async function mockNativeScreen(page: Page, start: Partial<HostState> = {}): Promise<void> {
  await page.addInitScript((first) => {
    if (window.top !== window) return;
    let seq = 0;
    const callbacks = new Map<number, (value: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    const calls: { command: string; args: Record<string, unknown> }[] = [];
    const world = { calls, state: { ...first } as Record<string, unknown>, session: '', say, hold: false };
    function say(event: Record<string, unknown>): void {
      const { kind, ...rest } = event;
      if (kind === 'state') world.state = { ...world.state, ...rest };
      tell(kind === 'state' ? { kind, ...world.state } : event);
    }
    function tell(event: Record<string, unknown>): void {
      const payload = [world.session, event];
      for (const [id, l] of listeners) if (l.event === 'otto://screen') callbacks.get(l.handler)?.({ id, event: l.event, payload });
    }
    Object.assign(window, {
      __nativeScreen: world,
      __OTTO_EVENTS__: { unregisterListener: (_event: string, id: number) => listeners.delete(id) },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback(callback: (value: unknown) => void) { callbacks.set(++seq, callback); return seq; },
        unregisterCallback: (id: number) => callbacks.delete(id),
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: Record<string, unknown> = {}) {
          if (command === 'plugin:event|listen') { listeners.set(++seq, { event: String(args.event), handler: Number(args.handler) }); return seq; }
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (command === 'open_popout' || command === 'window_close') calls.push({ command, args: { ...args } });
          if (!command.startsWith('screen_')) return null;
          calls.push({ command, args: { ...args } });
          if (command === 'screen_open') {
            world.session = String(args.session);
            setTimeout(() => {
              say({ kind: 'link', phase: 'connecting', why: null, code: null });
              say({ kind: 'link', phase: 'connected', why: null, code: null });
              tell({ kind: 'state', ...world.state, showing: '', width: 0, height: 0, note: null });
              setTimeout(() => {
                if (world.hold) return;
                say({ kind: 'state' });
                say({ kind: 'stats', fps: 60, delay_ms: 35, slow_ms: 48, link_ms: 4, mbps: 18.2, loss: 0.004 });
              }, 50);
            }, 0);
          }
          if (command === 'screen_show') setTimeout(() => say({ kind: 'state', showing: args.target, note: null }), 0);
          if (command === 'screen_snapshot') return 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"/>';
          return null;
        },
      },
    });
  }, { ...START, ...start });
}

type Fixture = Window & { __nativeScreen: { calls: ScreenCall[]; hold: boolean; say(event: Record<string, unknown>): void } };

/** Sessions opened from now on stay at their first, empty state. */
export const holdPicture = (page: Page, on: boolean): Promise<void> =>
  page.evaluate((h) => { (window as unknown as Fixture).__nativeScreen.hold = h; }, on);

export const screenCalls = (page: Page, command: string): Promise<ScreenCall['args'][]> =>
  page.evaluate((c) => (window as unknown as Fixture).__nativeScreen.calls.filter((x) => x.command === c).map((x) => x.args), command);

/** The other Mac, or the link to it, reports something. A state holds only what changed. */
export const macSays = (page: Page, event: ({ kind: 'state' } & Partial<HostState>) | Exclude<ScreenEvent, { kind: 'state' }>): Promise<void> =>
  page.evaluate((e) => (window as unknown as Fixture).__nativeScreen.say(e as unknown as Record<string, unknown>), event);
