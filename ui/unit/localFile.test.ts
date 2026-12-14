import { test } from 'node:test';
import assert from 'node:assert/strict';
import { frameDocument, localName, readFileInput } from '../src/modules/browser/localFile.ts';

test('localName extracts filenames from absolute paths and encoded file URLs', () => {
  assert.equal(localName('/Users/demo/notes/report #1.md'), 'report #1.md');
  assert.equal(localName('file:///Users/demo/Local%20status.html'), 'Local status.html');
  assert.throws(() => localName('https://example.invalid/a.md'));
  assert.throws(() => localName('file://remote-host/share/a.md'));
});

test('readFileInput preserves exact JSON numbers, flags invalid JSON, and classifies Markdown/HTML/Text', async () => {
  const big = '{"id":90071992547409931234,"label":"offline-fixture"}';
  const jsonDoc = await readFileInput(new File([big], 'big.json', { type: 'application/json' }), async () => '');
  assert.equal(jsonDoc.kind, 'JSON');
  assert.equal(jsonDoc.warning, undefined);
  assert.ok(jsonDoc.formatted?.includes('90071992547409931234'));

  const badDoc = await readFileInput(new File(['{"broken":'], 'broken.json'), async () => '');
  assert.equal(badDoc.kind, 'JSON');
  assert.match(badDoc.warning ?? '', /Invalid JSON/);

  const mdDoc = await readFileInput(new File(['# Title'], 'readme.md'), async () => '');
  assert.equal(mdDoc.kind, 'Markdown');

  const htmlDoc = await readFileInput(new File(['<p>hi</p>'], 'card.html'), async () => '');
  assert.equal(htmlDoc.kind, 'HTML');

  const txtDoc = await readFileInput(new File(['plain'], 'notes.txt'), async () => '');
  assert.equal(txtDoc.kind, 'Text');

  await assert.rejects(() => readFileInput(new File(['a\0b'], 'bin.dat'), async () => ''), /UTF-8/);
});

test('frameDocument respects explicit dark/light Markdown scheme, responsive tables, and strips meta refresh', () => {
  const darkMd = frameDocument('<h1>Hi</h1><table><tr><th>A</th></tr></table>', false, true, 'dark');
  assert.ok(darkMd.includes('<meta name="viewport" content="width=device-width,initial-scale=1">'));
  assert.ok(darkMd.includes('<meta name="color-scheme" content="dark">'));
  assert.ok(darkMd.includes('color-scheme:dark'));
  assert.ok(darkMd.includes('table{display:block;max-width:100%;overflow-x:auto'));

  const lightMd = frameDocument('<h1>Hi</h1>', false, true, 'light');
  assert.ok(lightMd.includes('<meta name="color-scheme" content="light">'));

  const html = frameDocument('<meta http-equiv="refresh" content="0;url=https://example.invalid"><p>safe</p>', false, false);
  assert.ok(!html.toLowerCase().includes('http-equiv="refresh"'));
  assert.ok(html.includes("script-src 'none'"));
});
