import { test } from 'node:test';
import assert from 'node:assert/strict';
import { autoMatch, mappingError, mappingParam } from '../src/modules/database/import-mapping.ts';

const t = (name: string, generated = false) => ({ name, generated });

test('auto-match pairs names case-insensitively, never reuses or picks a generated column', () => {
  assert.deepEqual(
    autoMatch(['ID', 'Name', 'name', 'total', 'extra'], [t('id'), t('name'), t('total', true)]),
    ['id', 'name', null, null, null],
  );
});

test('the mapping is sent only when it changes something', () => {
  assert.equal(mappingParam(['id', 'name'], ['id', 'name']), undefined);
  assert.deepEqual(mappingParam(['ID', 'junk'], ['id', null]), ['id', null]);
});

test('a mapping that imports nothing or doubles a column is a problem', () => {
  assert.equal(mappingError([null, null]), 'Map at least one column.');
  assert.equal(mappingError(['id', 'ID']), 'Two file columns go to ID.');
  assert.equal(mappingError(['id', null]), null);
});
