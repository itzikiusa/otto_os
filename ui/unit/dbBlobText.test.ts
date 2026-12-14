import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  blobBase64, blobDraftError, blobForViewer, blobSource, gridValue,
  prettySource, restoreBlobDraft, textBlobColumn, validJson,
} from '../src/lib/database/blob-text.ts';

const col = { type_hint: 'blob', binary: true };

test('only byte-backed BLOB and BYTEA text use a readable projection', () => {
  const raw = blobBase64('Text 😀');
  for (const type_hint of ['TINYBLOB','Blob','MediumBlob','LONGBLOB','bytea']) {
    assert.equal(gridValue({ columns: [{ ...col, type_hint }] }, 0, raw), 'Text 😀');
  }
  for (const type_hint of ['VARCHAR', 'VARBINARY', 'BINARY', 'GEOMETRY', 'BYTEA[]']) {
    assert.equal(textBlobColumn({ ...col, type_hint }), false);
  }
  assert.equal(gridValue({ columns: [{ type_hint: 'BLOB' }] }, 0, raw), raw);
  assert.equal(gridValue({ columns: [col], masked: true }, 0, raw), raw);
  assert.equal(blobForViewer(col, null), null);
  assert.deepEqual(blobForViewer(col, ''), { source: '', json: false });
  for (const value of ['null', 'true', '1.2e+33', '"hello"', '{}', '[1,null]']) {
    assert.deepEqual(blobForViewer(col, blobBase64(value)), { source: value, json: true });
  }
});

test('reject invalid or shortened bytes, binary controls and noncanonical base64', () => {
  for (const value of ['wA==', 'YR==', 'YWJ=', 'AAEC/w==', 'YWJj…[truncated]', blobBase64('a\x00b'), blobBase64('a\u0085b')]) {
    assert.equal(blobSource(value), null, value);
  }
  for (const value of ['a', 'ab', 'abc', '🪐', '\ufeff東京\r\n', '\t', '\ufffd']) {
    assert.equal(blobSource(blobBase64(value)), value);
  }
});

test('pretty JSON preserves exact lexemes and limits expansion', () => {
  const source = String.raw`{"dup":18446744073709551615,"dup":[-0,1.2200e+47,"\u2665 \" \\ , [ : "]}`;
  assert.ok(validJson(source));
  const formatted = prettySource(source)!;
  assert.ok(validJson(formatted));
  assert.equal(formatted.replace(/\n */g, '').replaceAll('": ', '":'), source);
  assert.equal(prettySource('['.repeat(65) + ']'.repeat(65)), null);
  assert.equal(prettySource('"' + 'a'.repeat(1024 * 1024) + '"'), null);
});

test('preserve UTF-8 BOM and mixed source line endings through textarea normalization', () => {
  const source = '\ufeff{\r\n "x": true,\r "y": 1\n}\r\n';
  const draft = source.replace(/\r\n?/g, '\n');
  assert.equal(restoreBlobDraft(source, draft), source);
  assert.equal(restoreBlobDraft(source, draft.replace('true','false')), source.replace('true','false'));
  assert.equal(blobDraftError(source, true), null);
  assert.ok(blobDraftError('{', true));
  assert.equal(blobDraftError('{', false), null);
  assert.ok(blobDraftError('\udfff', false));
  assert.ok(blobDraftError('\u0000', false));
  assert.equal(blobDraftError('é'.repeat(127) + 'a', false, 'tinyblob'), null);
  assert.ok(blobDraftError('é'.repeat(128), false, 'TINYBLOB'));
  assert.ok(blobDraftError('😀'.repeat(16384), false, 'BLOB'));
  assert.equal(blobDraftError('😀'.repeat(16384), false, 'LONGBLOB'), null);
});
