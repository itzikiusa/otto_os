import { test } from 'node:test';
import assert from 'node:assert/strict';
import { globSync, readFileSync } from 'node:fs';

const src = (p: string): string => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');

test('there is one SearchSelect, and every caller uses it', () => {
  const root = new URL('../src/', import.meta.url).pathname;
  assert.deepEqual(globSync('**/SearchSelect.svelte', { cwd: root }), ['lib/pick/SearchSelect.svelte']);
});

test('buttons that open a picker menu say whether it is open', () => {
  for (const file of ['lib/pick/SearchSelect.svelte', 'modules/aws/PickButton.svelte']) {
    const s = src(file);
    assert.match(s, /aria-expanded=\{expanded\}/, file);
    // Bound to THIS button's menu, not to any open menu.
    assert.match(s, /const expanded = \$derived\(ctxMenu\.open && seq === ctxMenu\.seq\)/, file);
    assert.match(s, /seq = ctxMenu\.seq;/, file);
  }
});
