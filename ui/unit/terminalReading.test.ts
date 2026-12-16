import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import type { Terminal } from '@xterm/xterm';
import { captureReading, commandMarks, readingRuns, terminalText } from '../src/lib/components/terminalReading.ts';
import { terminalReply } from '../src/lib/components/terminalInput.ts';

const { Terminal: XTerm } = createRequire(import.meta.url)('@xterm/xterm') as typeof import('@xterm/xterm');
const write = (t: Terminal, text: string) => new Promise<void>((done) => t.write(text, done));
const history = Array.from({ length: 70 }, (_, i) => 'row-' + (i + 1));

for (const [source, local] of [[15, 45], [45, 15]]) {
  test(`a ${source}-row replay on a ${local}-row device keeps history and both cursor-addressed lines`, async () => {
    const t = new XTerm({ cols: 80, rows: local, allowProposedApi: true });
    try {
      const payload = history.join('\r\n') + '\r\n'.repeat(source) + '\x1b[2J\x1b[H' +
        `\x1b[${source - 1};1HSTATUS\x1b[${source};1HPROMPT`;
      // Demonstrate that ignoring capture geometry breaks this exact payload.
      await write(t, payload);
      assert.notDeepEqual(terminalText(t).split('\n').filter(Boolean), [...history, 'STATUS', 'PROMPT']);
      t.reset();
      t.resize(80, source);
      await write(t, payload);
      assert.equal(t.buffer.active.baseY, history.length);
      assert.deepEqual(terminalText(t).split('\n').filter(Boolean), [...history, 'STATUS', 'PROMPT']);
    } finally { t.dispose(); }
  });
}

test('a supported shell can jump a 500-line build log using OSC 133', async () => {
  const t = new XTerm({ cols: 80, rows: 15, scrollback: 1000, allowProposedApi: true });
  let available = false;
  const commands = commandMarks(t, (value) => { available = value; });
  try {
    await write(t, '$ build\r\n');
    assert.equal(available, false);
    await write(t, '\x1b]133;A\x07$ marked-build\r\n' + 'compiling\r\n'.repeat(500) +
      '\x1b]133;D;0\x07exit 0\r\n' + 'next\r\n'.repeat(20));
    assert.equal(available, true);
    const top = () => t.buffer.active.getLine(t.buffer.active.viewportY)?.translateToString(true);
    assert.equal(commands.jump('A'), true);
    assert.equal(top(), '$ marked-build');
    assert.equal(commands.jump('D'), true);
    assert.equal(top(), 'exit 0');
    assert.equal(commands.jump('A'), true);
    assert.equal(top(), '$ marked-build');
    commands.dispose();
    assert.equal(available, false);
  } finally { t.dispose(); }
});

test('a scroll anchor survives a replay with rows added above a wrapped line', async () => {
  const t = new XTerm({ cols: 60, rows: 15, allowProposedApi: true });
  try {
    const text = 'a'.repeat(100) + '\r\n' + history.join('\r\n');
    await write(t, text);
    t.scrollToLine(8);
    const restore = captureReading(t);
    t.resize(35, 20);
    t.reset();
    await write(t, 'more\r\n' + text);
    restore?.();
    assert.equal(t.buffer.active.getLine(t.buffer.active.viewportY)?.translateToString(true), 'row-7');
  } finally { t.dispose(); }
});

test('focus notifications and device replies are passive but arrows are deliberate', () => {
  for (const event of ['\x1b[I', '\x1b[O', '\x1b[9;29R', '\x1b[?1;2c']) assert.equal(terminalReply(event), true);
  for (const key of ['\x1b[A', '\x1b[B', 'Y', '\r']) assert.equal(terminalReply(key), false);
});

test('xterm mode, color, size and status replies are passive, even for a focused viewer', async () => {
  const t = new XTerm({ allowProposedApi: true, windowOptions: { getWinSizeChars: true } });
  const replies: string[] = [];
  t.onData((s) => replies.push(s));
  try {
    await write(t, '\x1b[?2004$p\x1b[4$p\x1b[18t\x1bP$qm\x1b\\');
    assert.ok(replies.some((s) => s.startsWith('\x1b[?2004;')));
    // OSC 4 and pixel metrics require a mounted browser theme and renderer.
    replies.push('\x1b]4;17;rgb:cccc/dddd/eeee\x1b\\', '\x1b[4;640;1200t', '\x1b[6;12;8t');
    assert.ok(replies.some((s) => s.startsWith('\x1b[8;')));
    assert.ok(replies.some((s) => s.startsWith('\x1bP1$r')));
    for (const reply of replies) assert.equal(terminalReply(reply), true, JSON.stringify(reply));
    for (const key of ['\x1b[1;2A', '\x1bOP', '\x1b[23~', '\x1b[200~a\x1b[201~', '\x1b[?2004;1$ytyped']) {
      assert.equal(terminalReply(key), false);
    }
  } finally { t.dispose(); }
});

test('local reading keeps styles and whitespace across soft wraps, omits concealed text and preserves the source grid', async () => {
  const t = new XTerm({ cols: 8, rows: 5, allowProposedApi: true });
  try {
    await write(t, '1234567 \x1b[1;38;2;12;34;56mabc\x1b[0m\r\n\x1b[8msecret\x1b[0m X\r\nlast');
    const runs = readingRuns(t, 5);
    assert.equal(runs.map(r => r.text).join(''), '1234567 abc\n       X\nlast');
    assert.match(runs.find(r => r.text === 'abc')!.style, /rgb\(12,34,56\).*bold/);
    assert.equal(terminalText(t), '1234567 abc\n       X\nlast');
    assert.equal(t.cols, 8);
    assert.equal(readingRuns(t, 2).map(r => r.text).join(''), 'last');
  } finally { t.dispose(); }
});

test('wide glyph wrapped to the next row leaves no artificial space in a transcript', async () => {
  const t = new XTerm({ cols: 8, rows: 4, allowProposedApi: true });
  try {
    const text = '1234567中ABCDE\r\n1234567 中ABCDE';
    await write(t, text);
    assert.equal(terminalText(t), text.replace('\r\n', '\n'));
  } finally { t.dispose(); }
});

test('selection after a wrapped wide glyph survives replay at a different column count', async () => {
  const t = new XTerm({ cols: 8, rows: 4, allowProposedApi: true });
  try {
    const text = '1234567中ABCDE';
    await write(t, text);
    let selected = 'ABC';
    t.getSelectionPosition = () => ({start: {x: 2, y: 1}, end: {x: 5, y: 1}});
    t.getSelection = () => selected;
    t.select = (x, y, length) => { selected = t.buffer.active.getLine(y)!.translateToString(true, x, x + length); };
    t.clearSelection = () => { selected = ''; };
    const restore = captureReading(t);
    t.reset(); t.resize(16, 4); selected = '';
    await write(t, text);
    restore?.();
    assert.equal(selected, 'ABC');
  } finally { t.dispose(); }
});
