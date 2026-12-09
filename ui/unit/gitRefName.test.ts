import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { refNameProblem } from '../src/lib/gitRefName.ts';

// G-192: the shared branch / tag name check agrees with `git check-ref-format --branch`.
const NAMES = [
  'main', 'feature/login', 'fix-1.2', 'v1.0.0', 'release/2026-12', 'a.b/c_d', 'UPPER/Case', 'émoji-ok',
  'my branch', 'feature/', '/lead', 'a//b', 'a..b', 'a.', '.hidden', 'x/.dot', 'a.lock', 'x/y.lock', '-dash',
  'a~1', 'a^', 'a:b', 'a?', 'a*', 'a[b', 'a\\b', 'a@{1', 'tab\there', '',
];

test('the check accepts exactly what git accepts', () => {
  const git = spawnSync('git', ['--version']);
  if (git.status !== 0) return; // no git on this machine: the table below still runs
  for (const name of NAMES) {
    const ok = spawnSync('git', ['check-ref-format', '--branch', name]).status === 0;
    assert.equal(refNameProblem(name) === null, ok, `${JSON.stringify(name)}: git says ${ok ? 'valid' : 'invalid'}`);
  }
});

test('the clashes git reports badly, and the space fix', () => {
  assert.match(refNameProblem('Feature/x', ['feature/x'])!, /letter case/);
  assert.match(refNameProblem('feature', ['feature/login'])!, /folder of branches/);
  assert.match(refNameProblem('feature/login/v2', ['feature/login'])!, /folder of branches/);
  assert.match(refNameProblem('main', ['main'])!, /already exists/);
  assert.equal(refNameProblem('my branch'), 'Spaces aren’t allowed — try my-branch');
  assert.equal(refNameProblem('feature/new', ['feature/login', 'main']), null);
});
