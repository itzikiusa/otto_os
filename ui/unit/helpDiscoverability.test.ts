import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { SIDEBAR_MODULES } from '../src/lib/sidebar.ts';
import { parseFilmManifest, parseSection } from '../src/modules/help/guide.ts';

const SECTIONS_DIR = new URL('../src/modules/help/sections/', import.meta.url).pathname;

function loadAllSections() {
  const files = readdirSync(SECTIONS_DIR).filter((f) => f.endsWith('.md')).sort();
  const byId = new Map<string, { file: string; raw: string; route?: string; title: string }>();
  for (const file of files) {
    const raw = readFileSync(join(SECTIONS_DIR, file), 'utf8');
    const parsed = parseSection(`./sections/${file}`, raw);
    assert.ok(parsed, `${file} parses with valid frontmatter`);
    assert.ok(!byId.has(parsed.id), `duplicate guide ID in ${file}`);
    byId.set(parsed.id, { file, raw, route: parsed.route, title: parsed.title });
  }
  return byId;
}

test('F7: every built-in sidebar module and tour chapter has a guide', () => {
  const guides = loadAllSections();
  for (const { id, label } of SIDEBAR_MODULES) {
    assert.equal(guides.get(id)?.route, id, `${label} needs a guide linking to ${id}`);
  }
  const film = parseFilmManifest(JSON.parse(readFileSync(new URL('../src/lib/walkthroughs/film.json', import.meta.url), 'utf8')));
  assert.ok(film);
  for (const chapter of film.chapters) assert.ok(guides.has(chapter.section), chapter.title);
  for (const id of ['ci', 'containers']) {
    assert.equal(guides.get(id)?.title, SIDEBAR_MODULES.find(module => module.id === id)?.label);
  }
});

test('F7: every #/walkthroughs/<id> deep link across all Help guides resolves to an existing guide', () => {
  const sections = loadAllSections();
  const broken: string[] = [];
  for (const [id, { file, raw }] of sections) {
    for (const m of raw.matchAll(/\(#\/walkthroughs\/([a-z0-9-]+)\)/g)) {
      const target = m[1];
      if (!sections.has(target)) broken.push(`${file} (${id}) -> #/walkthroughs/${target}`);
    }
  }
  assert.deepEqual(broken, [], `broken Help links: ${broken.join(', ')}`);
});

test('F7: Help guides unify project/workspace/session/thread/report/group/occurrence/review-state copy and entry points', () => {
  const sections = loadAllSections();
  const gettingStarted = sections.get('getting-started')!.raw;
  for (const term of ['## Shared terms', '**Workspace**', '**Project**', '**Session vs Thread**', 'occurrences', 'review states', 'Dismiss', 'New connection', 'Scan now', 'Back to IDE']) {
    assert.ok(gettingStarted.includes(term), `getting-started.md includes ${term}`);
  }

  const agents = sections.get('agents')!.raw;
  assert.ok(!agents.includes('switch the pane to **Chat**'), 'agents.md does not advertise removed per-pane Chat view');
  assert.ok(agents.includes('(#/walkthroughs/threads)'), 'agents.md links to Threads');
  assert.ok(agents.includes('**Dismiss**'), 'agents.md documents skipping the first-run checklist');

  const home = sections.get('home')!.raw;
  assert.ok(!home.includes('**Running:**'), 'home.md uses Working instead of stale Running label');
  for (const phrase of ['**Now:**', '**Working, Next and Limits:**', '**Updates & Snoozed:**', '**Recent & Continue:**', '**Catch up (on-demand):**', '**Timeline (on-demand):**', '**PR review queue:**', '**Workflows:**']) {
    assert.ok(home.includes(phrase), `home.md documents ${phrase}`);
  }

  const ide = sections.get('ide')!.raw;
  for (const term of ['**Preview Go Mod Tidy…**', '**Go Mod Tidy**', '`go.sum`', 'saved report', 'imported report', '**Security**', '**Scan now**', '**Back to IDE**', '**Report:**', '**Group vs occurrence:**', '**Review states:**', '**In progress**', '**Not relevant**', '**False positive**', '**Confirmed**', '**Accepted risk**', '**Duplicate**', '(#/walkthroughs/threads)']) {
    assert.ok(ide.includes(term), `ide.md includes ${term}`);
  }

  const connections = sections.get('connections')!.raw;
  assert.ok(connections.includes('Click or tap a row once to open it'), 'connections.md explains Quick open');
  assert.ok(connections.includes('info button to inspect'), 'connections.md shows how to inspect without connecting');
  assert.ok(!connections.includes('Double-click, press'), 'connections.md removes stale double-click guidance');
});
