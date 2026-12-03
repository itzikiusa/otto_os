import test from 'node:test';
import assert from 'node:assert/strict';
import { searchSections, type GuideSection } from '../src/modules/help/guide.ts';

const mk = (over: Partial<GuideSection>): GuideSection => ({
  id: 'g1',
  title: 'Guide',
  group: 'Basics',
  summary: 'Short summary',
  body: 'Default body text',
  shortcuts: [],
  ...over,
});

test('searchSections prefers title/summary/shortcut over body and builds centered body snippets', () => {
  const titleWin = mk({
    id: 'git',
    title: 'Git workflow',
    summary: 'Commit and branch',
    body: 'First line mentions git\nSecond line mentions git many times',
  });
  const bodyWin = mk({
    id: 'other',
    title: 'Workspace',
    summary: 'Setup',
    body: 'Intro line\nUse rebase carefully before pushing to main branch\nClosing line',
  });
  const hits1 = searchSections([titleWin, bodyWin], 'git');
  assert.equal(hits1.length, 1);
  assert.equal(hits1[0].section.id, 'git');
  assert.equal(hits1[0].match, undefined);

  const hits2 = searchSections([titleWin, bodyWin], 'rebase');
  assert.equal(hits2.length, 1);
  assert.equal(hits2[0].section.id, 'other');
  assert.equal(hits2[0].match?.kind, 'body');
  assert.ok(hits2[0].match?.text.includes('rebase'));
});

test('searchSections handles multi-word queries across title, summary, and body', () => {
  const g = mk({
    id: 'resume',
    title: 'Sessions',
    summary: 'Manage agent sessions',
    body: 'You can resume any prior session from the sidebar.',
  });
  const hits = searchSections([g], 'resume session');
  assert.equal(hits.length, 1);
  assert.equal(hits[0].match?.kind, 'body');
});
