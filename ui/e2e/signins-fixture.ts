import type { Page } from '@playwright/test';
import type { Signin, SigninBinding } from '../src/lib/api/types';

/** Sign-ins against the in-page mock (`otto_mock`): this answers the routes the
 *  mock doesn't have, keeps what was sent, and plays the daemon's cue when a
 *  test moves a run on. No identity provider and no daemon is contacted. */
export interface SigninWorld {
  signins: Signin[];
  bindings: Record<string, SigninBinding>;
  credentials: { id: string; workspace_id: string; domain: string; username: string }[];
  controllers: { id: string; name: string; url: string }[];
  argo: Record<string, unknown>[];
  environments: { id: string; name: string; variables: Record<string, string>; secret_keys: string[] }[];
  /** `METHOD /path` → what the next calls answer (instead of the routes below). */
  answers: Record<string, { status: number; json: unknown }>;
  paired: boolean;
}

export const signin = (over: Partial<Signin> = {}): Signin => ({
  id: 's1',
  name: 'Jenkins',
  url: 'https://jenkins.example.com/',
  credential: { id: 'cred1', workspace_id: 'ws', domain: 'login.microsoftonline.com', username: 'dana@example.com' },
  hosts: ['login.microsoftonline.com'],
  provider: null,
  state: 'signed_out',
  two_factor: null,
  reason: null,
  message: null,
  at_host: null,
  error_code: null,
  options: [],
  page_id: null,
  renewing: false,
  last_success_at: null,
  expires_at: null,
  used_by: [],
  created_at: '2026-12-26T08:00:00Z',
  updated_at: '2026-12-26T08:00:00Z',
  ...over,
});

export interface Call {
  method: string;
  path: string;
  body: Record<string, unknown> | null;
}

