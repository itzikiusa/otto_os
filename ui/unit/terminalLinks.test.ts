import { createRequire } from 'node:module';
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, symlinkSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { scanTerminalLinks, oscTerminalLink, terminalLinksForRow, terminalLinkAt } from '../src/lib/components/terminalLinks.ts';
import { joinRoot, candidatePaths } from '../src/lib/pathLinks/resolve.ts';

test('relative paths, source basenames and locations from actual CLI output', () => {
  const hits = scanTerminalLinks('Read materialize.rs and ui/src/App.svelte:42:3 then ../Cargo.toml#L8');
  assert.deepEqual(hits.map(h => [h.path, h.line, h.col]), [['materialize.rs', undefined, undefined], ['ui/src/App.svelte', 42, 3], ['../Cargo.toml', 8, undefined]]);
  // Printed paths stay as printed: the session's folders are tried on click.
  assert.deepEqual(candidatePaths('../Cargo.toml', ['/work/ui']), ['/work/ui/../Cargo.toml']);
  assert.deepEqual(candidatePaths('app.ts', ['']), []);
});

test('quoted and markdown paths with spaces retain full destinations', () => {
  const hits = scanTerminalLinks('Read "/Users/me/Application Support/test.md:4" and [report](/tmp/my report.txt#L9).');
  // The label of the markdown link goes to the same place as its target.
  assert.deepEqual(hits.map(h => [h.path, h.line]), [['/Users/me/Application Support/test.md', 4], ['/tmp/my report.txt', 9], ['/tmp/my report.txt', 9]]);
});

test('URL overlap, punctuation, task names, hosts and command schemes', () => {
  const hits = scanTerminalLinks('https://example.com/a.ts:4?x=1. /root/git_fetch example.com:8080 javascript:alert(1) src/view.ts');
  assert.deepEqual(hits.map(h => [h.kind, h.text]), [['url', 'https://example.com/a.ts:4?x=1'], ['file', 'src/view.ts']]);
  assert.deepEqual(scanTerminalLinks('https://example.com src/view.ts', false).map(h => h.kind), ['url']);
});

test('OSC8 dispatch permits only HTTP(S) and local file targets', () => {
  assert.equal(oscTerminalLink('file:///tmp/Application%20Support/readme.md#L3', true)?.path, '/tmp/Application Support/readme.md');
  assert.equal(oscTerminalLink('file://remote/tmp/a.ts', true), null);
  assert.equal(oscTerminalLink('javascript:alert(1)', true), null);
  assert.equal(oscTerminalLink('file:///tmp/a.ts', false), null);
  assert.equal(oscTerminalLink('https://example.com', false)?.kind, 'url');
  // An explicit OSC8 target may be a folder or an extension-less file; a
  // relative one is kept relative (resolved on click, not joined to a guess).
  assert.equal(oscTerminalLink('file:///Users/me/My Project/', true)?.path, '/Users/me/My Project/');
  assert.equal(oscTerminalLink('file:///Users/me/bin/run', true)?.path, '/Users/me/bin/run');
  assert.equal(oscTerminalLink('ui/src/App.svelte', true)?.path, 'ui/src/App.svelte');
});

function buffer(rows: { text: string; wrapped?: boolean; color?: number; unstyledPrefix?: number; bold?: boolean }[], cols: number) {
  return { length: rows.length, getLine(index: number) {
    const row = rows[index]; if (!row) return undefined;
    const cells: { getChars(): string; getWidth(): number; getFgColorMode?(): number; getFgColor?(): number; isBold?(): number }[] = [];
    for (const char of row.text) {
      const width = char === '界' || char === '😀' ? 2 : 1;
      const color = cells.length < (row.unstyledPrefix ?? 0) ? 0 : row.color;
      cells.push({ getChars: () => char, getWidth: () => width, getFgColorMode: () => color ? 1 : 0, getFgColor: () => color ?? 0, isBold: () => row.bold ? 1 : 0 });
      if (width === 2) cells.push({ getChars: () => '', getWidth: () => 0 });
    }
    while (cells.length < cols) cells.push({ getChars: () => '', getWidth: () => 1 });
    return { isWrapped: row.wrapped ?? false, length: cols, getCell: (x: number) => cells[x] };
  }};
}

