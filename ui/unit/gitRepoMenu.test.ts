import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

// A repository's menu (modules/git/repoMenu.ts) is one menu for the landing's
// row and the repository's tab, and removing works from either.

const repo = (over: Record<string, unknown> = {}) => ({
  id: 'r1', name: 'otto', path: '/src/otto', workspace_id: 'w1',
  remote_url: 'git@github.com:o/otto.git', provider: 'github', forge: 'github', git_account_id: 'a1', ...over,
});
const ACCOUNTS = [
  { id: 'a1', provider: 'github', label: 'Work' },
  { id: 'a2', provider: 'github', label: 'Personal' },
  { id: 'b1', provider: 'bitbucket', label: 'Other host' },
];

function fixture(opts: { confirm?: boolean; route?: string[]; delError?: Error } = {}) {
  const log: string[] = [];
  const accounts: ReturnType<typeof deferred<unknown[]>>[] = [];
  const router = {
    parts: opts.route ?? ['git'],
    replace(path: string) { log.push(`route ${path}`); this.parts = path.split('/'); },
  };
  const ctxMenu = { open: false, seq: 0 };
  const window = new EventTarget();
  let question = '';
  const m = loadSource(new URL('../src/modules/git/repoMenu.ts', import.meta.url), {
    '../../lib/api/client': {
      api: {
        get: () => { const d = deferred<unknown[]>(); accounts.push(d); return d.promise; },
        patch: async (u: string, body: { git_account_id: string | null }) => { log.push(`PATCH ${u} ${body.git_account_id}`); return repo(body); },
        del: async (u: string) => { log.push(`DELETE ${u}`); if (opts.delError) throw opts.delError; },
      },
    },
    '../../lib/confirm.svelte': { confirmer: { ask: async (text: string) => { question = text; return opts.confirm ?? true; } } },
    '../../lib/contextmenu.svelte': { ctxMenu },
    '../../lib/clipboard': { copyWithToast: async (text: string) => { log.push(`copy ${text}`); return true; } },
    '../../lib/router.svelte': { router },
    '../../lib/stores/git.svelte': { git: { closeRepoTab: (id: string) => log.push(`close ${id}`), loadAllRepos: async () => { log.push('reload'); } } },
    '../../lib/toast.svelte': { toasts: { success: (t: string) => log.push(t), info: (t: string) => log.push(t) } },
    '../../lib/toastError': { toastError: (t: string) => log.push(t) },
    './graph-cache': { graphCache: { drop: (id: string) => log.push(`drop ${id}`) } },
  }, { window });
  return { m, log, accounts, ctxMenu, question: () => question, switchUser: () => window.dispatchEvent(new Event('otto:auth-changed')) };
}

type Item = { label?: string; separator?: boolean; disabled?: boolean; checked?: boolean; danger?: boolean; children?: Item[]; action?: () => void };
const labels = (items: Item[]) => Array.from(items, (i) => (i.separator ? '---' : i.label));
const none = { open() {}, setAccount() {}, remove() {} };

test('a linked GitHub repository: the whole menu, in order', () => {
  const items = fixture().m.repoMenuItems(repo(), ACCOUNTS, none);
  assert.deepEqual(labels(items), ['Open', 'Open pull requests', 'Hosting account', 'Copy path', '---', 'Remove from Otto…']);
  assert.equal(items.at(-1).danger, true);
  assert.deepEqual(Array.from(items[2].children as Item[], (c) => [c.label, c.checked]), [['No account', false], ['Work', true], ['Personal', false]]);
});

test('unlinked, still loading, and local-only repositories', () => {
  const { m } = fixture();
  const unlinked = m.repoMenuItems(repo({ git_account_id: null }), null, none);
  assert.equal(unlinked[2].label, 'Link a GitHub account');
  assert.deepEqual(labels(unlinked[2].children), ['No account', 'Loading accounts…']);
  const local = m.repoMenuItems(repo({ provider: null, forge: null, remote_url: null, git_account_id: null }), ACCOUNTS, none);
  assert.deepEqual(labels(local), ['Open', 'Open pull requests', 'Copy path', '---', 'Remove from Otto…']);
  assert.equal(local[1].disabled, true, 'no forge: no pull requests to open');
});

test('each row calls its handler', () => {
  const { m, log } = fixture();
  const calls: unknown[][] = [];
  const r = repo();
  const items = m.repoMenuItems(r, ACCOUNTS, {
    open: (...a: unknown[]) => calls.push(['open', ...a]),
    setAccount: (x: { id: string }, id: string | null) => calls.push(['account', x.id, id]),
    remove: (x: { id: string }) => calls.push(['remove', x.id]),
  });
  items[0].action();
  items[1].action();
  items[2].children[0].action();
  items[2].children[2].action();
  items[3].action();
  items[5].action();
  assert.deepEqual(calls, [['open', 'r1'], ['open', 'r1', 'prs'], ['account', 'r1', null], ['account', 'r1', 'a2'], ['remove', 'r1']]);
  assert.deepEqual(log, ['copy /src/otto']);
});

test('removing asks, unregisters, closes the tab and re-reads the list', async () => {
  const f = fixture();
  await f.m.removeRepo(repo());
  assert.equal(f.question(), 'Remove “otto” from Otto? Its tab closes and its saved review findings are deleted. The folder and its git history on disk are not touched, so you can add it again later.');
  assert.deepEqual(f.log, ['DELETE /repos/r1', 'close r1', 'drop r1', 'reload', 'Repository removed']);
});

