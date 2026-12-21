import { test } from 'node:test';
import assert from 'node:assert/strict';
import { childPath } from '../src/lib/api/jsonTree.ts';
import { evalJsonPath, searchJsonPath } from '../src/modules/api/responseSearch.ts';

test('copied tree paths select literal keys, including quotes, brackets and numeric strings', () => {
  for (const key of ['a.b', '01', '0', 'a]b', 'a[b]', "a'b", 'q"', '\\', '', ' a ', 'line\nbreak', '__proto__', 'constructor', '$', '🐾']) {
    const body = { a: { b: 8 }, 1: 9, [key]: [{ id: false }] };
    const path = childPath('$', key) + '[0].id';
    assert.equal(evalJsonPath(body, path), false, path);
  }
  assert.equal(evalJsonPath({ "x'y": null }, String.raw`$['x\'y']`), null);
  assert.equal(evalJsonPath({ '01': 'ok' }, '$.01'), 'ok');
  assert.equal(evalJsonPath({ 'a.b': 3 }, '$[ "a.b" ]'), 3);
  assert.equal(evalJsonPath([{ id: 11 }], '$[ 0 ].id'), 11);
  assert.equal(evalJsonPath({}, '$.toString'), undefined);
  assert.equal(evalJsonPath([1], '$["0"]'), undefined);
  assert.equal(evalJsonPath([1], '$.length'), undefined);
  assert.equal(evalJsonPath({ '0': 1 }, '$[0]'), undefined);
});

test('unsupported expressions never look like matches or missing data', () => {
  for (const path of ['$.missing[*]', '$..a', '$.a.', '$.a[]', '$.a[0', '$.a[0]b', '$.a[-1]', '$.a[0:1]',
    '$[?(@.a)]', '$["a", "b"]', '$.a[bare]', '$["a"', '$["a]', '$.a.*', '$.a]', '$.a[0].', String.raw`$["\x"]`]) {
    const result = searchJsonPath({ a: [{ b: 1 }] }, path);
    assert.equal(result.badge, 'Invalid path', path);
    assert.match(result.output, /Invalid JSONPath at character \d+/);
  }
  assert.equal(searchJsonPath({ a: null }, '$.a').output, 'null');
  assert.equal(searchJsonPath({}, '$.a').badge, 'No match');
});

test('reject leading-zero indices without affecting quoted object keys', () => {
  assert.match(searchJsonPath(['zero', 'one'], '$[01]').output, /Remove leading zeros/);
  assert.equal(searchJsonPath(['zero'], '$[00]').badge, 'Invalid path');
  assert.equal(evalJsonPath(['zero'], '$[0]'), 'zero');
  assert.equal(evalJsonPath({ '01': 'literal' }, '$["01"]'), 'literal');
});

test('opposite-quote escapes and dangling escapes have explicit behavior', () => {
  assert.equal(evalJsonPath({ 'a"b': 1 }, String.raw`$['a\"b']`), 1);
  assert.equal(evalJsonPath({ "a'b": 2 }, String.raw`$["a\'b"]`), 2);
  assert.match(searchJsonPath({ a: 1 }, '$["a\\').output, /Close the quoted key/);
});
