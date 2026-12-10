// The CI page's provider registry (modules/ci/providers.ts) and the route
// rename that keeps 0.7.1-rc.1's `#/jenkins` links landing on it
// (lib/routeKeys.ts renamedRoute, applied by the router's read()).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ciProviders, pickEntry, type CiEntry } from '../src/modules/ci/providers.ts';
import { knownHash, renamedRoute } from '../src/lib/routeKeys.ts';

test('three providers, Jenkins, Argo CD and GitHub Actions, each with its own lazy dialog and console', () => {
  assert.deepEqual(ciProviders.map((p) => [p.id, p.label, p.icon]), [['jenkins', 'Jenkins', 'pipeline'], ['argocd', 'Argo CD', 'helm'], ['github', 'GitHub Actions', 'play']]);
  for (const p of ciProviders) {
    assert.equal(typeof p.list, 'function');
    assert.equal(typeof p.dialog, 'function');
    assert.equal(typeof p.console, 'function');
  }
});

test('the selected connection is the remembered one while it exists, else the first', () => {
  const [jenkins] = ciProviders;
  const e = (id: string): CiEntry => ({ provider: jenkins, connection: { id, name: id, environment: 'dev' } });
  const list = [e('a'), e('b')];
  assert.equal(pickEntry(list, 'b')?.connection.id, 'b');
  assert.equal(pickEntry(list, 'gone')?.connection.id, 'a');
  assert.equal(pickEntry(list, null)?.connection.id, 'a');
  assert.equal(pickEntry([], 'a'), null);
});

test('#/jenkins and its deep links become #/ci; other routes are left alone', () => {
  assert.equal(renamedRoute('jenkins'), 'ci');
  assert.equal(renamedRoute('jenkins/x/y'), 'ci/x/y');
  assert.equal(renamedRoute('jenkins?b=1'), 'ci?b=1');
  for (const raw of ['', 'ci', 'jenkinsfoo', 'ide/jenkins', 'constructor', 'git/jenkins']) assert.equal(renamedRoute(raw), null, raw);
  // A saved last route / resume point of rc.1 is still a route the app answers.
  assert.ok(knownHash('#/jenkins'));
  assert.ok(knownHash('#/ci'));
});