test('removing the repository a deep link names leaves that link, not "Repository not found"', async () => {
  const f = fixture({ route: ['git', 'r1', 'prs'] });
  await f.m.removeRepo(repo());
  assert.deepEqual(f.log, ['DELETE /repos/r1', 'route git', 'close r1', 'drop r1', 'reload', 'Repository removed']);
  const other = fixture({ route: ['git', 'r2'] });
  await other.m.removeRepo(repo());
  assert.ok(!other.log.includes('route git'), 'another repository’s link stays');
});

test('a canceled or refused removal keeps the tab', async () => {
  const canceled = fixture({ confirm: false });
  await canceled.m.removeRepo(repo());
  assert.deepEqual(canceled.log, []);
  const refused = fixture({ delError: new Error('403') });
  await refused.m.removeRepo(repo());
  assert.deepEqual(refused.log, ['DELETE /repos/r1', 'Couldn’t remove the repository']);
});

test('the menu opens before the accounts load, then fills in — unless it was closed or replaced', async () => {
  const f = fixture();
  const shown: Item[][] = [];
  const show = (items: Item[]) => { shown.push(items); f.ctxMenu.open = true; f.ctxMenu.seq++; };
  f.m.openRepoMenu(repo(), () => {}, show);
  assert.deepEqual(labels(shown[0][2].children!), ['No account', 'Loading accounts…']);
  f.accounts[0].resolve(ACCOUNTS);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(labels(shown[1][2].children!), ['No account', 'Work', 'Personal']);

  // The next menu starts from the known accounts; an unchanged list redraws nothing.
  f.m.openRepoMenu(repo(), () => {}, show);
  assert.deepEqual(labels(shown[2][2].children!), ['No account', 'Work', 'Personal']);
  f.accounts[1].resolve(ACCOUNTS);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(shown.length, 3);

  // Another menu opened meanwhile: a late answer must not take its place.
  f.m.openRepoMenu(repo(), () => {}, show);
  f.ctxMenu.seq++;
  f.accounts[2].resolve(ACCOUNTS.slice(0, 1));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(shown.length, 4);
});

test('a user switch forgets the accounts, and an answer from before it is ignored', async () => {
  const f = fixture();
  const shown: Item[][] = [];
  const show = (items: Item[]) => { shown.push(items); f.ctxMenu.open = true; f.ctxMenu.seq++; };
  const open = () => { f.m.openRepoMenu(repo(), () => {}, show); return labels(shown.at(-1)![2].children!); };
  const settle = () => new Promise((r) => setTimeout(r, 0));
  const theirs = [{ id: 'z9', provider: 'github', label: 'New user' }];
  open();
  f.accounts[0].resolve(ACCOUNTS);
  await settle();
  assert.deepEqual(open(), ['No account', 'Work', 'Personal']);

  // The second menu's read is still in flight when the user changes.
  f.switchUser();
  assert.deepEqual(open(), ['No account', 'Loading accounts…'], 'no label of the previous user');
  assert.equal(f.accounts.length, 3, 'the new user gets their own read');
  f.accounts[1].resolve(ACCOUNTS);
  await settle();
  assert.deepEqual(open(), ['No account', 'Loading accounts…'], 'the late answer is not stored');
  assert.equal(f.accounts.length, 3, 'nor does it drop the read in flight');
  f.accounts[2].resolve(theirs);
  await settle();
  assert.deepEqual(open(), ['No account', 'New user']);
});

/** GitTabs' real `tabMenu` before the repoMenu chunk has loaded. */
function tabMenuFixture() {
  const chunk = deferred<unknown>();
  const shown: Item[][] = [];
  const ctxMenu = { open: false, seq: 0, show(_e: unknown, items: Item[]) { shown.push(items); this.open = true; this.seq++; } };
  const c = componentFunctions(new URL('../src/modules/git/GitTabs.svelte', import.meta.url), ['tabMenu'], {
    git: { openRepoIds: ['r1'], lastClosedRepoTab: null },
    byId: new Map([['r1', repo()]]),
    buildRepoTabMenu: () => [{ label: 'Close tab' }],
    repoMenu: null,
    loadRepoMenu: () => chunk.promise,
    ctxMenu,
    onopen() {},
    getComputedStyle: () => ({ direction: 'ltr' }),
  });
  c.tabMenu({ currentTarget: {} }, 'r1');
  return { chunk, shown, ctxMenu };
}

test('the tab menu says when the repository actions can’t load', async () => {
  const f = tabMenuFixture();
  assert.deepEqual(labels(f.shown[0]), ['Close tab']);
  f.chunk.reject(new Error('chunk gone'));
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(labels(f.shown.at(-1)!), ['Close tab', '---', 'Couldn’t load repository actions']);
  assert.equal(f.shown.at(-1)!.at(-1)!.disabled, true);

  const closed = tabMenuFixture();
  closed.ctxMenu.open = false;
  closed.chunk.reject(new Error('chunk gone'));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(closed.shown.length, 1, 'a closed menu is not reopened');
});

test('the tab menu gains the repository actions once they load', async () => {
  const f = tabMenuFixture();
  f.chunk.resolve({ openRepoMenu: (_r: unknown, _open: unknown, show: (items: Item[]) => void) => show([{ label: 'Remove from Otto…' }]) });
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(labels(f.shown.at(-1)!), ['Close tab', '---', 'Remove from Otto…']);
});