test('colored absolute report links keep the leading slash after plain indentation, including soft wraps', () => {
  const path = '/Users/developer/.claude/projects/-Users-developer-claude-ade/batch-20261210/reports/bench-final-0716.md';
  const text = `  ${path}.`;
  for (const cols of [128, 64]) {
    const rows = [
      { text: text.slice(0, cols), color: 6, unstyledPrefix: 2 },
      ...(text.length > cols ? [{ text: text.slice(cols), color: 6, wrapped: true }] : []),
    ];
    const b = buffer(rows, cols);
    const end = 2 + path.length - (rows.length - 1) * cols;
    for (let y = 1; y <= rows.length; y++) {
      const hits = terminalLinksForRow(b, y, true);
      assert.deepEqual(hits.map(h => h.path), [path]);
      assert.deepEqual(hits[0].range, { start: { x: 3, y: 1 }, end: { x: end, y: rows.length } });
    }
    assert.equal(terminalLinkAt(b, 2, 1, true), undefined);
    assert.equal(terminalLinkAt(b, 3, 1, true)?.path, path);
    assert.equal(terminalLinkAt(b, end, rows.length, true)?.path, path);
    assert.equal(terminalLinkAt(b, end + 1, rows.length, true), undefined);
  }
});

test('changing color at a directory or basename never changes the destination', () => {
  for (const path of ['/Users/developer/notes.md', 'src/lib/view.ts', 'https://example.org/path/file.md']) {
    for (let split = 1; split < path.length; split++) {
      const b = buffer([{ text: path, color: 6, unstyledPrefix: split }], 80);
      const hits = terminalLinksForRow(b, 1, true);
      assert.deepEqual(hits.map(h => h.text), [path], path + ' style change at ' + split);
    }
  }
});

test('after terminal reflow the same link has new hit cells even with cached text', () => {
  const path = '/tmp/project/report.md';
  const b = buffer([{ text: path }], 40);
  assert.equal(terminalLinkAt(b, path.length, 1, true)?.path, path);
  Object.assign(b, buffer([{ text: path.slice(0, 14) }, { text: path.slice(14), wrapped: true }], 14));
  assert.deepEqual(terminalLinkAt(b, 1, 1, true)?.range.end, { x: path.length - 14, y: 2 });
  assert.equal(terminalLinkAt(b, 1, 2, true)?.path, path);
  Object.assign(b, buffer([{ text: path }], 40));
  assert.deepEqual(terminalLinkAt(b, 1, 1, true)?.range.end, { x: path.length, y: 1 });
});

test('a color change after an opening quote keeps the root of a spaced path', () => {
  const path = '/Users/developer/Application Support/report.md';
  const b = buffer([{ text: `See "${path}"`, color: 6, unstyledPrefix: 5 }], 80);
  assert.equal(terminalLinkAt(b, 6, 1, true)?.path, path);
});

test('wrapped logical paths map inclusive ranges across terminal rows', () => {
  const b = buffer([{ text: 'Read ui/src/' }, { text: 'App.ts:12', wrapped: true }], 12);
  const hits = terminalLinksForRow(b, 2, true);
  assert.equal(hits[0].text, 'ui/src/App.ts:12');
  assert.deepEqual(hits[0].range, { start: { x: 6, y: 1 }, end: { x: 9, y: 2 } });
});

test('wide Unicode and surrogate pairs do not shift file ranges', () => {
  const hits = terminalLinksForRow(buffer([{ text: '界😀 src/a.ts' }], 25), 1, true);
  assert.deepEqual(hits[0].range, { start: { x: 6, y: 1 }, end: { x: 13, y: 1 } });
});

