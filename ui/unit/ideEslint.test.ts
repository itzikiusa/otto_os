import assert from 'node:assert/strict';
import { test } from 'node:test';
import { eslintLanguageId, eslintPackageDirFor, eslintProblems, packageListsEslint } from '../src/lib/components/cm-ide-eslint-model.ts';
import { ideLspTrustConfirm, ideLspTrustNotice } from '../src/modules/ide/editor/ideLspTrust.ts';
import type { IdeLspRecord } from '../src/modules/ide/editor/ideStatusModel.ts';
import { normalizeIdePreferencesRecord } from '../src/lib/components/cm-ide-prefs.ts';

test('"Fix ESLint problems on save" is off until switched on', () => {
  assert.equal(normalizeIdePreferencesRecord({}, false, null).eslintFixOnSave, false);
  assert.equal(normalizeIdePreferencesRecord({ eslintFixOnSave: true }, false, null).eslintFixOnSave, true);
});

test('ESLint lints JavaScript and TypeScript files only', () => {
  assert.equal(eslintLanguageId('/p/a/src/index.js'), 'javascript');
  assert.equal(eslintLanguageId('/p/a/App.TSX'), 'typescriptreact');
  assert.equal(eslintLanguageId('/p/a/x.mts'), 'typescript');
  assert.equal(eslintLanguageId('/p/a/package.json'), null);
  assert.equal(eslintLanguageId('/p/a/eslint'), null);
});

test('a package lists eslint in dependencies or devDependencies', () => {
  assert.equal(packageListsEslint('{"devDependencies":{"eslint":"^9"}}'), true);
  assert.equal(packageListsEslint('{"dependencies":{"eslint":"9"}}'), true);
  assert.equal(packageListsEslint('{"devDependencies":{"eslint-plugin-x":"1"}}'), false);
  assert.equal(packageListsEslint('not json'), false);
  assert.equal(packageListsEslint(null), false);
});

test('each package that lists eslint gets its own server; nothing above the project counts', async () => {
  const files: Record<string, string> = {
    '/mono/package.json': '{"private":true}',
    '/mono/packages/a/package.json': '{"devDependencies":{"eslint":"^9"}}',
    '/mono/packages/b/package.json': '{"devDependencies":{"eslint":"^9"}}',
    '/mono/packages/c/package.json': '{"dependencies":{}}',
    '/package.json': '{"devDependencies":{"eslint":"^9"}}',
    // A workspace hoists eslint to the root.
    '/mono/node_modules/eslint/package.json': '{"name":"eslint"}',
  };
  const reads: string[] = [];
  const read = async (path: string) => { reads.push(path.slice(0, path.lastIndexOf('/'))); return files[path] ?? null; };
  assert.equal(await eslintPackageDirFor('/mono/packages/a/src/deep/x.js', '/mono', read), '/mono/packages/a');
  assert.equal(await eslintPackageDirFor('/mono/packages/b/index.ts', '/mono/', read), '/mono/packages/b');
  reads.length = 0;
  assert.equal(await eslintPackageDirFor('/mono/packages/c/x.js', '/mono', read), null);
  assert.deepEqual(reads, ['/mono/packages/c', '/mono/packages', '/mono'], 'the walk stops at the project root');
  assert.equal(await eslintPackageDirFor('/elsewhere/x.js', '/mono', read), null);

  // A fresh clone before `npm install`: package.json lists eslint, but there is no ESLint to run,
  // so nothing dials (and no notice asks to trust the project for it).
  delete files['/mono/node_modules/eslint/package.json'];
  assert.equal(await eslintPackageDirFor('/mono/packages/a/src/deep/x.js', '/mono', read), null);
  files['/mono/packages/a/node_modules/eslint/package.json'] = '{"name":"eslint"}';
  assert.equal(await eslintPackageDirFor('/mono/packages/a/src/deep/x.js', '/mono', read), '/mono/packages/a');
});

test('ESLint problems carry the eslint source and 1-based positions', () => {
  const [p] = eslintProblems('/p/x.js', [{ range: { start: { line: 0, character: 6 }, end: { line: 0, character: 7 } }, severity: 1, message: "'a' is never reassigned.", code: 'prefer-const' }]);
  assert.deepEqual(p, { path: '/p/x.js', line: 1, column: 7, end_line: 1, end_column: 8, severity: 'error', message: "'a' is never reassigned.", source: 'eslint', code: 'prefer-const' });
});

test('an untrusted project says ESLint is off and why, and the confirm names its config', () => {
  const refused: IdeLspRecord = { lang: 'eslint', rootPath: '/p', phase: 'unavailable', reason: 'trust_or_unavailable' };
  assert.equal(ideLspTrustNotice('eslint', refused, false), 'ESLint problems are off: ESLint needs to run this project’s ESLint config.');
  assert.equal(ideLspTrustNotice('eslint', refused, true), null);
  assert.match(ideLspTrustConfirm('eslint', { kind: 'local' }), /its ESLint config/);
});
