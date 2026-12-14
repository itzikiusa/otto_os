// I6-UI: the three suggestion kinds stay separate and every unknown is said.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { suggestionModel } from '../src/modules/ide/security/suggestionModel.ts';
import type { SecurityFinding } from '../src/lib/api/types';

const base: SecurityFinding = {
  fingerprint: 'a'.repeat(64), engine: 'sarif', check: 'sast', severity: 'medium', root: '/r', path: 'src/a.ts', line: 3,
  rule: 'r1', title: 't', description: 'd', fix: '',
};

test('recorded guidance keeps the producer words and source; nothing else is invented', () => {
  const m = suggestionModel({ ...base, fix: 'Use a parameterized query.', sarif_source: { name: 'ExampleLint' } });
  assert.deepEqual(m.guidance, { source: 'ExampleLint', text: 'Use a parameterized query.', generic: false });
  assert.equal(m.upgrade, null);
  assert.equal(m.location, 'src/a.ts:3');
  assert.ok(m.unknowns.includes('Reachability was not assessed.'));
  assert.ok(m.unknowns.includes('No change has been proposed yet: no branch, diff or author.'));
  assert.ok(m.unknowns.includes('No test evidence is recorded.'));
});

test('an explicit upgrade is separate from guidance and says what was not checked', () => {
  const m = suggestionModel({ ...base, check: 'vulnerability', package_name: 'left-pad', installed_version: '1.0.0', fixed_version: '1.3.0',
    fix: 'Upgrade left-pad.', reachability: { state: 'dependency_only', steps: [], truncated: false } });
  assert.deepEqual(m.upgrade, { pkg: 'left-pad', from: '1.0.0', to: '1.3.0' });
  assert.equal(m.guidance?.text, 'Upgrade left-pad.');
  assert.ok(m.unknowns.includes('Whether 1.3.0 works with this project was not checked.'));
  assert.ok(m.unknowns.includes('No call path from the application was reported.'));
});

test('missing or malformed versions are unknown, never guessed', () => {
  const noFrom = suggestionModel({ ...base, check: 'vulnerability', package_name: 'x', fixed_version: '2.0.0' });
  assert.equal(noFrom.upgrade?.from, null);
  assert.ok(noFrom.unknowns.includes('The installed version is not recorded.'));
  assert.equal(suggestionModel({ ...base, check: 'vulnerability', package_name: 'x', fixed_version: 'see advisory <link>' }).upgrade, null);
  assert.equal(suggestionModel({ ...base, check: 'sast', package_name: 'x', fixed_version: '2.0.0' }).upgrade, null);
});

test('no fix at all, partial paths and low confidence are stated', () => {
  const m = suggestionModel({ ...base, relevance: 'low_confidence', reachability: { state: 'flow_reported', steps: [], truncated: true } });
  assert.equal(m.guidance, null);
  assert.deepEqual(m.unknowns.slice(0, 3), ['The report records no fix.', 'Only part of the path was reported.', 'The report marks this low confidence.']);
});

test('generic rule guidance is flagged and DAST locations are URLs without a line', () => {
  const g = suggestionModel({ ...base, engine: 'gosec', fix: 'Review the Go AST security finding and replace the unsafe construct with a hardened alternative.' });
  assert.equal(g.guidance?.generic, true);
  assert.ok(g.unknowns.includes('The recorded guidance is generic for this rule.'));
  const d = suggestionModel({ ...base, check: 'dast', path: 'https://app.example.invalid/login', line: 9 });
  assert.equal(d.location, 'https://app.example.invalid/login');
  assert.ok(!d.unknowns.includes('Reachability was not assessed.'));
});
