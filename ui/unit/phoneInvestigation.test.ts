import { test } from 'node:test';
import assert from 'node:assert/strict';
import { investigationFromRoute, safeInvestigation } from '../src/lib/phoneInvestigation.ts';

test('Open on Mac extracts one structured location and never forwards a query as the route', () => {
  const target = investigationFromRoute('ide/editor?file=src%2Fone%20two.ts&line=42&anchor=hunk-3');
  assert.deepEqual(target, { route: 'ide/editor', file_path: 'src/one two.ts', line: 42, anchor: 'hunk-3' });
  assert.ok(target && safeInvestigation(target));
  assert.equal(investigationFromRoute('kubernetes/pods/api-1')?.route, 'kubernetes/pods/api-1');
  for (const raw of [
    'https://example.org/', 's/session/secret', 'room/private/token', 'settings/access',
    'browser?url=https://example.org', 'ide?token=private', 'ide?file=/absolute',
    'ide?file=../secret', 'ide?file=%252e%252e%2Ffoo', 'ide?file=one&file=two',
    'ide?file=one&line=0', 'ide?file=one&line=1e3', 'ide?line=7',
    'ide?file=a%0Ab', 'ide?anchor=https://example.org', 'git?file=src/test.ts',
  ]) assert.equal(investigationFromRoute(raw), null, raw);
});

test('Open on Mac validates the received fields independently of the phone parser', () => {
  assert.equal(safeInvestigation({ route: 'ide', file_path: 'src/index.ts', line: 2, anchor: 'result-3' }), true);
  for (const route of ['ide?file=other', 'ide//edit', 'browser/../x', 'ide/./editor', 'ide/#anchor']) {
    assert.equal(safeInvestigation({ route }), false, route);
  }
  for (const file_path of ['C:\\file', '/etc/hosts', 'src/../file', '//host/share', 'src/./foo']) {
    assert.equal(safeInvestigation({ route: 'ide', file_path }), false, file_path);
  }
  assert.equal(safeInvestigation({ route: 'ide', file_path: 'a', line: 2.5 }), false);
  assert.equal(safeInvestigation({ route: 'ide', anchor: 'a&token=secret' }), false);
});
