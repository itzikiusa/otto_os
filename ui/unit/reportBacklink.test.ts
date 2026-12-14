import { test } from 'node:test';
import assert from 'node:assert/strict';
import { isReportBacklinkRoute, matchesReportBacklink, stepReportBacklink } from '../src/lib/reportBacklink.ts';

const target = { repoId: 'local-fixture', number: 8 };

test('the consumed PR deep link survives only in its own foreground tab', () => {
  assert.equal(stepReportBacklink(['git'], target, true, target), 'keep');
  assert.equal(stepReportBacklink(['git'], target, false, target), 'clear');
  assert.equal(stepReportBacklink(['git'], target, true, null), 'clear');
  assert.equal(stepReportBacklink(['git'], target, true, { ...target, number: 9 }), 'clear');
  assert.equal(stepReportBacklink(['git'], target, true, { ...target, repoId: 'elsewhere' }), 'clear');
  assert.equal(stepReportBacklink(['home'], target, true, target), 'clear');
});

test('matchesReportBacklink matches exact repo and PR number including query suffix', () => {
  assert.equal(matchesReportBacklink(target, 'local-fixture', '8'), true);
  assert.equal(matchesReportBacklink(target, 'local-fixture', '8?tab=files'), true);
  assert.equal(matchesReportBacklink(target, 'local-fixture', '9'), false);
  assert.equal(matchesReportBacklink(target, 'other-repo', '8'), false);
  assert.equal(matchesReportBacklink(null, 'local-fixture', '8'), false);
});

test('stepReportBacklink keeps while leaving ide/security, marks entered on PR, and clears on any departure', () => {
  assert.equal(isReportBacklinkRoute(['git', 'local-fixture', 'pr', '8'], target), true);
  assert.equal(isReportBacklinkRoute(['git', 'local-fixture', 'pr', '8?tab=diff'], target), true);

  // Before navigation commits from #/ide/security -> keep
  assert.equal(stepReportBacklink(['ide', 'security'], target, false), 'keep');
  // Arriving on target PR -> entered
  assert.equal(stepReportBacklink(['git', 'local-fixture', 'pr', '8'], target, false), 'entered');
  assert.equal(stepReportBacklink(['git', 'local-fixture', 'pr', '8?tab=files'], target, true), 'entered');

  // Leaving target PR via Browser Back (#/ide/security) after entering -> clear
  assert.equal(stepReportBacklink(['ide', 'security'], target, true), 'clear');
  // Leaving target PR for IDE (project switch), Home, or another PR -> clear
  assert.equal(stepReportBacklink(['ide'], target, true), 'clear');
  assert.equal(stepReportBacklink(['home'], target, true), 'clear');
  assert.equal(stepReportBacklink(['git', 'local-fixture', 'pr', '9'], target, true), 'clear');
  // Navigating straight to another route before entering target PR -> clear
  assert.equal(stepReportBacklink(['home'], target, false), 'clear');
});

test('the imported story route does not follow another selection, a different view, or an unrelated return', () => {
  const story = { storyId: 'saved' };
  assert.equal(stepReportBacklink(['ide', 'security'], story, false), 'keep');
  assert.equal(stepReportBacklink(['product', 'saved'], story, false), 'entered');
  for (const route of [['product'], ['product', 'another'], ['product', 'learnings'], ['ide', 'security'], ['ci']]) {
    assert.equal(stepReportBacklink(route, story, true), 'clear');
  }
});

test('CI waits for the exact build and drops the shortcut once it leaves the foreground', () => {
  const build = { controller: 'primary', job: 'folder/build', number: 8 };
  assert.equal(isReportBacklinkRoute(['ci'], build, null), false);
  assert.equal(stepReportBacklink(['ci'], build, false, null), 'keep');
  assert.equal(stepReportBacklink(['ci'], build, false, build), 'entered');
  for (const active of [null, { ...build, controller: 'other' }, { ...build, job: 'other/build' }, { ...build, number: 9 }, target]) {
    assert.equal(stepReportBacklink(['ci'], build, true, active), 'clear');
  }
  assert.equal(stepReportBacklink(['ide', 'security'], build, true, build), 'clear');
  assert.equal(stepReportBacklink(['git'], build, true, target), 'clear');
});
