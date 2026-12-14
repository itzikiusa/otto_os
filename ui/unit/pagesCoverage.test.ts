// The e2e page sweeps (pages / theme / rtl specs) iterate `PAGES` from
// e2e/helpers.ts, so a sidebar module missing from that list silently never
// gets the axe, RTL-overflow or light/dark checks (Workbench shipped that way).
// helpers.ts imports Playwright + axe, so PAGES is read as source text.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { SIDEBAR_MODULES } from '../src/lib/sidebar.ts';

/** Sidebar modules deliberately NOT in PAGES, as `id: 'reason'` (none today —
 *  every module, including Connections, has its own sweep entry). */
const EXEMPT: Record<string, string> = {};

function pageIds(): string[] {
  const src = readFileSync(join(import.meta.dirname, '..', 'e2e', 'helpers.ts'), 'utf8');
  const start = src.indexOf('export const PAGES = [');
  assert.ok(start >= 0, 'e2e/helpers.ts no longer exports `PAGES = [` — update this guard');
  const body = src.slice(start, src.indexOf('] as const', start));
  return [...body.matchAll(/^\s*'([^']+)',/gm)].map((m) => m[1]);
}

test('every sidebar module is swept by the e2e page lists (or exempted with a reason)', () => {
  const pages = new Set(pageIds());
  assert.ok(pages.size > 10, `parsed only ${pages.size} PAGES entries — the parser is stale`);
  const missing = SIDEBAR_MODULES.map((m) => m.id).filter((id) => !pages.has(id) && !(id in EXEMPT));
  assert.deepEqual(missing, [], 'add these ids to PAGES in e2e/helpers.ts, or to EXEMPT here with a reason');
});

test('the sweeps exercise sidebar landing routes as well as saved module ids', () => {
  const pages = pageIds();
  const missing = SIDEBAR_MODULES.flatMap(({ home }) => home && !pages.includes(home) ? [home] : []);
  assert.deepEqual(missing, [], 'add the sidebar landing routes to PAGES in e2e/helpers.ts');
});

test('the exemption list names only real sidebar modules that PAGES lacks', () => {
  const ids = new Set(SIDEBAR_MODULES.map((m) => m.id));
  const pages = new Set(pageIds());
  for (const id of Object.keys(EXEMPT)) {
    assert.ok(ids.has(id), `EXEMPT names '${id}', which is not a sidebar module any more`);
    assert.ok(!pages.has(id), `'${id}' is in PAGES now — drop its exemption`);
  }
});

test('swept routes reject every serious axe rule including the whiteboard redirect', () => {
  const base = JSON.parse(readFileSync(new URL('../e2e/a11y-baseline.json', import.meta.url), 'utf8'));
  for (const id of [...pageIds(), 'design/studio/whiteboard', 'settings/appearance', 'settings/users']) {
    assert.deepEqual(base[id], [], 'verify both themes with axe before adding ' + id);
  }
});

test('a recording cannot widen the baseline or partially apply a rejected update', t => {
  const root = mkdtempSync(join(tmpdir(), 'otto-axe-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const dir of ['scripts', 'test-results', 'e2e']) mkdirSync(join(root, dir));
  const script = join(root, 'scripts/a11y-baseline.mjs');
  copyFileSync(new URL('../scripts/a11y-baseline.mjs', import.meta.url), script);
  const baseline = join(root, 'e2e/a11y-baseline.json');
  const original = { api: [], home: ['label-content-name-mismatch'] };
  writeFileSync(baseline, JSON.stringify(original));
  const record = (key: string, serious: string[]) => {
    writeFileSync(join(root, 'test-results/a11y-record.jsonl'), [
      { key: 'home', serious: [] },
      { key, serious },
    ].map(row => JSON.stringify(row)).join('\n'));
    return spawnSync(process.execPath, [script], { encoding: 'utf8' });
  };
  for (const key of ['api', 'new-page']) {
    const result = record(key, ['color-contrast']);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /refusing new serious violations/);
    assert.deepEqual(JSON.parse(readFileSync(baseline, 'utf8')), original);
  }
  const clean = record('new-page', []);
  assert.equal(clean.status, 0, clean.stderr);
  assert.deepEqual(JSON.parse(readFileSync(baseline, 'utf8')), { home: [], api: [], 'new-page': [] });
});
