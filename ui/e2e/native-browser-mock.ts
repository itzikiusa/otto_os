import type { Page } from '@playwright/test';

/** The desktop shell's browser commands, acted out in the page: each command
 *  is logged and answered with the events docs/contracts/desktop.md names, so
 *  the specs drive Otto's side of the native tabs without a native view. */
export interface NativeCall { command: string; args: Record<string, unknown> }

export async function mockNativeBrowser(page: Page): Promise<void> {
  await page.addInitScript(() => {
    if (window.top !== window) return;
    let seq = 0;
    const callbacks = new Map<number, (value: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    const calls: { command: string; args: Record<string, unknown> }[] = [];
    /** Where each view is going, and the document it has on screen. */
    const views = new Map<string, string>();
    const onScreen = new Map<string, string>();
    const emit = (event: string, payload: unknown): void => {
      for (const [id, l] of listeners) if (l.event === event) callbacks.get(l.handler)?.({ id, event, payload });
    };
    const say = (id: string, event: Record<string, unknown>): void => {
      if (event.kind === 'adopted') views.set(String(event.tab), String(event.url));
      if (event.kind === 'committed') onScreen.set(id, String(event.url));
      emit('otto://browser-page', [id, event]);
    };
    const state = (id: string, url: string, more: Record<string, unknown> = {}): void => {
      const host = url.startsWith('/') ? url.split('/').pop()! : new URL(url).host;
      say(id, { kind: 'state', url, title: `Title of ${host}`, loading: false, progress: 1, back: false, forward: false, security: url.startsWith('/') ? 'file' : url.startsWith('https:') ? 'secure' : 'insecure', ...more });
    };
    const load = (id: string, full: string): void => {
      const url = full.replace(/^(https?:\/\/)[^/@]*@/, '$1'); // browser.m reports it without
      const left = onScreen.get(id) ?? '';
      views.set(id, url);
      setTimeout(() => {
        // While an address loads, `url` is still the page being left.
        state(id, url, { url: left, loading: true, progress: 0.3, title: '' });
        if (url.includes('bad-cert')) say(id, { kind: 'error', reason: 'certificate', url, host: new URL(url).host, detail: 'The certificate for this server is invalid.', proceed: true });
        else if (url.includes('file.zip')) { state(id, url, { url: left }); say(id, { kind: 'stayed', url: left }); }
        else if (url.includes('slow')) return;
        else { say(id, { kind: 'committed', url }); state(id, url); }
      }, 0);
    };
    const act = (id: string, action: string, value: unknown): unknown => {
      const url = views.get(id) ?? '';
      switch (action) {
        case 'find': return { found: (value as { text: string }).text === 'here' };
        case 'proceed': say(id, { kind: 'committed', url }); state(id, url, { security: 'exception' }); return true;
        case 'snapshot': return { image: 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"/>' };
        case 'suspend': return { suspended: false };
        case 'reload': case 'reload-fresh': load(id, url); return null;
        case 'stop': {
          const left = onScreen.get(id) ?? '';
          state(id, url, { url: left });
          if (left) say(id, { kind: 'stayed', url: left });
          else say(id, { kind: 'error', reason: 'stopped', url, host: new URL(url).host, detail: '', proceed: false });
          return null;
        }
        default: return null;
      }
    };
    Object.assign(window, {
      __nativeBrowser: { calls, say, views },
      __OTTO_EVENTS__: { unregisterListener: (_event: string, id: number) => listeners.delete(id) },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback(callback: (value: unknown) => void) { callbacks.set(++seq, callback); return seq; },
        unregisterCallback: (id: number) => callbacks.delete(id),
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: Record<string, unknown> = {}) {
          if (command === 'plugin:event|listen') { listeners.set(++seq, { event: String(args.event), handler: Number(args.handler) }); return seq; }
          if (command === 'plugin:event|unlisten') return null;
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (!command.startsWith('browser_')) return null;
          calls.push({ command, args: { ...args } });
          const id = String(args.id);
          if (command === 'browser_open' || command === 'browser_navigate') load(id, String(args.url));
          if (command === 'browser_attach' && !views.has(id)) throw new Error('This tab is not open.');
          if (command === 'browser_close') { views.delete(id); onScreen.delete(id); }
          if (command === 'browser_action') return act(id, String(args.action), args.value);
          if (command === 'browser_open_file') {
            const path = decodeURIComponent(String(args.path).replace(/^file:\/\//, ''));
            if (path.includes('missing')) throw new Error('There is no file at this path.');
            load(id, path);
            const alone = path.includes('Downloads') && !args.neighbours ? 'downloaded' : null;
            return { path, folder: alone ? null : path.replace(/\/[^/]*$/, ''), alone };
          }
          return null;
        },
      },
    });
  });
}

type Fixture = Window & { __nativeBrowser: { calls: NativeCall[]; say(id: string, event: Record<string, unknown>): void } };

export const nativeCalls = (page: Page, command: string): Promise<NativeCall['args'][]> =>
  page.evaluate((c) => (window as unknown as Fixture).__nativeBrowser.calls.filter((x) => x.command === c).map((x) => x.args), command);

/** A page reports something, as the shell would. */
export const pageSays = (page: Page, id: string, event: Record<string, unknown>): Promise<void> =>
  page.evaluate(([i, e]) => (window as unknown as Fixture).__nativeBrowser.say(i as string, e as Record<string, unknown>), [id, event] as const);
