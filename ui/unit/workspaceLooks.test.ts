import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  workspaceLooks, workspaceLook, savedRail, railKey, isTopNavigation,
  taskLayouts, taskLayout, layoutKey, savedLayout, geometryKeys,
} from '../src/lib/workspaceLooks.ts';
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

test('task layouts are opt-in, reuse existing looks and never read or alter global sidebar preferences', () => {
  const existing = new Map([
    ['otto_workspace_look', 'paper'], ['otto_rail_expanded.paper', '1'], ['otto_right_open', '0'],
    ['otto_right_tab', 'page:detail'], ['otto_rail_width', '325'], ['otto_right_width', '611'],
  ]);
  const read = (key: string) => existing.get(key) ?? null;
  assert.equal(taskLayout('invalid'), null);
  assert.deepEqual(savedLayout(taskLayout(null), read), {
    task: null, look: workspaceLook('paper'), preferredRail: true,
    rightOpen: false, rightTab: 'page:detail', railWidth: 325, rightWidth: 611,
  });
  assert.deepEqual(taskLayouts.map(t => t.name), ['Develop', 'Supervise', 'Investigate', 'Plan', 'Focus']);
  const reads = new Set<string>();
  for (const task of taskLayouts) {
    const next = savedLayout(task, key => {
      assert.ok(key.endsWith('.task.' + task.id));
      assert.equal(reads.has(key), false);
      reads.add(key);
      return read(key);
    });
    assert.equal(next.look.id, task.look);
    assert.equal(next.rightOpen, task.id !== 'focus');
    assert.equal(next.rightTab, task.tabs[0] ?? 'git');
  }
});

test('task geometry survives a round trip, respects explicit closed states and clamps damaged widths', () => {
  const task = taskLayout('develop');
  const saved = new Map([
    [layoutKey(geometryKeys.look, task), 'relay'], [layoutKey('otto_rail_expanded.relay', task), '1'],
    [layoutKey(geometryKeys.right, task), '0'], [layoutKey(geometryKeys.rightTab, task), 'notes'],
    [layoutKey(geometryKeys.rightWidth, task), '2200'], [layoutKey(geometryKeys.railWidth, task), '0.1'],
  ]);
  const read = (key: string) => saved.get(key) ?? null;
  const first = savedLayout(task, read);
  assert.deepEqual(first, {
    task, look: workspaceLook('relay'), preferredRail: true, rightOpen: false,
    rightTab: 'notes', rightWidth: 2000, railWidth: 190,
  });
  assert.equal(savedLayout(taskLayout('plan'), read).look.id, 'index');
  assert.equal(savedLayout(null, read).look.id, 'atlas');
  assert.deepEqual(savedLayout(task, read), first);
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
