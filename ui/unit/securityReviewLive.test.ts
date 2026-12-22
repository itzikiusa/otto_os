// Security Review targets changed in another window: the open set-up reads them
// again with no loading state, keeps picks and typed text, and says so when the
// saved one moved on; the IDE's reviews line stays while it is read.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const sr = loadSource(new URL('../src/modules/factory/flows/securityReview.ts', import.meta.url), { '../../../lib/plural': plural, '../../../lib/storage': { lsGet: () => null, lsSet() {} } }, { structuredClone });
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

const account = (over: Record<string, unknown> = {}) => ({ id: 'p1', target_id: 't1', name: 'alice', role: 'primary', kind: 'static', login: null, inject: { as: 'bearer', name: '' }, has_secret: true, username_hint: null, last_login: null, ...over });
const target = (over: Record<string, unknown> = {}) => ({
  id: 't1', name: 'gateway', base_url: 'https://gw.example.test', repo_path: '/r', environment: 'staging', allowed_methods: ['GET'], unsafe_methods_ok: false,
  path_excludes: [], expected: [], rate_rps: 3, request_budget: 10, confirmation: null, profiles: [account()], ...over,
});

function setup(over: Record<string, unknown> = {}) {
  const c = componentFunctions(new URL('../src/modules/factory/flows/SecurityReviewSetup.svelte', import.meta.url), ['load', 'follow', 'apply', 'act', 'showSaved'], {
    ...sr, workspaceId: 'w1', targets: [target()], cfg: { targets: [{ target_id: 't1', primary: 'p1', secondary: null }] }, loading: false, busy: false, error: '', failure: null,
    targetForm: null, profileForm: null, formNote: null, profileNote: null, gone: '', confirming: null, loadReqId: 0, followSeq: 0, owed: false, actions: 0, loadErrorText: String,
    listSecurityTargets: async () => [target({ name: 'gateway 2' })], ...over,
  });
  return c;
}

test('a change elsewhere shows with no loading state and keeps the picks', async () => {
  const c = setup();
  const pending = c.follow();
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.targets[0].name, 'gateway 2');
  assert.equal(c.cfg.targets.length, 1);
  c.listSecurityTargets = async () => { throw new Error('offline'); };
  await c.follow();
  assert.equal(c.targets[0].name, 'gateway 2');
  assert.equal(c.error, '');
});

test('a picked target deleted elsewhere leaves the set-up, and is named', async () => {
  const c = setup({ listSecurityTargets: async () => [], profileForm: { targetId: 't1', draft: sr.profileDraft(account()) } });
  await c.follow();
  assert.equal(c.cfg.targets.length, 0);
  assert.equal(c.gone, 'gateway');
  assert.equal(c.profileForm, null, 'an account of a target that is gone cannot be saved');
});

test('an untouched form takes the saved version; typed text stays with a note', async () => {
  const untouched = setup({ targetForm: sr.targetDraft(target()) });
  await untouched.follow();
  assert.equal(untouched.targetForm.name, 'gateway 2');
  assert.equal(untouched.formNote, null);

  const typed = setup({ targetForm: { ...sr.targetDraft(target()), repo_path: '/mine' } });
  await typed.follow();
  assert.deepEqual([typed.targetForm.name, typed.targetForm.repo_path, typed.formNote], ['gateway', '/mine', 'changed']);
  await typed.follow();
  assert.equal(typed.formNote, 'changed', 'and it stays until the person decides');
  typed.showSaved();
  assert.deepEqual([typed.targetForm.name, typed.targetForm.repo_path, typed.formNote], ['gateway 2', '/r', null]);
});

test('a login test elsewhere does not touch the open form', async () => {
  const c = setup({
    profileForm: { targetId: 't1', draft: { ...sr.profileDraft(account()), value: 'typed' } },
    listSecurityTargets: async () => [target({ profiles: [account({ last_login: { at: 't', ok: true } })] })],
  });
  await c.follow();
  assert.equal(c.profileForm.draft.value, 'typed');
  assert.equal(c.profileNote, null);
});

