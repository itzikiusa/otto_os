import { api, baseUrl } from '../lib/api/client';
import type { PhoneDesktopOpenReceipt as Receipt, PhoneMachineIdentity } from '../lib/api/types/phone-operations';
import { pollWhileVisible } from '../lib/poll';
import { isLoopbackHost } from '../lib/prefetchGate';
import { router } from '../lib/router.svelte';
import { lsGet, lsSet } from '../lib/storage';
import { ws } from '../lib/stores/workspace.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { toasts } from '../lib/toast.svelte';
import { desktopOpenQueue } from './desktopOpenQueue';

async function waitUntil(check: () => boolean, current: () => boolean): Promise<boolean> {
  for (let n = 0; n < 60 && current(); n++) {
    if (check()) return true;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  return false;
}

async function show(item: Receipt, active: () => boolean): Promise<boolean> {
  const workspace = item.workspace_id;
  if (!active() || !ws.workspaces.some(w => w.id === workspace)) return false;
  if (ws.currentId !== workspace && !await ws.select(workspace)) return false;
  const current = () => active() && ws.currentId === workspace;
  if (!current() || !await router.goChecked(item.route)) return false;
  if (!await waitUntil(() => router.parts.join('/') === item.route, current)) return false;
  const here = () => current() && router.parts.join('/') === item.route;
  if (item.file_path) {
    const root = ws.current?.root_path?.replace(/\/+$/, '');
    if (!root || !auth.can('agents', 'view')) return false;
    const [{ ide }, { ideLayout }] = await Promise.all([
      import('../modules/ide/ideStore.svelte'),
      import('../modules/ide/shell/ideLayout.svelte'),
    ]);
    if (!here() || ide.collabRoom || ide.collabIsGuest) return false;
    const inRoot = () => ide.target.kind === 'local' && ide.target.root.replace(/\/+$/, '') === root &&
      (!ide.target.workspace_id || ide.target.workspace_id === workspace);
    if (!inRoot() && !await ide.setLocalTarget(root, workspace, { skipAutoOpen: true })) return false;
    if (!here() || !inRoot()) return false;
    const path = root + '/' + item.file_path;
    await ide.openFile(path, { line: item.line, preview: false });
    if (!here() || !inRoot() || !ide.tabs.some(t => t.path === path && !t.error)) return false;
    ideLayout.pane = 'editor';
  }
  if (item.anchor) {
    const anchor = item.anchor;
    if (!await waitUntil(() => {
      const element = document.getElementById(anchor);
      if (!element?.closest('#app-content') || !element.getClientRects().length) return false;
      element.scrollIntoView({ block: 'center' });
      return true;
    }, here)) return false;
  }
  return here();
}

export function listenForPhoneOpens(owner: string, base: string) {
  if (!isLoopbackHost(new URL(base, location.href).hostname)) return () => {};
  const abort = new AbortController();
  const { signal } = abort;
  const active = () => !signal.aborted && !document.hidden && baseUrl() === base &&
    auth.me?.id === owner && !auth.isImpersonating && !!ws.currentId;
  const key = 'otto_phone_opened:' + encodeURIComponent(base) + ':' + owner;
  const seen = new Set<string>();
  const load = () => (lsGet(key) ?? '').split(',').filter(Boolean);
  const drain = desktopOpenQueue({
    active,
    pending: () => api.bg.get<Receipt[]>('/phone/open-on-mac?pending=true', signal, { noDedupe: true }),
    machine: async () => (await api.bg.get<PhoneMachineIdentity>('/phone/identity', signal)).machine_id,
    opened: id => seen.has(id) || load().includes(id),
    remember: id => { seen.add(id); lsSet(key, [...load(), id].slice(-256).join(',')); },
    open: async item => {
      try {
        if (await show(item, active)) return true;
      } catch { /* A closed project or declined navigation must not acknowledge the request. */ }
      if (active()) toasts.info('Couldn’t open the phone location', 'Check your workspace and send it again from your phone.');
      return false;
    },
    acknowledge: async id => { await api.bg.post('/phone/open-on-mac/' + id + '/ack', undefined, signal); },
  });
  const poll = pollWhileVisible(async () => {
    if (!active()) return;
    if (navigator.locks) {
      await navigator.locks.request(key, { ifAvailable: true }, lock => lock ? drain() : undefined);
    } else {
      await drain();
    }
  }, { ms: 10000, signal, lane: 'bg' });
  window.addEventListener('online', () => poll.now({ background: true }), { signal });
  return () => { abort.abort(); poll.stop(); };
}
