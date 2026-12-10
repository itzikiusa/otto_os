import { test } from 'node:test';
import assert from 'node:assert/strict';
import { lastFrame, lineSpans, stripAnsi } from '../src/modules/ci/jenkins/log/ansi.ts';

test('plain text is one span; URLs become links without their trailing punctuation', () => {
  assert.deepEqual(lineSpans('hello'), [{ text: 'hello', cls: undefined }]);
  assert.deepEqual(lineSpans('see https://ci.example.com/job/x/1/.'), [
    { text: 'see ', cls: undefined },
    { text: 'https://ci.example.com/job/x/1/', cls: undefined, href: 'https://ci.example.com/job/x/1/' },
    { text: '.', cls: undefined },
  ]);
  assert.deepEqual(
    lineSpans('(http://a.example.com/x) and https://b.example.com').filter((s) => s.href).map((s) => s.href),
    ['http://a.example.com/x', 'https://b.example.com'],
  );
});

test('SGR colours, bold and reset map to classes; text is never lost', () => {
  const s = lineSpans('\x1b[1;31mERROR\x1b[0m done \x1b[32mok\x1b[39m!');
  assert.deepEqual(s, [
    { text: 'ERROR', cls: 'fg-red b' },
    { text: ' done ', cls: undefined },
    { text: 'ok', cls: 'fg-green' },
    { text: '!', cls: undefined },
  ]);
  assert.equal(s.map((x) => x.text).join(''), 'ERROR done ok!');
});

test('bright, 256 and truecolor collapse onto the eight token colours', () => {
  assert.equal(lineSpans('\x1b[93mw')[0].cls, 'fg-yellow');
  assert.equal(lineSpans('\x1b[38;5;9mx')[0].cls, 'fg-red');
  assert.equal(lineSpans('\x1b[38;5;34mx')[0].cls, 'fg-green');
  assert.equal(lineSpans('\x1b[38;5;250mx')[0].cls, 'fg-white');
  assert.equal(lineSpans('\x1b[38;2;20;90;230mx')[0].cls, 'fg-blue');
  assert.equal(lineSpans('\x1b[48;2;200;200;30mx')[0].cls, 'bg-yellow');
  assert.equal(lineSpans('\x1b[2;3;4mx\x1b[22;23;24my')[1].cls, undefined);
});

test('other escapes are dropped; a progress line keeps its last frame', () => {
  assert.equal(stripAnsi('\x1b[2K\x1b[1Gabc\x1b]8;;https://x.example.com\x07def\x1b]8;;\x07\x1b[0m'), 'abcdef');
  assert.deepEqual(lineSpans('\x1b[Kpulling'), [{ text: 'pulling', cls: undefined }]);
  assert.equal(lastFrame('10%\r50%\r100%'), '100%');
  assert.equal(lastFrame('done\r'), 'done');
  assert.equal(lineSpans('a\rb').map((s) => s.text).join(''), 'b');
});