export async function installSignins(page: Page, world: Partial<SigninWorld> = {}): Promise<void> {
  const full: SigninWorld = {
    signins: [],
    bindings: {},
    credentials: [{ id: 'cred1', workspace_id: 'ws', domain: 'login.microsoftonline.com', username: 'dana@example.com' }],
    controllers: [],
    argo: [],
    environments: [],
    answers: {},
    paired: false,
    ...world,
  };
  await page.addInitScript((w) => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_bar_pref', 'hidden');
    type Any = any; // eslint-disable-line @typescript-eslint/no-explicit-any
    const calls: Any[] = [];
    const sockets: Any[] = [];
    const cue = () => {
      const data = JSON.stringify({ type: 'resource_changed', kind: 'signin', op: 'updated' });
      for (const s of sockets) s.onmessage?.(new MessageEvent('message', { data }));
    };
    const set = (id: string, patch: Any) => {
      w.signins = w.signins.map((s) => (s.id === id ? { ...s, ...patch } : s));
    };
    (window as Any).__si = { w, calls, set, cue };
    const json = (status: number, v: unknown) => new Response(status === 204 ? null : JSON.stringify(v), { status, headers: { 'content-type': 'application/json' } });
    const idle = { two_factor: null, reason: null, message: null, at_host: null, error_code: null, options: [], page_id: null };
    const route = (method: string, path: string, body: Any): Response | null => {
      const given = w.answers[`${method} ${path.replace(/^\/workspaces\/[^/]+/, '/workspaces/ws')}`];
      if (given) return json(given.status, given.json);
      const p = path.split('/').filter(Boolean);
      if (path === '/phone/device/me') return json(200, { device: w.paired ? { id: 'd1', name: 'Phone' } : null });
      if (/^\/workspaces\/[^/]+\/browser\/credentials$/.test(path)) {
        if (method === 'GET') return json(200, w.credentials);
        const made = { id: 'cred-new', workspace_id: 'ws', domain: body.domain, username: body.username, allow_agent_use: !!body.allow_agent_use };
        w.credentials = [...w.credentials, made];
        return json(200, made);
      }
      if (p[0] === 'browser' && p[1] === 'credentials' && method === 'PATCH') return json(200, w.credentials.find((c) => c.id === p[2]));
      const env = /^\/workspaces\/[^/]+\/api-client\/environments(?:\/([^/]+))?$/.exec(path);
      if (env && method === 'GET') return json(200, w.environments);
      if (/^\/workspaces\/[^/]+\/api-client\/requests\/summaries$/.test(path)) return json(200, []);
      if (env?.[1] && method === 'PATCH') return json(200, { ...w.environments.find((e) => e.id === env[1]), name: body.name, variables: body.variables });
      if (path === '/jenkins/controllers') {
        const row = (c: Any) => ({ username: 'otto', has_token: true, environment: 'dev', allow_private: false, created_at: '', updated_at: '', ...c });
        if (method === 'GET') return json(200, w.controllers.map(row));
        w.controllers = [...w.controllers, { id: 'j-new', name: body.name, url: body.url }];
        return json(201, row({ ...body, id: 'j-new', token: undefined }));
      }
      if (p[0] === 'jenkins' && p.length === 3 && method === 'PATCH') return json(200, { ...w.controllers.find((c) => c.id === p[2]), ...body, id: p[2], environment: 'dev', has_token: true });
      if (path === '/argocd/connections') {
        if (method === 'GET') return json(200, w.argo);
        w.argo = [...w.argo, { ...body, id: 'a-new', token: undefined, has_token: true, created_at: '', updated_at: '' }];
        return json(201, w.argo.at(-1));
      }
      if (path === '/gha/connections') return json(200, []);
      if (p[0] !== 'signins') return null;
      if (p[1] === 'bindings') {
        const key = `${p[2]}/${p[3]}`;
        if (method === 'GET') return json(200, w.bindings[key] ?? null);
        if (method === 'DELETE') {
          delete w.bindings[key];
          return json(204, null);
        }
        const s = w.signins.find((x) => x.id === body.signin_id)!;
        w.bindings[key] = { kind: p[2] as Any, consumer_id: p[3], signin_id: s.id, signin_name: s.name, state: s.state, yours: true, options: body.options };
        return json(200, w.bindings[key]);
      }
      if (p.length === 1) {
        if (method === 'GET') return json(200, w.signins);
        const c = w.credentials.find((x) => x.id === body.credential_id)!;
        const s = { ...idle, id: 's-new', name: body.name, url: body.url, hosts: body.hosts, provider: body.provider || null, credential: c, state: 'signed_out', renewing: false, last_success_at: null, expires_at: null, used_by: [], created_at: '', updated_at: '' } as Any;
        w.signins = [...w.signins, s];
        return json(200, s);
      }
      const now = () => json(200, w.signins.find((x) => x.id === p[1]));
      if (method === 'DELETE') {
        w.signins = w.signins.filter((x) => x.id !== p[1]);
        return json(204, null);
      }
      if (method === 'PATCH') set(p[1], { ...(body.name ? { name: body.name } : {}), ...(body.hosts ? { hosts: body.hosts } : {}), ...(body.provider !== undefined ? { provider: body.provider || null } : {}) });
      if (p[2] === 'start') set(p[1], { ...idle, state: 'signing_in' });
      if (p[2] === 'cancel') set(p[1], { ...idle, state: 'signed_out' });
      if (p[2] === 'code') set(p[1], { ...idle, state: 'signing_in' });
      if (p[2] === 'sign-out') set(p[1], { ...idle, state: 'signed_out', reason: 'signed_out_by_you', message: 'You signed out.' });
      return now();
    };
    // The mock replaces `fetch` and `WebSocket` when the app starts: stand in front of both.
    let inner: typeof fetch = window.fetch.bind(window);
    const front = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      const at = url.indexOf('/api/v1/');
      if (at !== -1) {
        const path = url.slice(at + 7).split('?')[0];
        const method = (init?.method ?? 'GET').toUpperCase();
        const body = typeof init?.body === 'string' && init.body ? JSON.parse(init.body) : null;
        const res = route(method, path, body);
        if (res) {
          calls.push({ method, path, body });
          return res;
        }
        if (/\/browser\/tabs\//.test(path)) calls.push({ method, path, body });
      }
      return inner(input, init);
    };
    Object.defineProperty(window, 'fetch', { configurable: true, get: () => front, set: (f) => (inner = f) });
    let Sock: Any = window.WebSocket;
    Object.defineProperty(window, 'WebSocket', {
      configurable: true,
      get: () => Sock,
      set: (S: Any) => {
        Sock = function (url: string, protocols?: string[]) {
          const s = new S(url, protocols);
          if (String(url).includes('/ws/events')) sockets.push(s);
          return s;
        };
        for (const k of ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED']) Sock[k] = S[k];
      },
    });
  }, full);
}

/** Move a run on as the daemon would: new state, then the id-less cue. */
export async function advance(page: Page, id: string, patch: Partial<Signin>): Promise<void> {
  await page.evaluate(([i, p]) => {
    const si = (window as any).__si; // eslint-disable-line @typescript-eslint/no-explicit-any
    si.set(i, p);
    si.cue();
  }, [id, patch] as const);
}

export const setAnswer = (page: Page, key: string, answer: { status: number; json: unknown } | null): Promise<void> =>
  page.evaluate(([k, a]) => {
    const w = (window as any).__si.w; // eslint-disable-line @typescript-eslint/no-explicit-any
    if (a) w.answers[k] = a;
    else delete w.answers[k];
  }, [key, answer] as const);

/** The writes the page made, in order. */
export const writes = async (page: Page): Promise<Call[]> =>
  (await page.evaluate(() => (window as any).__si.calls as Call[])).filter((c) => c.method !== 'GET'); // eslint-disable-line @typescript-eslint/no-explicit-any
