// Response search & large JSON ceiling tests (modules/api/responseSearch.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  evalJsonPath,
  filterTextMatches,
  isJsonPathQuery,
  isJsonResponse,
  PRETTY_SIZE_LIMIT,
  prettyXmlOrHtml,
  respExt,
  safeReindentJson,
} from '../src/modules/api/responseSearch.ts';

test('PRETTY_SIZE_LIMIT is raised to 1 MB', () => {
  assert.equal(PRETTY_SIZE_LIMIT, 1024 * 1024);
});

test('isJsonPathQuery distinguishes JSONPath expressions from plain text searches', () => {
  assert.equal(isJsonPathQuery('$'), true);
  assert.equal(isJsonPathQuery('$.data[0].id'), true);
  assert.equal(isJsonPathQuery('$[0].name'), true);
  assert.equal(isJsonPathQuery('error'), false);
  assert.equal(isJsonPathQuery('price $5'), false);
  assert.equal(isJsonPathQuery('$100'), false);
});

test('evalJsonPath walks object keys and array indices', () => {
  const doc = { data: [{ id: 42, user: { name: 'Ada' } }] };
  assert.equal(evalJsonPath(doc, '$.data[0].user.name'), 'Ada');
  assert.equal(evalJsonPath(doc, '$.missing'), undefined);
});

test('filterTextMatches performs case-insensitive substring search across XML, HTML, JSON and plain text', () => {
  const xml = '<root>\n  <Item id="1">Alpha</Item>\n  <Item id="2">Beta</Item>\n  <Item id="3">alpha-two</Item>\n</root>';
  const res = filterTextMatches(xml, 'ALPHA');
  assert.equal(res.matchCount, 2);
  assert.equal(res.lineCount, 2);
  assert.equal(res.output, '  <Item id="1">Alpha</Item>\n  <Item id="3">alpha-two</Item>');

  const none = filterTextMatches('<p>hello</p>', 'missing');
  assert.equal(none.matchCount, 0);
  assert.match(none.output, /No matches/);
});

test('filterTextMatches extracts bounded snippets for huge single-line minified responses', () => {
  const huge = 'x'.repeat(2500) + '"needle":"found"' + 'y'.repeat(2500);
  const res = filterTextMatches(huge, 'needle');
  assert.equal(res.matchCount, 1);
  assert.equal(res.lineCount, 1);
  assert.ok(res.output.includes('"needle":"found"'));
  assert.ok(res.output.length < 300);
});

test('isJsonResponse and respExt classify JSON, XML, HTML and plain text', () => {
  assert.equal(isJsonResponse('application/json', '{}'), true);
  assert.equal(isJsonResponse('text/plain', '{"ok":true}'), true);
  assert.equal(isJsonResponse('application/xml', '<a/>'), false);
  assert.equal(respExt('application/xml', '<a/>'), 'xml');
  assert.equal(respExt('text/html', '<h1>Hi</h1>'), 'html');
});

test('safeReindentJson and prettyXmlOrHtml fall back on pathological nesting instead of quadratic allocation', () => {
  const deepJson = '['.repeat(100) + '1' + ']'.repeat(100);
  const res = safeReindentJson(deepJson, 32, 1024 * 1024);
  assert.equal(res.fellBack, true);
  assert.equal(res.text, deepJson);

  const normalJson = safeReindentJson('{"id":9007199254740993,"ok":true}');
  assert.equal(normalJson.fellBack, false);
  assert.ok(normalJson.text.includes('9007199254740993'));

  const deepXml = '<a>'.repeat(100) + 'x' + '</a>'.repeat(100);
  assert.equal(prettyXmlOrHtml(deepXml, 32, 1024 * 1024), deepXml);
});
