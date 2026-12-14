import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { parse } from 'svelte/compiler';
import { componentFunctions } from './componentFunctions.ts';

// SEC3-216 (gap G2): a failed or canceled saved report must not read like a clean
// scan. Runs the component's own incompleteScope() without a DOM and checks the
// template wires it into the scope line, the severity row and the repo chips.

const component = new URL('../src/modules/ide/security/SecurityScanStatus.svelte', import.meta.url);
const { incompleteScope } = componentFunctions(component, ['incompleteScope'], {});

const repo = (name: string, count: number) => ({ path: '/work/' + name, name, count });
const twoRepos = { explicit: true, scannedCount: 2, repos: [repo('api', 0), repo('lib', 0)] };

test('failed report: no "Scanned all" headline, 0 of N finished, repos without results named, counts not established', () => {
  const out = incompleteScope('failed', twoRepos, null, 0);
  assert.equal(out.headline, 'Failed scan · 0 of 2 repos finished');
  assert.doesNotMatch(out.headline, /Scanned/);
  assert.equal(out.missing, 'No saved results: api, lib');
  assert.equal(out.counts, 'Severity counts not established: the scan failed before the report was complete.');
  // A single-repo failed report names the repo instead of "0 of 1".
  const single = incompleteScope('failed', { explicit: true, scannedCount: 1, repos: [repo('svc', 0)] }, undefined, 0);
  assert.equal(single.headline, 'Failed scan · svc didn’t finish');
  assert.equal(single.missing, '');
  // Recorded progress is honoured (and clamped); saved partial findings are disclosed.
  const partial = incompleteScope('failed', { explicit: true, scannedCount: 2, repos: [repo('api', 3), repo('lib', 0)] },
    { roots_completed: 1, roots_total: 2 }, 3);
  assert.equal(partial.headline, 'Failed scan · 1 of 2 repos finished');
  assert.equal(partial.missing, 'No saved results: lib');
  assert.match(partial.counts, /not established.*3 findings were saved before it stopped\.$/);
  assert.equal(incompleteScope('failed', twoRepos, { roots_completed: 9, roots_total: 9 }, 0).headline,
    'Failed scan · 2 of 2 repos finished');
  // Unrecorded scope still says the scan failed.
  assert.equal(incompleteScope('failed', { explicit: false, scannedCount: 2, repos: [] }, null, 0).headline,
    'Failed scan · Repository scope unrecorded');
  assert.equal(incompleteScope('failed', null, null, 0).headline, 'Failed scan · Repository scope unrecorded');
});

test('canceled report: US spelling, incomplete scope line and counts not established', () => {
  const out = incompleteScope('cancelled', twoRepos, { roots_completed: 0, roots_total: 2 }, 1);
  assert.equal(out.headline, 'Canceled scan · 0 of 2 repos finished');
  assert.equal(out.missing, 'No saved results: api, lib');
  assert.equal(out.counts,
    'Severity counts not established: the scan was canceled before the report was complete. 1 finding was saved before it stopped.');
  const many = incompleteScope('cancelled', { explicit: true, scannedCount: 4, repos: ['a', 'b', 'c', 'd'].map((n) => repo(n, 0)) }, null, 0);
  assert.equal(many.missing, 'No saved results: a, b, +2 more');
});

test('completed report with one failed root (failed engine note) and a clean completed report stay unchanged', () => {
  // Status completed: the helper opts out, so the view-model headline and real counts render as before.
  assert.equal(incompleteScope('completed', { explicit: true, scannedCount: 2, repos: [repo('api', 2), repo('lib', 0)] }, null, 2), null);
  assert.equal(incompleteScope('completed', twoRepos, null, 0), null);
  // Live scans keep their live progress card; this gap is about saved reports.
  assert.equal(incompleteScope('running', twoRepos, null, 0), null);
  assert.equal(incompleteScope('queued', twoRepos, null, 0), null);
});

test('template: the incomplete state replaces the severity buttons, the scope headline and zero repo counts', () => {
  const source = readFileSync(component, 'utf8');
  const ast = parse(source, { modern: true }) as any;
  // The severity filter group sits in the {:else} of {#if incomplete}, never beside the not-established note.
  let guarded = false;
  const walk = (n: any): void => {
    if (!n || typeof n !== 'object') return;
    if (Array.isArray(n)) return n.forEach(walk);
    if (n.type === 'IfBlock' && n.test?.type === 'Identifier' && n.test.name === 'incomplete') {
      const text = JSON.stringify(n.consequent);
      const alt = JSON.stringify(n.alternate);
      if (text.includes('security-counts-unestablished') && alt.includes('Filter by severity') && !text.includes('Filter by severity')) guarded = true;
    }
    for (const key of ['fragment', 'consequent', 'alternate', 'nodes', 'body']) walk(n[key]);
  };
  walk(ast.fragment);
  assert.ok(guarded, 'severity buttons render only when the report is not incomplete');
  assert.match(source, /<strong>\{incomplete\?\.headline \?\? scopeLabel\}<\/strong>/);
  assert.match(source, /incomplete && !repo\.count \? 'no saved results' : repo\.count/);
});