test('dot segments preserve filesystem symlink semantics until daemon canonicalization', () => {
  const root = mkdtempSync(join(tmpdir(), 'otto-terminal-links-'));
  try {
    mkdirSync(join(root, 'real', 'deep'), { recursive: true });
    writeFileSync(join(root, 'real', 'target.ts'), 'synthetic fixture');
    symlinkSync(join(root, 'real', 'deep'), join(root, 'link'));
    const requested = joinRoot(root, 'link/../target.ts');
    assert.equal(readFileSync(requested, 'utf8'), 'synthetic fixture');
    const osc = oscTerminalLink(`file://${root}/link/../target.ts`, true)!;
    assert.equal(readFileSync(osc.path!, 'utf8'), 'synthetic fixture');
    const absolute = join(root, 'link') + '/../target.ts';
    assert.deepEqual(candidatePaths(absolute, ['/unrelated']), [absolute]);
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('unquoted rooted path with spaces wins over a misleading relative suffix', () => {
  const path = '/Users/itziklavon/Library/Application Support/Otto/snips/01M311BBDY6KH1PAE81J9PTTY4.png';
  assert.deepEqual(scanTerminalLinks(`  ${path}`).map(h => h.path), [path]);
  assert.deepEqual(scanTerminalLinks('/tmp/report.md and src/foo.ts').map(h => h.path), ['/tmp/report.md', 'src/foo.ts']);
  assert.deepEqual(scanTerminalLinks('~/Application Support/a.json, ./my folder/b.ts').map(h => h.path), ['~/Application Support/a.json', './my folder/b.ts']);
});

test('Codex parenthesized cyan hardwrap retains whole target on either row without linking indent', () => {
  const first = 'installation status (/Users/itziklavon/Library/Logs/Otto/uncommitted-20260921-';
  const b = buffer([{ text: first, color: 6 }, { text: '  corrections/status.md).', color: 6 }], 100);
  for (const row of [1, 2]) {
    const hits = terminalLinksForRow(b, row, true);
    assert.equal(hits.length, 1);
    assert.equal(hits[0].path, '/Users/itziklavon/Library/Logs/Otto/uncommitted-20260921-corrections/status.md');
    assert.equal(hits[0].range.start.y, row);
    assert.equal(hits[0].range.end.y, row);
  }
  assert.equal(terminalLinksForRow(b, 2, true)[0].range.start.x, 3);
  assert.equal(terminalLinksForRow(b, 2, true)[0].range.end.x, 23);
});

test('Claude bold edge-filled relative path joins slash continuation from cursor-addressed next row', () => {
  const prefix = '../../../private/tmp/claude-501/-Users-itziklavon-games-management';
  const first = `Referenced file ${prefix}`;
  const b = buffer([{ text: first, bold: true }, { text: '     /9cb793be/scratchpad/ui-design-spec.md', bold: true }], first.length);
  for (const row of [1, 2]) assert.equal(terminalLinksForRow(b, row, true)[0].path, `${prefix}/9cb793be/scratchpad/ui-design-spec.md`);
  assert.equal(terminalLinksForRow(b, 2, true)[0].range.start.x, 6);
});

test('hardwrap recognition does not combine separate files, styles, or unrelated prose', () => {
  const first = 'Referenced file /tmp/incomplete-';
  for (const rows of [
    [{ text: first, color: 6 }, { text: '  folder/report.md', color: 2 }],
    [{ text: first }, { text: '  folder/report.md' }],
    [{ text: 'Read /tmp/first.md', color: 6 }, { text: '  /other/second.md', color: 6 }],
    [{ text: first, color: 6 }, { text: '  now read folder/report.md', color: 6 }],
  ]) {
    const hits = terminalLinksForRow(buffer(rows, first.length), 2, true);
    assert.ok(hits.every(h => !h.path?.includes('incomplete-') && !h.path?.includes('first.md/')));
  }
});


test('rooted spaced paths stop at sentence punctuation and a subsequent explicit root', () => {
  assert.deepEqual(scanTerminalLinks('/Users/me/Application Support/report.md.').map(h => h.path), ['/Users/me/Application Support/report.md']);
  assert.deepEqual(scanTerminalLinks('/tmp/report.md. Next /tmp/other.ts').map(h => h.path), ['/tmp/report.md', '/tmp/other.ts']);
  assert.deepEqual(scanTerminalLinks('/tmp/cache /other/report.md').map(h => h.path), ['/other/report.md']);
});

test('mixed soft and hard wraps preserve the original absolute prefix on all three rows', () => {
  const b = buffer([{ text: 'See (/Users/name/Library/Log' }, { text: 's/Otto/uncommitted-', wrapped: true }, { text: '  corrections/status.md).' }], 28);
  for (const row of [1, 2, 3]) {
    const hits = terminalLinksForRow(b, row, true);
    assert.equal(hits.length, 1);
    assert.equal(hits[0].path, '/Users/name/Library/Logs/Otto/uncommitted-corrections/status.md');
    assert.equal(hits[0].range.start.y, row);
    assert.equal(hits[0].range.end.y, row);
  }
});


test('painted trailing spaces do not make an incomplete path edge-filled', () => {
  const text = 'Read /tmp/incomplete-' + ' '.repeat(40);
  const hits = terminalLinksForRow(buffer([{text, color:6}, {text:'  folder/report.md',color:6}], text.length), 2, true);
  assert.deepEqual(hits.map(h => h.path), ['folder/report.md']);
});

test('folders printed with a trailing slash are links; version tags and fractions are not', () => {
  const hits = scanTerminalLinks('Saved to marketing/videos/tour/ for v0.2.2 (1.2.3, 1/2, and/or, a/b) see `./out/`.');
  assert.deepEqual(hits.map(h => h.path), ['marketing/videos/tour/', './out/']);
  assert.deepEqual(scanTerminalLinks('tagged v0.2.2 and 1.2.3 at example.com/docs/a.html').map(h => h.path), []);
  assert.deepEqual(scanTerminalLinks('Read marketing/videos/tour.').map(h => h.path), []);
  // A path that wrapped right after a slash is not mistaken for a complete folder.
  const first = 'Referenced file /tmp/incomplete/';
  const hits2 = terminalLinksForRow(buffer([{ text: first, color: 6 }, { text: '  folder/report.md', color: 6 }], first.length), 2, true);
  assert.ok(hits2.some(h => h.path === '/tmp/incomplete/folder/report.md'));
});

test('24-case path-linkification matrix: rejects prose OR-slashes, parses locations, preserves dot-dirs', () => {
  // 1. Intermediate file-ext slash list is NEVER emitted as one bogus path.
  const listHits = scanTerminalLinks('Updated Icon.svelte/VirtualList/Modal/ContextMenu/Toasts/CommandPalette/keys.ts today');
  assert.ok(listHits.every((h) => !h.path?.includes('/')), 'never combine slash-list into one path');
  assert.deepEqual(listHits.map((h) => h.path), ['Icon.svelte', 'keys.ts']);

  // 2-5. Prose OR-slashes, ratios, acronyms, dates are rejected outright.
  for (const prose of [
    'PRAGMA/WAL/statement-cache',
    'EventBus/ws_events',
    'router/pages',
    '4-5/10',
    '0/10',
    'UI/UX',
    'GET/POST',
    '2026/12/03',
  ]) {
    assert.deepEqual(scanTerminalLinks(`See ${prose} here`), [], `must reject ${prose}`);
  }

  // 6-9. Line, col, range, and parenthesized locations.
  const locHits = scanTerminalLinks(
    'crates/otto-server/src/routes/fs.rs:42 ui/src/lib/components/Terminal.svelte:10:5 crates/otto-ide/src/http.rs#L12-L34 src/main.rs(88,12)',
  );
  assert.deepEqual(
    locHits.map((h) => [h.path, h.line, h.endLine, h.col]),
    [
      ['crates/otto-server/src/routes/fs.rs', 42, undefined, undefined],
      ['ui/src/lib/components/Terminal.svelte', 10, undefined, 5],
      ['crates/otto-ide/src/http.rs', 12, 34, undefined],
      ['src/main.rs', 88, undefined, 12],
    ],
  );

  // 10. Git diff a/ and b/ prefixes recognized cleanly.
  const diffHits = scanTerminalLinks('--- a/crates/otto-git/src/local.rs +++ b/crates/otto-git/src/local.rs');
  assert.deepEqual(diffHits.map((h) => h.path), ['a/crates/otto-git/src/local.rs', 'b/crates/otto-git/src/local.rs']);

  // 11. Spaces in rooted path.
  const spaced = '/Users/itziklavon/Library/Application Support/Otto/snips/img.png';
  assert.deepEqual(scanTerminalLinks(`Saved ${spaced} && echo ok`).map((h) => h.path), [spaced]);

  // 12-13. Balanced outer parens and trailing prose punctuation stripped.
  const parenHit = scanTerminalLinks('See (crates/otto-pty/src/lib.rs:15) and crates/otto-pty/src/lib.rs., crates/otto-pty/src/lib.rs; crates/otto-pty/src/lib.rs:');
  assert.deepEqual(parenHit.map((h) => [h.path, h.line]), [
    ['crates/otto-pty/src/lib.rs', 15],
    ['crates/otto-pty/src/lib.rs', undefined],
    ['crates/otto-pty/src/lib.rs', undefined],
    ['crates/otto-pty/src/lib.rs', undefined],
  ]);

  // 14. foo.ts/bar.ts splits into separate file candidates, never one combined path.
  const pair = scanTerminalLinks('Check foo.ts/bar.ts');
  assert.deepEqual(pair.map((h) => h.path), ['foo.ts', 'bar.ts']);

  // 15. Dot-directory exceptions preserved.
  const dotDirs = scanTerminalLinks('Edit .github/workflows/ci.yml and My.app/Contents/Info.plist');
  assert.deepEqual(dotDirs.map((h) => h.path), ['.github/workflows/ci.yml', 'My.app/Contents/Info.plist']);
});

test('style-boundary slash splitting separates adjacent styled tokens in terminal buffer', () => {
  // Simulate Claude/Codex rendering `Icon.svelte` (color 6) + `/` (default) + `keys.ts` (color 6).
  const styledBuffer = {
    length: 1,
    getLine(y: number) {
      if (y !== 0) return undefined;
      const runs: { text: string; color: number }[] = [
        { text: 'Check ', color: 0 },
        { text: 'Icon.svelte', color: 6 },
        { text: '/', color: 0 },
        { text: 'VirtualList', color: 6 },
        { text: '/', color: 0 },
        { text: 'keys.ts', color: 6 },
      ];
      const cells: { getChars(): string; getWidth(): number; getFgColorMode(): number; getFgColor(): number }[] = [];
      for (const r of runs) {
        for (const ch of r.text) {
          cells.push({
            getChars: () => ch,
            getWidth: () => 1,
            getFgColorMode: () => (r.color ? 1 : 0),
            getFgColor: () => r.color,
          });
        }
      }
      return { isWrapped: false, length: cells.length, getCell: (x: number) => cells[x] };
    },
  };
  const hits = terminalLinksForRow(styledBuffer, 1, true);
  assert.deepEqual(hits.map((h) => h.path), ['Icon.svelte', 'keys.ts']);
  assert.deepEqual(hits[0].range, { start: { x: 7, y: 1 }, end: { x: 17, y: 1 } });
  assert.deepEqual(hits[1].range, { start: { x: 31, y: 1 }, end: { x: 37, y: 1 } });
});

test('a wide character at the wrap boundary preserves file and URL targets on both rows', async (t) => {
  const { Terminal } = createRequire(import.meta.url)('@xterm/xterm') as typeof import('@xterm/xterm');
  const term = new Terminal({cols: 8, rows: 6, allowProposedApi: true});
  t.after(() => term.dispose());
  for (const target of ['src/foo界.ts', '/ab/foo界.ts', 'https://ex.org/界.ts', '"/ab/foo 界.ts"']) {
    term.reset();
    await new Promise<void>(done => term.write(target, done));
    const lastRow = term.buffer.active.cursorY + 1;
    const expected = target.replaceAll('"', '');
    for (let row = 1; row <= lastRow; row++) {
      assert.equal(terminalLinkAt(term.buffer.active, 2, row, true)?.text, expected);
    }
  }
});

test('repainting only an interior cell style invalidates a hard-wrapped link on both rows', () => {
  const b = buffer([{text: '/tmp/a-', color: 6}, {text: '  v.ts', color: 6}], 8);
  for (const row of [1, 2]) assert.equal(terminalLinksForRow(b, row, true)[0]?.path, '/tmp/a-v.ts');
  const getLine = b.getLine.bind(b);
  b.getLine = (i) => {
    const line = getLine(i);
    if (line && i === 0) line.getCell(2).getFgColor = () => 3;
    return line;
  };
  for (const row of [1, 2]) assert.ok(terminalLinksForRow(b, row, true).every(h => h.path !== '/tmp/a-v.ts'));
});

test('addresses of local files, home variables and markdown labels name the file', () => {
  const paths = (text: string, weak = false) => scanTerminalLinks(text, true, weak).map((h) => [h.path ?? h.text, h.line]);
  assert.deepEqual(paths('open file:///tmp/My%20App/a.md#L3, or vscode://file/work/b.ts:12:4.'), [['/tmp/My App/a.md', 3], ['/work/b.ts', 12]]);
  assert.deepEqual(paths('file://studio.local/work/a.ts file://build.example.com/work/b.ts'), [['/work/a.ts', undefined]]);
  assert.deepEqual(paths('$HOME/notes/a.md and ${HOME}/b.md'), [['~/notes/a.md', undefined], ['~/b.md', undefined]]);
  const [label, target] = scanTerminalLinks('see [the plan](docs/plan.md:7) now');
  assert.deepEqual([label.start, label.end, label.path, label.line], [5, 13, 'docs/plan.md', 7]);
  assert.equal(target.path, 'docs/plan.md');
  const site = scanTerminalLinks('[docs](https://example.com/a)');
  assert.deepEqual(site.map((h) => [h.kind, h.text]), [['url', 'https://example.com/a'], ['url', 'https://example.com/a']]);
});

test('a list in braces is one link per name', () => {
  const text = 'edit crates/core/src/{lib.rs, held.rs} and ui/App.{svelte,ts}';
  const hits = scanTerminalLinks(text);
  assert.deepEqual(hits.map((h) => [text.slice(h.start, h.end), h.path]), [
    ['lib.rs', 'crates/core/src/lib.rs'], ['held.rs', 'crates/core/src/held.rs'], ['svelte', 'ui/App.svelte'], ['ts', 'ui/App.ts'],
  ]);
  assert.deepEqual(scanTerminalLinks('const {a, b} = x; fn() {return}', true, true), []);
});

test('words about lines count as the location', () => {
  const at = (text: string) => scanTerminalLinks(text).map((h) => [h.path, h.line, h.endLine]);
  assert.deepEqual(at('File "tools/run.py", line 12, in main'), [['tools/run.py', 12, undefined]]);
  assert.deepEqual(at('src/a.rs (lines 3-9) and src/b.rs line 4'), [['src/a.rs', 3, 9], ['src/b.rs', 4, undefined]]);
  assert.deepEqual(at('src/a.rs has 20 lines'), [['src/a.rs', undefined, undefined]]);
});

test('only what may be a path is returned as weak, and never without asking for it', () => {
  const text = '/ Name.svelte, …/lib/Icon.svelte, app/[id]/page.tsx, /apps/cbo/src, .tool-versions, v1.2.3, 1/2, e.g. this';
  assert.deepEqual(scanTerminalLinks(text).map((h) => h.path), ['Name.svelte']);
  const weak = scanTerminalLinks(text, true, true).filter((h) => h.weak).map((h) => h.path);
  assert.deepEqual(weak, ['…/lib/Icon.svelte', 'app/[id]/page.tsx', '/apps/cbo/src', '.tool-versions']);
  assert.deepEqual(scanTerminalLinks('~/go/src/bitbucket.org/team/x/main.go and go.mod').map((h) => h.path), ['~/go/src/bitbucket.org/team/x/main.go', 'go.mod']);
});
