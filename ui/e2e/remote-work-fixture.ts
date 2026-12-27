// Remote work and the phone tunnel against a stand-in: every /remote-work/** and
// /phone/** call is answered here (docs/contracts/api.md "Remote work" and
// "Phone access"), and every write is kept in `calls` so a spec can say what
// was sent, and that nothing was before a person said so.
import { expect, type Locator, type Page, type Route } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import type {
  PhoneTunnel, RemoteAsking, RemoteComputer, RemoteHost, RemoteHostApp, RemoteHostFolder, RemoteRun, RemoteSendPreview,
} from '../src/lib/api/types';

const ago = (s: number): string => new Date(Date.now() - s * 1000).toISOString();
export const FINGERPRINT = 'AB12CD34EF56'.repeat(5) + 'AB12';

export function computer(over: Partial<RemoteComputer> = {}): RemoteComputer {
  return {
    id: 'c1', name: 'Studio', address: 'https://studio.local:7701', addresses: ['https://studio.local:7701'], fingerprint: FINGERPRINT, created_at: ago(90_000), last_seen_at: ago(5),
    state: 'online', detail: null, least_busy: true, path: 'direct',
    control: { allowed: true, state: 'ready', used_by: null, view_only: false, screens: 3 },
    status: { name: 'Studio', os: 'macos', arch: 'aarch64', running: 0, queued: 0, max_jobs: 2, cpu_limit: 0,
      load: { cores: 12, load1: 1.8, memory_pressure: 'normal', ram_bytes: 64 * 1024 ** 3, disk_free_bytes: 412 * 1024 ** 3 } },
    ...over,
  };
}

export function remoteRun(over: Partial<RemoteRun> = {}): RemoteRun {
  return {
    id: 'r1', by_agent: false, computer_id: 'c1', computer_name: 'Studio', folder: '/work/shop', repo_name: 'shop',
    command: 'cargo test --workspace', results: [], state: 'done', exit_code: 0, error: null, sent_files: 1204, sent_bytes: 18_000_000,
    transfer_bytes: 42_000, output_bytes: 0, files: [], created_at: ago(400), started_at: ago(390), finished_at: ago(200),
    reconnecting_since: null, cancelling: false, ...over,
  };
}

/** This Mac as one that others control; off, with nothing allowed by macOS. */
export const control = (over: Partial<RemoteHost['control']> = {}): RemoteHost['control'] => ({
  enabled: false, apps: null, relock: true, app_running: true, reachable: true, restart_needed: false, stopped: false, session: null, changed_outside: false, no_keychain: false,
  permissions: { capture: false, control: false, control_place: 'override', stays_awake: false, locked: false, screens: 1, supported: true, network: null },
  ...over,
});

export interface World {
  host: RemoteHost;
  computers: RemoteComputer[];
  runs: RemoteRun[];
  outputs: Record<string, string>;
  asking: RemoteAsking;
  folders: RemoteHostFolder[];
  apps: RemoteHostApp[];
  preview: RemoteSendPreview;
  tunnel: PhoneTunnel;
  serving: boolean;
  phone: boolean;
  /** How long the other Mac takes to answer a new pairing, in ms. */
  askDelay: number;
  /** Paths answered with an error, by how they start. */
  fail: Record<string, { status: number; message: string }>;
  calls: { method: string; path: string; body: unknown }[];
}

