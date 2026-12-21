// Bidirectional URL <-> query-params sync tests (lib/api/urlParams.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  composeDisplayUrl,
  decodeDisplayPart,
  encodeDisplayPart,
  syncUrlToParams,
} from '../src/lib/api/urlParams.ts';

const row = (key: string, value: string, enabled = true) => ({ key, value, enabled });

test('composeDisplayUrl appends enabled non-empty query rows and skips disabled or blank keys', () => {
  const url = composeDisplayUrl('https://api.example.com/v1/items', [
    row('page', '2'),
    row('debug', 'true', false),
    row('', 'ignored'),
    row('   ', 'also-ignored'),
    row('sort', 'name'),
  ]);
  assert.equal(url, 'https://api.example.com/v1/items?page=2&sort=name');
});

test('composeDisplayUrl preserves {{var}} templates unencoded in both keys and values', () => {
  const url = composeDisplayUrl('{{base_url}}/users', [
    row('token', '{{token}}'),
    row('{{dyn_key}}', 'prefix {{user_id}}&more'),
  ]);
  assert.equal(url, '{{base_url}}/users?token={{token}}&{{dyn_key}}=prefix%20{{user_id}}%26more');
  assert.ok(!url.includes('%7B%7B'));
  assert.ok(!url.includes('%7D%7D'));
});

test('composeDisplayUrl handles existing query strings, empty values, and fragments', () => {
  assert.equal(composeDisplayUrl('https://x.test/p?a=1', [row('b', '2')]), 'https://x.test/p?a=1&b=2');
  assert.equal(composeDisplayUrl('https://x.test/p?', [row('b', '2')]), 'https://x.test/p?b=2');
  assert.equal(composeDisplayUrl('https://x.test/p?a=1&', [row('b', '2')]), 'https://x.test/p?a=1&b=2');
  assert.equal(composeDisplayUrl('https://x.test/p#top', [row('b', '2')]), 'https://x.test/p?b=2#top');
  assert.equal(composeDisplayUrl('https://x.test/p', [row('flag', '')]), 'https://x.test/p?flag=');
  assert.equal(composeDisplayUrl('https://x.test/p', []), 'https://x.test/p');
});

test('syncUrlToParams splits pasted URL with query params into baseUrl and query rows', () => {
  const res = syncUrlToParams('https://api.example.com/search?foo=bar&baz=1&empty=&flag', []);
  assert.equal(res.baseUrl, 'https://api.example.com/search');
  assert.deepEqual(res.query, [
    row('foo', 'bar', true),
    row('baz', '1', true),
    row('empty', '', true),
    { ...row('flag', '', true), query_format: { bare: true } },
  ]);
});

test('syncUrlToParams updates enabled rows in-place and preserves disabled rows in order', () => {
  const existing = [
    row('a', '1', true),
    row('debug', 'true', false),
    row('b', '2', true),
    row('trace', '1', false),
  ];

  // Edit value of `a`, keep `b`, add `c`.
  const edited = syncUrlToParams('https://api.test/x?a=99&b=2&c=3', existing);
  assert.equal(edited.baseUrl, 'https://api.test/x');
  assert.deepEqual(edited.query, [
    row('a', '99', true),
    row('debug', 'true', false),
    row('b', '2', true),
    row('trace', '1', false),
    row('c', '3', true),
  ]);

  // Remove all query params from URL — disabled rows still survive!
  const cleared = syncUrlToParams('https://api.test/x', existing);
  assert.equal(cleared.baseUrl, 'https://api.test/x');
  assert.deepEqual(cleared.query, [
    row('debug', 'true', false),
    row('trace', '1', false),
  ]);
});

test('syncUrlToParams preserves {{var}} templates, fragments, duplicate keys, and decodes percent/plus', () => {
  const res = syncUrlToParams(
    'https://api.test/items?q=hello+world&token={{api_token}}&tag=a&tag=b&tz=%2B02:00#results',
    [],
  );
  assert.equal(res.baseUrl, 'https://api.test/items#results');
  assert.deepEqual(res.query, [
    { ...row('q', 'hello world', true), query_format: { value: 'hello+world' } },
    row('token', '{{api_token}}', true),
    row('tag', 'a', true),
    row('tag', 'b', true),
    { ...row('tz', '+02:00', true), query_format: { value: '%2B02:00' } },
  ]);
});

test('round-trip composeDisplayUrl -> syncUrlToParams -> composeDisplayUrl is lossless and avoids duplication', () => {
  const base = 'https://api.example.com/v2/events#section';
  const rows = [
    row('token', '{{token}}', true),
    row('q', '100% done & dusted=yes+more', true),
    row('since', '2026-01-01T00:00:00Z', true),
    row('disabled_param', 'hidden', false),
  ];
  const shown = composeDisplayUrl(base, rows);
  assert.ok(shown.includes('token={{token}}'));
  assert.ok(!shown.includes('disabled_param'));
  const synced = syncUrlToParams(shown, rows);
  assert.equal(synced.baseUrl, base);
  assert.deepEqual(synced.query.map(({ key, value, enabled }) => ({ key, value, enabled })), rows);
  assert.equal(composeDisplayUrl(synced.baseUrl, synced.query), shown);
});

test('malformed percent sequences in URL do not throw during typing', () => {
  assert.equal(decodeDisplayPart('100%'), '100%');
  assert.equal(decodeDisplayPart('%ZZ{{var}}'), '%ZZ{{var}}');
  assert.equal(encodeDisplayPart('{{a}}'), '{{a}}');
  const res = syncUrlToParams('https://x.test/p?q=100%&', []);
  assert.equal(composeDisplayUrl(res.baseUrl, res.query), 'https://x.test/p?q=100%&');
});
