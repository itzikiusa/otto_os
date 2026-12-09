import { test } from 'node:test';
import assert from 'node:assert/strict';
import { wipRowNav } from '../src/modules/git/wip/wipRowNav.ts';

// G-089: s stages / x discards the focused row from either of its controls,
// and the arrows work from the checkbox where focus lands after a stage.

type El = { cls: string[]; attrs: Record<string, string>; kids: El[]; parent?: El; clicks: number; focused?: boolean; dataset: Record<string, string> };
const el = (cls: string, attrs: Record<string, string> = {}, kids: El[] = []): El => {
  const e: El = { cls: cls.split(' '), attrs, kids, clicks: 0, dataset: {} };
  if (attrs['data-wp-nav']) e.dataset.wpNav = attrs['data-wp-nav'];
  for (const k of kids) k.parent = e;
  return e;
};
const matches = (e: El, sel: string): boolean => sel.split(',').some((s) => {
  s = s.trim();
  if (s.startsWith('[')) return s.slice(1, -1) in e.attrs;
  const [tag, c] = s.includes('.') ? s.split('.') : ['', s];
  return e.cls.includes(c) && (!tag || e.attrs.tag === tag);
});
const all = (e: El, sel: string): El[] => e.kids.flatMap((k) => [...(matches(k, sel) ? [k] : []), ...all(k, sel)]);
const wrapped = new WeakMap<El, any>();
function dom(e: El): any {
  if (!wrapped.has(e)) wrapped.set(e, {
    _el: e,
    closest: (sel: string) => { for (let p: El | undefined = e; p; p = p.parent) if (matches(p, sel)) return dom(p); return null; },
    querySelector: (sel: string) => { const f = all(e, sel)[0]; return f ? dom(f) : null; },
    querySelectorAll: (sel: string) => all(e, sel).map(dom),
    click: () => void e.clicks++,
    focus: () => void (e.focused = true),
    scrollIntoView: () => {},
    classList: { contains: (c: string) => e.cls.includes(c) },
    getAttribute: (a: string) => e.attrs[a] ?? null,
    dataset: e.dataset,
  });
  return wrapped.get(e);
}
const row = (path: string) => el('wp-file', {}, [el('wp-check', { tag: 'input' }), el('wp-name', { 'data-wp-nav': `f:${path}` }), el('wp-discard')]);

function setup() {
  const rows = [row('a.ts'), row('b.ts')];
  const root = el('wp-scroll', {}, [el('wp-section', { 'data-wp-section': 'unstaged' }, rows)]);
  let onKey!: (e: unknown) => void;
  (globalThis as any).getComputedStyle = () => ({ direction: 'ltr' });
  const host = { ...dom(root), addEventListener: (_: string, f: (e: unknown) => void) => (onKey = f), removeEventListener: () => {} };
  wipRowNav(() => false, () => {})(host as never);
  const press = (target: El, key: string) => { let prevented = false; onKey({ key, target: dom(target), preventDefault: () => (prevented = true) }); return prevented; };
  return { rows, press };
}

test('s stages the focused row from its name or its checkbox; x asks to discard', () => {
  const { rows, press } = setup();
  assert.ok(press(rows[0].kids[1], 's'));
  assert.equal(rows[0].kids[0].clicks, 1, 'the checkbox was clicked (one /stage)');
  press(rows[1].kids[0], 's');
  assert.equal(rows[1].kids[0].clicks, 1, 'from the checkbox too');
  press(rows[0].kids[0], 'x');
  assert.equal(rows[0].kids[2].clicks, 1, 'discard asks (its confirm)');
});

test('the arrows move on from the checkbox where focus lands after a stage', () => {
  const { rows, press } = setup();
  assert.ok(press(rows[0].kids[0], 'ArrowDown'));
  assert.equal(rows[1].kids[1].focused, true);
});

test('/ focuses the Changes filter when the list shows one (G-095)', () => {
  const filter = el('wp-filter');
  const rows = [row('a.ts')];
  const panel = el('wip-panel', {}, [filter, el('wp-scroll', {}, [el('wp-section', { 'data-wp-section': 'unstaged' }, rows)])]);
  let onKey!: (e: unknown) => void;
  (globalThis as any).getComputedStyle = () => ({ direction: 'ltr' });
  const host = { ...dom(panel.kids[1]), addEventListener: (_: string, f: (e: unknown) => void) => (onKey = f), removeEventListener: () => {} };
  wipRowNav(() => false, () => {})(host as never);
  onKey({ key: '/', target: dom(rows[0].kids[1]), preventDefault() {} });
  assert.equal(filter.focused, true);
});
