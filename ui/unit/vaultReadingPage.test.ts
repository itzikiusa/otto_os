// The Vault's reading page: the facts line under the title, the outline beside
// the note, its links, and the full card's remembered state.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const src = (p: string) => new URL(`../src/modules/vault/${p}`, import.meta.url);
const NOW = Date.parse('2026-12-23T12:00:00Z');

function memory(seed: Record<string, string> = {}) {
  const m = new Map(Object.entries(seed));
  return { m, storage: { lsGet: (k: string) => m.get(k) ?? null, lsSet: (k: string, v: string) => void m.set(k, v) } };
}
const facts = loadSource(src('noteFacts.ts'), {}, {}, { relative: true });
const outline = loadSource(src('noteOutline.ts'), {
  '../../lib/render/markdown': { slugifyHeading: (t: string) => t.toLowerCase().replace(/\s+/g, '-') },
});
const links = loadSource(src('noteLinks.ts'), {});
const template = loadSource(src('okfTemplate.ts'), {});
const json = (v: unknown) => JSON.parse(JSON.stringify(v));

test('a typed note says its kind, tags, verification, date and what it lacks', () => {
  const meta = { tags: ['auth', 'jwt', 'auth'], frontmatter: { generated: { by: 'process:docs', at: '2026-07-10T12:00:00Z' } } };
  const model = { label: 'Service', sections: [{ label: 'Purpose', present: true }, { label: 'Owners', present: false }, { label: 'Failure modes', present: false }] };
  const f = facts.noteFacts(meta, model, NOW);
  assert.deepEqual([f.kind, json(f.tags), f.tier, f.missing], ['Service', ['auth', 'jwt'], 'Unverified', 2]);
  assert.match(f.updated, /10/);
  assert.equal(facts.hasFacts(f), true);
});

test('status and owner join the line when the note has them, whatever its kind', () => {
  const line = (frontmatter: unknown, model: unknown = null) => json(facts.factParts(facts.noteFacts({ tags: [], frontmatter }, model, NOW)).map((p: any) => p.text));
  assert.deepEqual(line({ status: 'in_review', owner: 'Payments' }), ['In review', 'Owned by Payments']);
  assert.deepEqual(line({ Lifecycle: 'active', owners: ['Payments', 'Platform'] }), ['Active', 'Owned by Payments and Platform']);
  assert.deepEqual(line({ team: 'Core' }, { label: 'Service', sections: [{ label: 'Purpose', present: false }] }), ['Owned by Core', 'Unverified', '1 section missing']);
  assert.deepEqual(line({ status: ' ', owner: '' }), []);
  const many = facts.factParts(facts.noteFacts({ tags: [], frontmatter: { owners: 'A, B, C' } }, null, NOW))[0];
  assert.deepEqual([many.text, many.title], ['Owned by A and 2 more', 'Owned by A, B, C']);
  assert.equal(facts.hasFacts(facts.noteFacts({ tags: [], frontmatter: { status: 'draft' } }, null, NOW)), true);
});

test('a narrow line drops tags first, then the date; the status goes last and the kind never', () => {
  const f = facts.noteFacts(
    { tags: ['a', 'b'], frontmatter: { status: 'active', owner: 'Core', timestamp: '2026-07-10T12:00:00Z' } },
    { label: 'Service', sections: [{ label: 'Purpose', present: false }] }, NOW);
  const parts = facts.factParts(f);
  const names = ['kind', '#a', '#b', ...parts.map((p: any) => p.key)];
  assert.deepEqual(names, ['kind', '#a', '#b', 'status', 'owner', 'tier', 'updated', 'missing']);
  const ranks = facts.factRanks(f, parts);
  const kept = (room: number) => { const k = facts.fitFacts(names.map(() => 10), ranks, room); return names.filter((_, i) => k[i]); };
  assert.deepEqual(kept(80), names);
  assert.deepEqual(kept(79.6), names, 'rounding is not an overflow');
  assert.deepEqual(kept(70), names.filter((n) => n !== '#b'));
  assert.deepEqual(kept(50), ['kind', 'status', 'owner', 'tier', 'missing']);
  assert.deepEqual(kept(30), ['kind', 'status', 'owner']);
  assert.deepEqual(kept(20), ['kind', 'status']);
  assert.deepEqual(kept(1), ['kind']);
  // A plain note has no kind to keep.
  assert.deepEqual(json(facts.factRanks({ ...f, kind: null }, parts)).length, names.length - 1);
});

test('a plain note with nothing to say has no facts line', () => {
  const f = facts.noteFacts({ tags: [], frontmatter: null }, null, NOW);
  assert.deepEqual([f.kind, f.tier, f.updated, f.missing], [null, null, '', 0]);
  assert.equal(facts.hasFacts(f), false);
  assert.equal(facts.hasFacts(facts.noteFacts({ tags: ['x'], frontmatter: {} }, null, NOW)), true);
});

