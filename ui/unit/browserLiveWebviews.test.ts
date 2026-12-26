import { test } from 'node:test';
import assert from 'node:assert/strict';
import { sameLiveUrl } from '../src/modules/browser/liveWebviews.ts';

test('url comparison tolerates whitespace and unparsable input', () => {
  assert.equal(sameLiveUrl(undefined, 'https://a.example'), false);
  assert.equal(sameLiveUrl(' https://a.example ', 'https://a.example/'), true);
  assert.equal(sameLiveUrl('not a url', 'not a url'), true);
  assert.equal(sameLiveUrl('https://a.example/#x', 'https://a.example/'), false);
});
