import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as model from '../src/lib/reportBacklink.ts';

const story = { id: 'story-7', workspace_id: 'workspace', source_kind: 'jira', account_id: 'desk', source_key: 'TASK-2' };
const build = { controller: 'controller', job: 'a/job', number: 7 };

function fixture() {
  const ws = { currentId: 'workspace' };
  const location = { hash: '#/ide/security' };
  const calls: string[] = [];
  let refresh = () => {};
  const router = {
    parts: ['ide', 'security'], get module() { return this.parts[0]; },
    allowed: true,
    async goChecked(path: string) {
      calls.push('go ' + path);
      if (this.allowed) location.hash = '#/' + path;
      return this.allowed;
    },
    backTo(path: string) { calls.push('back ' + path); },
  };
  const data = {
    stories: Promise.resolve([story]),
    ctrl: { id: build.controller, workspace_id: ws.currentId },
    number: build.number,
    selected: null as typeof build | null,
  };
  const jenkinsOpen = {
    pending: null as typeof build | null,
    select(req: typeof build) { calls.push('select'); this.pending = req; },
    take() { this.pending = null; },
  };
  const { reportBacklink: link } = loadSource(new URL('../src/lib/reportBacklinkStore.svelte.ts', import.meta.url), {
    './reportBacklink': model, './router.svelte': { router }, './stores/workspace.svelte': { ws },
    './api/client': { api: { get: () => data.stories } },
    './stores/auth.svelte': { auth: { me: { id: 'user' }, can: () => true } },
    './stores/git.svelte': { git: {} }, './prSelection': {}, './lightMode.svelte': { lightMode: { active: false } },
    './api/jenkins': { jenkinsApi: {
      getController: () => data.ctrl,
      verifyBuild(id: string, job: string, number: number) {
        calls.push(`verify ${id} ${job} ${number}`);
        return { detail: { number: data.number } };
      },
    } },
    './jenkins/jenkinsOpen.svelte': { jenkinsOpen }, './taskTargets.svelte': { taskTargets: { ci: () => data.selected } },
    './lastSelection': { rememberSelection: () => calls.push('remember') }, './win': { winKey: (k: string) => k },
  }, {
    window: { location, dispatchEvent: () => calls.push('switch') }, CustomEvent,
    $effect: Object.assign((fn: () => void) => { refresh = fn; }, {
      root: (setup: () => (() => void) | undefined) => {
        const cleanup = setup();
        return () => { cleanup?.(); refresh = () => {}; };
      },
    }),
  });
  function arrive(path: string) {
    router.parts = path.split('/');
    refresh();
  }
  const bookmark = () => { calls.push('bookmark'); };
  return { ws, link, data, router, calls, arrive, bookmark, jenkinsOpen };
}

test('Jira requires one import by workspace, account and exact key without unrelated tabs or bookmarks', async () => {
  const { data, calls, link, bookmark, arrive } = fixture();
  const other = { ...story, id: 'other' };
  const distractors = [{ ...other, workspace_id: 'different' }, { ...other, account_id: 'different' },
    { ...other, source_kind: 'draft' }, { ...other, source_key: 'TASK-20' }];
  for (const rows of [distractors, [story, other], [{ ...story, id: 'learnings' }], [{ ...story, id: 'invalid/id' }]]) {
    data.stories = Promise.resolve(rows);
    assert.equal(await link.openIssue('desk', 'TASK-2', bookmark), false);
  }
  assert.deepEqual(calls, []);
  data.stories = Promise.resolve([...distractors, story]);
  assert.equal(await link.openIssue('desk', 'TASK-2', bookmark), true);
  assert.deepEqual(calls, ['bookmark', 'go product/story-7']);
  arrive('product/story-7');
  assert.equal(link.visible, true);
  link.back();
  assert.equal(calls.at(-1), 'back ide/security');
  arrive('ide/security');
  arrive('product/story-7');
  assert.equal(link.visible, false);
});

test('a workspace change, closed modal or superseding lookup cancels an outstanding issue open', async () => {
  for (const action of ['change', 'close', 'supersede']) {
    const { data, calls, link, bookmark, ws } = fixture();
    const pending = deferred<typeof story[]>();
    data.stories = pending.promise;
    const open = link.openIssue('desk', 'TASK-2', action === 'close' ? () => false : bookmark);
    if (action === 'change') ws.currentId = 'other';
    if (action === 'supersede') await link.openBuild('controller', 'job', 0, bookmark);
    pending.resolve([story]);
    assert.equal(await open, false);
    assert.deepEqual(calls, []);
  }
});

test('CI checks the controller, build and leave guard before changing any selection', async () => {
  const { data, calls, link, bookmark, router, jenkinsOpen } = fixture();
  const open = () => link.openBuild('controller', 'a/job', 7, bookmark);
  data.ctrl.workspace_id = 'other';
  assert.equal(await open(), false);
  assert.deepEqual(calls, []);
  data.ctrl.workspace_id = 'workspace';
  data.number = 8;
  assert.equal(await open(), false);
  assert.deepEqual(calls, ['verify controller a/job 7']);
  data.number = 7;
  router.allowed = false;
  assert.equal(await open(), false);
  assert.deepEqual(calls.slice(1), ['verify controller a/job 7', 'bookmark', 'go ci']);
  assert.equal(jenkinsOpen.pending, null);
});

test('CI opens only the requested number, consumes Back once and protects later pending selections', async () => {
  const { data, calls, link, bookmark, jenkinsOpen, arrive } = fixture();
  assert.equal(await link.openBuild('controller', 'a/job', 7, bookmark), true);
  assert.deepEqual(calls, ['verify controller a/job 7', 'bookmark', 'go ci', 'remember', 'select', 'switch']);
  assert.deepEqual({ ...jenkinsOpen.pending }, build);
  arrive('ci');
  assert.equal(link.visible, false);
  jenkinsOpen.take();
  data.selected = build;
  arrive('ci');
  assert.equal(link.visible, true);
  const replacement = { ...build, number: 8 };
  jenkinsOpen.select(replacement);
  data.selected = replacement;
  arrive('ci');
  assert.equal(jenkinsOpen.pending, replacement);
  data.selected = build;
  arrive('ci');
  assert.equal(link.visible, false);
});

test('browser Back during lazy CI mount clears its unconsumed request before Forward', async () => {
  const { link, bookmark, jenkinsOpen, arrive, data } = fixture();
  assert.equal(await link.openBuild('controller', 'a/job', 7, bookmark), true);
  arrive('ci');
  arrive('ide/security');
  assert.equal(jenkinsOpen.pending, null);
  data.selected = build;
  arrive('ci');
  assert.equal(link.visible, false);
});