test('a date is a local day; the year shows only when it is another one', () => {
  assert.match(facts.shortDay('2026-07-10', NOW), /10/);
  assert.doesNotMatch(facts.shortDay('2026-07-10', NOW), /2026/);
  assert.match(facts.shortDay('2024-07-10', NOW), /2024/);
  assert.equal(facts.shortDay('', NOW), '');
  assert.equal(facts.shortDay('last week', NOW), '');
});

test('the facts sit after the first heading, and nothing of the note is lost', () => {
  const html = '<h1 id="h-auth">Auth <em>service</em></h1><p>Body</p><h1>Again</h1>';
  const cut = facts.splitAfterTitle(html);
  assert.equal(cut.title, '<h1 id="h-auth">Auth <em>service</em></h1>');
  assert.equal(cut.title + cut.rest, html);
  const untitled = '<p>Intro</p><h1>Later</h1>';
  assert.deepEqual(json(facts.splitAfterTitle(untitled)), { title: '', rest: untitled });
});

test('the title always shows once: drawn, unless the first heading says the same', () => {
  const drawn = (title: string, ...headings: [number, string][]) => facts.drawnTitle({ title, headings: headings.map(([level, text]) => ({ level, text })) });
  assert.equal(drawn('Auth'), 'Auth', 'no headings at all');
  assert.equal(drawn('Auth', [2, 'Purpose']), 'Auth');
  assert.equal(drawn('Auth', [1, 'Auth'], [2, 'Purpose']), '');
  assert.equal(drawn('Auth API', [1, '**auth**  `API`']), '', 'the same words, marked up');
  assert.equal(drawn('Auth', [1, 'Overview'], [1, 'Auth']), 'Auth', 'only the first heading counts');
});

test('a note from Otto\'s own template shows its title, and "Overview" is a section of it', () => {
  const raw: string = template.okfConceptTemplate('Service', 'Billing API', 'human:me', new Date(NOW));
  const title = JSON.parse(/^title: (.*)$/m.exec(raw)![1]);
  const headings = [...raw.matchAll(/^(#+) (.*)$/gm)].map((m) => ({ level: m[1].length, text: m[2] }));
  assert.deepEqual([title, headings], ['Billing API', [{ level: 1, text: 'Overview' }]]);
  const meta = { title, headings };
  assert.equal(facts.drawnTitle(meta), 'Billing API');
  assert.deepEqual(json(outline.pageRows(outline.outlineRows(headings), facts.headingIsTitle(meta)).map((r: any) => r.text)), ['Overview']);
});

test('the outline numbers repeated headings and leaves the title out of the margin', () => {
  const rows = outline.outlineRows([{ level: 1, text: 'Auth' }, { level: 2, text: 'Notes' }, { level: 2, text: 'Notes' }]);
  assert.deepEqual(json(rows.map((r: any) => [r.id, r.occ])), [['h-auth', 0], ['h-notes', 0], ['h-notes--2', 1]]);
  assert.equal(outline.pageRows(rows, false).length, 3, 'a first heading that is not the title is a row');
  const beside = outline.pageRows(rows, true);
  assert.deepEqual(json(beside.map((r: any) => r.id)), ['h-notes', 'h-notes--2']);
  assert.equal(outline.activeRow(beside, 'h-notes--2'), 'h-notes--2');
  assert.equal(outline.activeRow(beside, 'h-auth'), 'h-notes', 'above the first row, the first row');
  assert.equal(outline.activeRow([], 'h-auth'), '');
});

test('links list each target once, missing ones too', () => {
  const link = (raw_target: string, dst_path: string | null, alias: string | null = null) => ({ raw_target, dst_path, alias });
  const out = links.uniqueOutgoing([link('ops/a', 'ops/a.md'), link('a', 'ops/a.md', 'A'), link('gone', null), link('gone', null)]);
  assert.equal(out.length, 2);
  assert.equal(links.linkLabel(link('ops/a.md', 'ops/a.md')), 'a');
  assert.equal(links.linkLabel(link('ops/a.md', 'ops/a.md', 'The A')), 'The A');
});

test('the card is closed until asked, per note or for good, and an old choice still loads', () => {
  const card = (seed?: Record<string, string>) => {
    const { m, storage } = memory(seed);
    return { m, c: new (loadSource(src('noteCard.svelte.ts'), { '../../lib/storage': storage }).NoteCard)() };
  };
  const { c, m } = card();
  assert.equal(c.isOpen('1:a.md'), false);
  c.flip('1:a.md');
  assert.deepEqual([c.isOpen('1:a.md'), c.isOpen('1:b.md')], [true, false]);
  assert.equal(m.size, 0, 'one note is not a preference');
  c.flip('1:a.md');
  c.remember('1:a.md');
  assert.deepEqual([c.isOpen('1:a.md'), c.isOpen('1:b.md'), m.get('otto.vault.structuredView')], [true, true, 'on']);
  assert.equal(card({ 'otto.vault.structuredView': 'on' }).c.isOpen('1:z.md'), true);
  assert.equal(card({ 'otto.vault.structuredView': 'off' }).c.isOpen('1:z.md'), false);
});
