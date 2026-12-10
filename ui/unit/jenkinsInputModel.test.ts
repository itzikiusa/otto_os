// Input steps (modules/ci/jenkins/input/inputModel.ts): the form's first
// values per kind, what is sent, the production gate, and the kept draft —
// a half-filled form survives leaving and returning (and a reload), and is
// gone once sent or cancelled. Passwords are never kept.
import { test, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import {
  clearDraft,
  draftKey,
  initialValues,
  loadDraft,
  payload,
  resetInputDraftCacheForTests,
  saveDraft,
  typedOk,
} from '../src/modules/ci/jenkins/input/inputModel.ts';
import type { JenkinsInputParam } from '../src/lib/api/types/jenkins.ts';

const store = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  },
});

const params: JenkinsInputParam[] = [
  { name: 'sure', kind: 'boolean', default: true },
  { name: 'farm', kind: 'choice', choices: ['eu', 'us'] },
  { name: 'note', kind: 'text', default: 'hi' },
  { name: 'regions', kind: 'multi_select', choices: ['a', 'b', 'c'], default: 'a,b' },
  { name: 'pin', kind: 'password' },
  { name: 'file', kind: 'FileParameterDefinition' },
];

beforeEach(() => {
  store.clear();
  resetInputDraftCacheForTests();
});

test('every kind starts at its default; a kind Otto cannot fill is left out', () => {
  assert.deepEqual(initialValues(params), { sure: true, farm: 'eu', note: 'hi', regions: ['a', 'b'], pin: '' });
});

test('an empty password and an unfillable kind are not sent', () => {
  const v = { ...initialValues(params), file: 'x' };
  assert.deepEqual(payload(params, v), { sure: true, farm: 'eu', note: 'hi', regions: ['a', 'b'] });
  assert.equal(payload(params, { ...v, pin: '1234' }).pin, '1234');
});

test('a production step needs the job name typed', () => {
  assert.equal(typedOk({ production: false }, '', 'shop'), true);
  assert.equal(typedOk({ production: true }, 'sho', 'shop'), false);
  assert.equal(typedOk({ production: true }, ' shop ', 'shop'), true);
});

test('a half-filled form survives leaving and returning, and a reload; never the password', () => {
  const key = draftKey('c1', 'team/app', 5, 'Deploy');
  const v = { ...initialValues(params), farm: 'us', regions: ['c'], pin: 'secret' };
  saveDraft(key, params, v);
  // Leave and return: the dialog re-opens on the same step.
  assert.deepEqual(initialValues(params, loadDraft(key)), { sure: true, farm: 'us', note: 'hi', regions: ['c'], pin: '' });
  // A reload: the in-memory copy is gone, storage still has it.
  resetInputDraftCacheForTests();
  assert.equal(loadDraft(key)?.farm, 'us');
  assert.equal(loadDraft(key)?.pin, undefined);
  assert.ok(!(store.get('otto.ci.inputDrafts.v1') ?? '').includes('secret'));
  // Another build's step is its own draft.
  assert.equal(loadDraft(draftKey('c1', 'team/app', 6, 'Deploy')), null);
});

test('sent or cancelled clears it; a stale value of another shape is dropped', () => {
  const key = draftKey('c1', 'team/app', 5, 'Deploy');
  saveDraft(key, params, { sure: 'yes' as unknown as boolean, farm: 'us' });
  assert.equal(initialValues(params, loadDraft(key)).sure, true);
  clearDraft(key);
  assert.equal(loadDraft(key), null);
  resetInputDraftCacheForTests();
  assert.equal(loadDraft(key), null);
});

test('Extended Choice fields: checkboxes as multi_select, radio buttons with or without a default', () => {
  const ecp: JenkinsInputParam[] = [
    { name: 'farm', kind: 'multi_select', choices: ['prod-eu', 'prod-us'], default: [] },
    { name: 'LANE', kind: 'radio', choices: ['blue', 'green'], default: 'green' },
    { name: 'TIER', kind: 'radio', choices: ['s', 'l'] },
  ];
  // Nothing ticked / no radio default: nothing picked, as in Jenkins' form.
  assert.deepEqual(initialValues(ecp), { farm: [], LANE: 'green', TIER: '' });
  assert.deepEqual(payload(ecp, { farm: ['prod-us'], LANE: 'blue', TIER: '' }), { farm: ['prod-us'], LANE: 'blue', TIER: '' });
  // A kept radio draft comes back.
  const key = draftKey('c1', 'acme/farm', 3, 'Farm');
  saveDraft(key, ecp, { farm: ['prod-eu'], LANE: 'blue', TIER: 'l' });
  assert.deepEqual(initialValues(ecp, loadDraft(key)), { farm: ['prod-eu'], LANE: 'blue', TIER: 'l' });
});