test('a form whose object was deleted makes it again; an account asks for its secret', async () => {
  const c = setup({ targetForm: { ...sr.targetDraft(target()), name: 'mine' }, listSecurityTargets: async () => [] });
  await c.follow();
  assert.deepEqual([c.targetForm.id, c.targetForm.name, c.formNote], [null, 'mine', 'deleted']);

  const p = setup({ profileForm: { targetId: 't1', draft: sr.profileDraft(account()) }, listSecurityTargets: async () => [target({ profiles: [] })] });
  await p.follow();
  assert.deepEqual(plain([p.profileForm.draft.id, p.profileForm.draft.has_secret, p.profileNote]), [null, false, 'deleted']);
});

test('with both forms open each follows its own object', async () => {
  const other = target({ id: 't2', name: 'shop', profiles: [account({ id: 'p2', target_id: 't2', name: 'bob' })] });
  const c = setup({
    targets: [target(), other], targetForm: { ...sr.targetDraft(target()), name: 'mine' }, profileForm: { targetId: 't2', draft: sr.profileDraft(other.profiles[0]) },
    listSecurityTargets: async () => [other],
  });
  await c.follow();
  await c.follow();
  assert.equal(c.formNote, 'deleted');
  assert.deepEqual(plain([c.profileForm.draft.id, c.profileForm.draft.has_secret, c.profileNote]), ['p2', true, null], 'the account still exists');
  c.listSecurityTargets = async () => [{ ...other, profiles: [{ ...other.profiles[0], name: 'bobby' }] }];
  await c.follow();
  assert.equal(c.profileForm.draft.name, 'bobby');
  assert.equal(c.formNote, 'deleted');
});

test('addresses under review are dropped when the host moved, and kept otherwise', async () => {
  const open = () => ({ target: target(), res: { addresses: ['203.0.113.7'] }, typed: 'gw' });
  const same = setup({ confirming: open() });
  await same.follow();
  assert.equal(same.confirming.typed, 'gw');
  const moved = setup({ confirming: open(), listSecurityTargets: async () => [target({ base_url: 'https://other.example.test' })] });
  await moved.follow();
  assert.equal(moved.confirming, null);
});

test('under an action it waits, and a read begun before one is made again', async () => {
  let reads = 0;
  const c = setup({ listSecurityTargets: async () => { reads++; return [target({ name: 'fresh' })]; } });
  const save = deferred<void>();
  const acting = c.act('x', 'Couldn’t', () => save.promise);
  await c.follow();
  assert.equal(reads, 0);
  save.resolve();
  await acting;
  await new Promise((r) => setImmediate(r));
  assert.equal(reads, 1);
  assert.equal(c.targets[0].name, 'fresh');

  const slow = deferred<unknown[]>();
  c.listSecurityTargets = () => { c.listSecurityTargets = async () => [target({ name: 'after' })]; return slow.promise; };
  const early = c.follow();
  await c.act('x', 'Couldn’t', async () => {});
  slow.resolve([target({ name: 'before' })]);
  await early;
  assert.equal(c.targets[0].name, 'after');
});

test('the reviews line keeps what it shows while it reads, and when a read fails', async () => {
  const c = componentFunctions(new URL('../src/modules/ide/security/SecurityReviewsLine.svelte', import.meta.url), ['reread'], {
    workspaceId: 'w1', history: { targets: [], runs: [] }, error: null, rereads: 0, limit: 100,
    listSecurityTargets: async () => [target()], listFlowRuns: async () => ({ runs: [{ id: 'r' }] }),
  });
  const pending = c.reread();
  assert.ok(c.history);
  await pending;
  assert.equal(c.history.runs.length, 1);
  c.listFlowRuns = async () => { throw new Error('offline'); };
  await c.reread();
  assert.equal(c.history.runs.length, 1);
  assert.equal(c.error, null);
});
