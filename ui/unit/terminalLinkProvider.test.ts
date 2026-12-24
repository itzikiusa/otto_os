import test from 'node:test';
import assert from 'node:assert/strict';
import { chooseLinks, createLinkProvider, type KnownPath, type RowLink } from '../src/lib/components/terminalLinkProvider.ts';
import { scanTerminalLinks, terminalLinksForRow, type TerminalBufferLink } from '../src/lib/components/terminalLinks.ts';
import type { BatchResolveResult } from '../src/lib/pathLinks/resolve.ts';

const row = (text: string): TerminalBufferLink[] =>
  scanTerminalLinks(text, true, true).map((h) => ({ ...h, range: { start: { x: h.start + 1, y: 1 }, end: { x: h.end, y: 1 } } }));
const found = (paths: Record<string, string | string[]>): KnownPath => (path) => {
  const hit = paths[path];
  const all = Array.isArray(hit) ? hit : undefined;
  return hit
    ? { candidate: path, exists: true, path: all ? all[0] : (hit as string), is_dir: false, matches: all }
    : { candidate: path, exists: false, is_dir: false };
};
const shown = (links: RowLink[]) => links.map((l) => [l.text, l.resolvedPath]);

test('a path that exists nowhere is not marked, one without an answer is', () => {
  const hits = row('Read src/a.ts and src/gone.ts, see https://x.io');
  assert.deepEqual(shown(chooseLinks(hits, found({ 'src/a.ts': '/w/src/a.ts' }))), [['src/a.ts', '/w/src/a.ts'], ['https://x.io', undefined]]);
  assert.deepEqual(shown(chooseLinks(hits, () => null)), [['src/a.ts', undefined], ['src/gone.ts', undefined], ['https://x.io', undefined]]);
});

test('folders and files without an ending are marked once they are known to exist', () => {
  const hits = row('Look in packages/ui, tests/latency or scripts/shared-cargo and/or nothing');
  assert.deepEqual(chooseLinks(hits, () => null), []);
  assert.deepEqual(shown(chooseLinks(hits, found({ 'packages/ui': '/w/packages/ui', 'scripts/shared-cargo': '/w/s' }))), [['packages/ui', '/w/packages/ui'], ['scripts/shared-cargo', '/w/s']]);
});

test('of overlapping readings the longest that exists wins', () => {
  const text = '/Users/me/Desktop/Screenshot 2026-12-01 at 10.02.png';
  assert.deepEqual(shown(chooseLinks(row(text), found({ [text]: text, '/Users/me/Desktop/Screenshot': '/x' }))), [[text, text]]);
  assert.deepEqual(shown(chooseLinks(row('./services has main.go'), found({ './services': '/w/services', 'main.go': '/w/main.go' }))), [['./services', '/w/services'], ['main.go', '/w/main.go']]);
});

test('every match of an ambiguous name travels with the link', () => {
  const [link] = chooseLinks(row('see mod.rs:4'), found({ 'mod.rs': ['/w/a/mod.rs', '/w/b/mod.rs'] }));
  assert.deepEqual(link.matches, ['/w/a/mod.rs', '/w/b/mod.rs']);
  assert.equal(link.line, 4);
});

test('a path wrapped by the program without any styling is joined when the whole exists', () => {
  const rows = ['  Wrote /work/app/docs/reports/2026-12-24-termi', '  nal-links.md for you'];
  const cols = rows[0].length;
  const buffer = {
    length: 2,
    getLine: (y: number) => rows[y] === undefined ? undefined : {
      isWrapped: false, length: cols,
      getCell: (x: number) => ({ getChars: () => rows[y][x] ?? '', getWidth: () => 1 }),
    },
  };
  const whole = '/work/app/docs/reports/2026-12-24-terminal-links.md';
  for (const y of [1, 2]) {
    const hits = terminalLinksForRow(buffer, y, true, true);
    assert.deepEqual(chooseLinks(hits, found({ [whole]: whole })).map((l) => l.resolvedPath), [whole], 'row ' + y);
    assert.deepEqual(chooseLinks(hits, found({})), []);
  }
});

test('the row waits for the answer, asks once, and does not add requests to a flood', async () => {
  const answers = new Map<string, BatchResolveResult>();
  const asked: string[][] = [];
  let busy = false;
  const provider = createLinkProvider({
    hits: () => row('src/a.ts packages/ui'),
    known: (p) => answers.get(p) ?? null,
    verify: async (paths) => {
      asked.push(paths);
      for (const p of paths) answers.set(p, { candidate: p, exists: p === 'packages/ui', path: '/w/' + p, is_dir: true });
    },
    busy: () => busy,
    handlers: () => ({ activate() {} }),
  });
  const ask = () => new Promise<string[]>((done) => provider.provideLinks(1, (links) => done((links ?? []).map((l) => l.text))));
  busy = true;
  assert.deepEqual(await ask(), ['src/a.ts'], 'unverified but certain');
  assert.deepEqual(asked, []);
  busy = false;
  assert.deepEqual(await ask(), ['packages/ui']);
  assert.deepEqual(await ask(), ['packages/ui']);
  assert.deepEqual(asked, [['src/a.ts', 'packages/ui']]);
});
