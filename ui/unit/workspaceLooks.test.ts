import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { workspaceLooks, workspaceLook, savedRail, railKey, isTopNavigation } from '../src/lib/workspaceLooks.ts';
import { contrast, mixSrgb, parseHex } from '../src/lib/ambient.ts';

test('all ten layouts are selectable and switching preserves a customized Atlas navigator', () => {
  assert.equal(new Set(workspaceLooks.map((x) => x.id)).size, 10);
  assert.equal(new Set(workspaceLooks.map(railKey)).size, 10);
  assert.equal(workspaceLook(null).id, 'atlas');
  assert.equal(workspaceLook('corrupt').id, 'atlas');
  for (const look of workspaceLooks) {
    assert.equal(workspaceLook(look.id), look);
    assert.equal(savedRail(look, () => null), look.id === 'atlas');
    assert.equal(savedRail(look, (key) => key === 'otto_rail_expanded' ? '0' : null), false);
    if (isTopNavigation(look)) assert.equal(savedRail(look, () => '1'), true);
  }
});

const css = readFileSync(new URL('../src/lib/tokens.css', import.meta.url), 'utf8');
for (const look of workspaceLooks) {
  if (look.id === 'atlas' || look.id === 'prism') continue; // use the shared native surfaces
  for (const mode of ['light', 'dark']) {
    test(`${look.name} ${mode} text remains readable on surfaces and selections`, () => {
      const body = css.split(`[data-palette="${look.id}"][data-scheme="${mode}"] {`)[1]?.split('}')[0];
      assert.ok(body);
      const read = (name: string) => {
        const color = parseHex(body.split(`--${name}: `)[1].split(';')[0]);
        assert.ok(color);
        return color;
      };
      const accent = parseHex(mode === 'dark' ? look.darkAccent : look.accent)!;
      for (const ground of ['bg', 'bg-sidebar', 'surface', 'surface-2', 'surface-3']) {
        assert.ok(contrast(accent, read(ground)) >= 3, `indicator on ${ground}`);
        for (const fg of ['text', 'text-dim']) {
          for (const opacity of [0, 0.14, 0.22]) {
            const ratio = contrast(read(fg), mixSrgb(accent, read(ground), opacity));
            assert.ok(ratio >= 4.5, `${fg} on ${ground} at ${opacity} is ${ratio.toFixed(2)}`);
          }
        }
      }
    });
  }
}
