import { test } from 'node:test';
import assert from 'node:assert/strict';
import { conflictChoices, conflictSides, dropConflictChoices, pauseText, rebasePublishedNote, sideLabel } from '../src/modules/git/operationState.ts';

test('G-261: sides are named by what they are for each operation', () => {
  const merge = conflictSides('merge', 'main', 'feature');
  assert.equal(sideLabel(merge.ours), 'main (your branch)');
  assert.equal(sideLabel(merge.theirs), 'feature (incoming)');

  // A rebase flips git's ours/theirs: ours is the base, theirs the person's commit.
  const rebase = conflictSides('rebase', null, 'feature', 'main', { sha: 'abc1234def', subject: 'Add login' });
  assert.equal(rebase.ours.name, 'main');
  assert.equal(sideLabel(rebase.ours), 'main (the base you are rebasing onto)');
  assert.equal(rebase.theirs.name, 'your commit abc1234');
  assert.equal(sideLabel(rebase.theirs), 'your commit abc1234 (your commit “Add login”)');
  assert.equal(conflictSides('rebase', null, 'feature', null, null).theirs.role, 'your commit on feature');

  assert.equal(sideLabel(conflictSides('cherry_pick', 'main', 'cherry-pick 1a2b3c').theirs), 'cherry-pick 1a2b3c (the commit being picked)');
  assert.equal(sideLabel(conflictSides('revert', 'main', 'revert 1a2b3c').theirs), 'revert 1a2b3c (the revert)');
  const pop = conflictSides(null, 'main', null);
  assert.equal(sideLabel(pop.ours), 'main (your branch)');
  assert.equal(sideLabel(pop.theirs), 'stash (your stashed changes)');
});

test('G-263: kept picks survive a remount and reset on a new stop', () => {
  conflictChoices('r1', 'merge\0feature').set('a.txt', [['x'], null]);
  assert.deepEqual(conflictChoices('r1', 'merge\0feature').get('a.txt'), [['x'], null]);
  assert.equal(conflictChoices('r2', 'merge\0feature').size, 0);
  // The next rebase stop (or a new merge) starts clean.
  assert.equal(conflictChoices('r1', 'rebase\0feature\0c2').size, 0);
  conflictChoices('r1', 'm').set('b', [null]);
  dropConflictChoices('r1');
  assert.equal(conflictChoices('r1', 'm').size, 0);
});

test('G-266: a paused rebase with nothing to resolve says why it stopped', () => {
  assert.equal(pauseText(null), null);
  assert.equal(pauseText({ reason: 'conflict' }), null);
  const edit = pauseText({ reason: 'edit', sha: 'abc1234def', subject: 'Add login' })!;
  assert.equal(edit.title, 'Stopped to edit commit abc1234 “Add login”');
  assert.match(edit.body, /Amend/);
  const stop = pauseText({ reason: 'stop' })!;
  assert.equal(stop.title, 'The rebase is paused');
  assert.doesNotMatch(stop.body, /[Aa]mend/);
});

test('G-274: the rebase confirm names commits already on the upstream', () => {
  assert.equal(rebasePublishedNote(3, 'origin/main', 3), '');
  assert.equal(rebasePublishedNote(3, 'origin/main', 5), '');
  assert.equal(rebasePublishedNote(3, null, 0), '');
  assert.equal(rebasePublishedNote(3, 'origin/main', 1), ' 2 of them are already on origin/main: pushing afterwards needs a force push.');
  assert.equal(rebasePublishedNote(3, 'origin/main', 2), ' 1 of them is already on origin/main: pushing afterwards needs a force push.');
  assert.equal(rebasePublishedNote(3, 'origin/main', 0), ' All of them are already on origin/main: pushing afterwards needs a force push.');
  assert.equal(rebasePublishedNote(1, 'origin/main', 0), ' It is already on origin/main: pushing afterwards needs a force push.');
});