export async function standIn(page: Page, over: Partial<World> = {}): Promise<World> {
  const w: World = {
    host: { supported: true, enabled: false, can_manage: true, max_jobs: 1, cpu_limit: 0, cores: 10, name: 'MacBook', addresses: [], fingerprint: null, pending: [], clients: [], jobs: [], control: control() },
    computers: [computer()],
    runs: [],
    outputs: {},
    asking: { id: 'a1', name: 'Studio', address: 'https://studio.local:7701', fingerprint: FINGERPRINT, code: '042917', expires_at: new Date(Date.now() + 290_000).toISOString(), status: 'waiting', confirmed: false, error: null, computer_id: null },
    folders: [
      { kind: 'repository', client_id: 'k1', client_name: 'Laptop', repo_key: 'shop-1', repo_name: 'shop', bytes: 7 * 1024 ** 3, in_use: false },
      { kind: 'snapshot', client_id: '', client_name: '', repo_key: 'site-1', repo_name: 'site', bytes: 90 * 1024 ** 2, in_use: true },
      { kind: 'runs', client_id: 'k1', client_name: 'Laptop', repo_key: '', repo_name: '', bytes: 12 * 1024 ** 2, in_use: false },
    ],
    apps: [
      ...Array.from({ length: 40 }, (_, i) => ({ id: `com.example.app${i}`, name: `Example ${String(i).padStart(2, '0')}` })),
      { id: 'com.jetbrains.goland', name: 'GoLand' }, { id: 'com.google.Chrome', name: 'Google Chrome' }, { id: 'com.apple.Terminal', name: 'Terminal' },
    ],
    preview: {
      root: '/work/shop', repo_name: 'shop', subdir: '', file_count: 1204, total_bytes: 18_000_000, files: ['Cargo.toml', 'src/main.rs', 'src/new-file.rs'],
      skipped: [{ path: '.env.local', reason: 'may hold secrets' }, { path: 'keys/server.pem', reason: 'may hold secrets' }], skipped_count: 2,
    },
    tunnel: { installed: true, cli_path: '/opt/homebrew/bin/cloudflared', hostname: null, has_token: false, enabled: false, state: 'off', detail: null, reachable: null, reach_detail: null, service: 'http://127.0.0.1:7700', can_manage: true },
    serving: false,
    phone: false,
    askDelay: 0,
    fail: {},
    calls: [],
    ...over,
  };
  const json = (r: Route, body: unknown, status = 200): Promise<void> => r.fulfill({ status, json: body });
  const answer = async (route: Route): Promise<void> => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.replace(/^.*\/api\/v1/, '');
    const method = req.method();
    const body = req.postData() ? (req.postDataJSON() as Record<string, unknown>) : null;
    if (method === 'OPTIONS') return route.fulfill({ status: 204, headers: { 'access-control-allow-origin': '*', 'access-control-allow-headers': '*', 'access-control-allow-methods': '*' } });
    if (method !== 'GET') w.calls.push({ method, path, body });
    const bad = Object.entries(w.fail).find(([start]) => `${method} ${path}`.startsWith(start))?.[1];
    if (bad) return json(route, { code: 'conflict', message: bad.message }, bad.status);
    const is = (m: string, p: string | RegExp): RegExpMatchArray | null => (m !== method ? null : typeof p === 'string' ? (p === path ? [path] : null) : path.match(p));
    let m: RegExpMatchArray | null;

    if (is('GET', '/remote-work/host')) return json(route, w.host);
    if (is('PUT', '/remote-work/host')) {
      const { control_enabled, control_apps, control_relock, ...rest } = body as { control_enabled?: boolean; control_apps?: string[] | null; control_relock?: boolean };
      w.host = { ...w.host, ...rest, control: { ...w.host.control,
        ...(control_enabled === undefined ? {} : { enabled: control_enabled }),
        ...(control_apps === undefined ? {} : { apps: control_apps }),
        ...(control_relock === undefined ? {} : { relock: control_relock }) } };
      if (body?.enabled) w.host = { ...w.host, addresses: ['https://macbook.local:7701'], fingerprint: FINGERPRINT };
      if (body?.enabled === false) w.host = { ...w.host, jobs: [], pending: [] };
      return json(route, w.host);
    }
    if (is('GET', '/remote-work/host/disk')) return json(route, w.folders);
    if (is('POST', '/remote-work/host/clean')) {
      const one = body as Partial<RemoteHostFolder>;
      w.folders = w.folders.filter((f) => f.in_use || (one.kind && !(f.kind === one.kind && f.client_id === (one.client_id ?? '') && f.repo_key === (one.repo_key ?? ''))));
      return json(route, w.folders);
    }
    if ((m = is('POST', /^\/remote-work\/host\/pairings\/([^/]+)\/(approve|deny)$/))) {
      const p = w.host.pending.find((x) => x.id === m![1]);
      w.host = { ...w.host, pending: [], clients: p && m[2] === 'approve' ? [{ id: 'k1', name: p.name, created_at: ago(0), last_seen_at: ago(0), last_ip: p.peer_ip, can_work: body?.commands !== false, can_control: body?.control === true }] : w.host.clients };
      return json(route, { ok: true });
    }
    if ((m = is('PATCH', /^\/remote-work\/host\/clients\/([^/]+)$/))) { w.host = { ...w.host, clients: w.host.clients.map((c) => (c.id === m![1] ? { ...c, ...body } : c)) }; return json(route, { ok: true }); }
    if (is('POST', '/remote-work/host/control/stop')) { w.host = { ...w.host, control: { ...w.host.control, stopped: true, session: null } }; return json(route, { ok: true }); }
    if (is('POST', '/remote-work/host/control/allow')) { w.host = { ...w.host, control: { ...w.host.control, stopped: false } }; return json(route, { ok: true }); }
    if (is('GET', '/remote-work/host/apps')) return json(route, w.apps);
    if (is('POST', '/remote-work/host/control/ask')) return json(route, { ok: true });
    if ((m = is('POST', /^\/remote-work\/computers\/([^/]+)\/screen$/))) {
      const n = w.calls.filter((c) => c.method === 'POST' && c.path.endsWith('/screen')).length;
      return json(route, { session: `s${n}`, computer_id: m[1], name: w.computers.find((c) => c.id === m![1])?.name ?? '', view_only: false });
    }
    if (is('DELETE', /^\/remote-work\/computers\/[^/]+\/screen\/[^/]+$/)) return json(route, { ok: true });
    if (is('DELETE', /^\/remote-work\/host\/clients\//)) { w.host = { ...w.host, clients: [] }; return json(route, { ok: true }); }
    if (is('POST', /^\/remote-work\/host\/jobs\//)) { w.host = { ...w.host, jobs: [] }; return json(route, { ok: true }); }
    if (is('GET', '/remote-work/nearby')) return json(route, [{ name: 'Studio', address: 'https://studio.local:7701', addresses: ['https://studio.local:7701', 'https://100.64.0.7:7701'], fingerprint: FINGERPRINT, paired: w.computers.some((c) => c.name === 'Studio') }]);
    if (is('GET', '/remote-work/computers')) return json(route, w.computers);
    if (is('POST', '/remote-work/computers')) {
      await new Promise((r) => setTimeout(r, w.askDelay));
      return json(route, w.asking).catch(() => {});
    }
    if (is('GET', /^\/remote-work\/computers\/pairings\//)) return json(route, w.asking);
    // As in the daemon, a yes only marks it confirmed: `approved` comes later.
    if (is('POST', /^\/remote-work\/computers\/pairings\/[^/]+\/confirm$/)) {
      w.asking = body?.matches ? { ...w.asking, confirmed: true } : { ...w.asking, status: 'denied' };
      return json(route, w.asking);
    }
    if ((m = is('PATCH', /^\/remote-work\/computers\/([^/]+)$/))) { w.computers = w.computers.map((c) => (c.id === m![1] ? { ...c, ...body } : c)); return json(route, { ok: true }); }
    if ((m = is('DELETE', /^\/remote-work\/computers\/([^/]+)$/))) { w.computers = w.computers.filter((c) => c.id !== m![1]); return json(route, { ok: true }); }
    if (is('POST', '/remote-work/preview')) return json(route, w.preview);
    if (is('GET', '/remote-work/runs')) return json(route, w.runs);
    if (is('POST', '/remote-work/runs')) {
      const r = remoteRun({ id: 'new', state: 'running', exit_code: null, finished_at: null, created_at: ago(1), started_at: ago(1), folder: String(body?.folder), command: String(body?.command), results: (body?.results as string[]) ?? [] });
      w.runs = [r, ...w.runs];
      w.outputs.new ??= 'Compiling shop v0.1.0\n';
      return json(route, r);
    }
    if ((m = is('GET', /^\/remote-work\/runs\/([^/]+)\/output$/))) {
      const find = (): RemoteRun | undefined => w.runs.find((r) => r.id === m![1]);
      const offset = Number(url.searchParams.get('offset'));
      const known = url.searchParams.get('known');
      const until = Date.now() + Number(url.searchParams.get('wait')) * 1000;
      const text = (): string => w.outputs[m![1]] ?? '';
      while (Date.now() < until && text().length <= offset && find()?.state === known && !['done', 'failed', 'cancelled', 'lost'].includes(known ?? '')) await new Promise((r) => setTimeout(r, 100));
      const data = text().slice(offset);
      return json(route, { offset, next: offset + data.length, total: text().length, data, run: { ...find(), output_bytes: text().length } }).catch(() => {});
    }
    if ((m = is('POST', /^\/remote-work\/runs\/([^/]+)\/cancel$/))) {
      w.runs = w.runs.map((r) => (r.id !== m![1] ? r : body?.give_up ? { ...r, state: 'lost', finished_at: ago(0), error: 'You stopped waiting for Studio.' } : { ...r, cancelling: true }));
      return json(route, w.runs.find((r) => r.id === m![1]));
    }
    if (is('GET', /^\/remote-work\/runs\/[^/]+\/results\/\d+$/)) return route.fulfill({ body: 'zip', contentType: 'application/octet-stream' });
    if ((m = is('GET', /^\/remote-work\/runs\/([^/]+)$/))) return json(route, { ...w.runs.find((r) => r.id === m![1]), output_bytes: (w.outputs[m[1]] ?? '').length });
    if ((m = is('DELETE', /^\/remote-work\/runs\/([^/]+)$/))) { w.runs = w.runs.filter((r) => r.id !== m![1]); return json(route, { ok: true }); }

    if (is('GET', '/phone/device/me')) return json(route, { device: w.phone ? { id: 'p1', name: 'My iPhone', user_agent: null, created_at: ago(9000), last_seen_at: ago(1), last_ip: null, idle_expires_at: ago(-9e5), expires_at: ago(-9e6), current: true } : null });
    if (is('GET', '/phone/status')) return json(route, {
      installed: w.serving, cli_path: null, backend_state: null, logged_in: w.serving, tailnet: null, magic_dns: true, self_name: 'macbook.tail42.ts.net', self_ips: [],
      devices: [], serving: w.serving ? { url: 'https://macbook.tail42.ts.net', https: true, port: 443 } : null, other_serves: false, note: null, error: null, can_manage: true,
      tunnel_url: w.tunnel.enabled ? `https://${w.tunnel.hostname}` : null,
    });
    if (is('GET', '/phone/devices')) return json(route, []);
    if (is('GET', '/phone/tunnel')) return json(route, w.tunnel);
    if (is('PUT', '/phone/tunnel')) { w.tunnel = { ...w.tunnel, hostname: String(body?.hostname), has_token: true }; return json(route, w.tunnel); }
    if (is('POST', '/phone/tunnel/enable')) { w.tunnel = { ...w.tunnel, enabled: !!body?.enabled, state: body?.enabled ? 'connected' : 'off' }; return json(route, w.tunnel); }
    if (is('POST', '/phone/tunnel/check')) { w.tunnel = { ...w.tunnel, reachable: true }; return json(route, w.tunnel); }
    if (is('DELETE', '/phone/tunnel')) { w.tunnel = { ...w.tunnel, hostname: null, has_token: false, enabled: false, state: 'off' }; return route.fulfill({ status: 204 }); }
    if (is('POST', '/phone/pairings')) return json(route, { id: 'pp', code: 'X', url: (body?.via === 'tunnel' ? `https://${w.tunnel.hostname}` : 'https://macbook.tail42.ts.net') + '/#/pair/X', expires_at: ago(-110) });
    if (is('GET', '/phone/pairings/pp')) return json(route, { id: 'pp', status: 'waiting', expires_at: ago(-110), device_label: null, peer_ip: null, confirm_code: null });
    return route.fallback();
  };
  await page.route(/\/api\/v1\/(remote-work|phone)\//, answer);
  return w;
}

/** The daemon's answer about a Mac allowed by an older Otto (seal.rs, `pair_again`). */
export const PAIR_AGAIN = 'Otto can\'t be sure that Laptop is still the Mac you allowed. On Laptop, remove this Mac from the list and add it again, then tick "Control this Mac" here';

/** It is the only advice there is: whole, beside that Mac, and still there when every toast is gone. */
export async function saysInFull(page: Page, beside: Locator, title: string): Promise<void> {
  const said = beside.getByTestId('mac-problem');
  await expect(said).toContainText(title);
  await expect(said).toContainText(PAIR_AGAIN);
  await page.clock.fastForward(60_000);
  await expect(said).toContainText(PAIR_AGAIN);
  await expect(page.locator('.toast')).toHaveCount(0);
  await expect(page.getByTestId('mac-problem')).toHaveCount(1);
  expect(await said.evaluate((el) => {
    const text = el.querySelector('p')!;
    return text.scrollWidth <= text.clientWidth && text.scrollHeight <= text.clientHeight && el.getBoundingClientRect().height <= el.parentElement!.getBoundingClientRect().height + 1;
  })).toBe(true);
}

const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
/** Light and dark pictures for review, only when asked for. */
export async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: join(SHOTS, `${name}-${scheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}
