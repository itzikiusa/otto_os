import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function harness(direction: 'ltr' | 'rtl') {
  const moves: string[] = [];
  class Element {
    querySelectorAll() { return buttons; }
  }
  const group = new Element();
  const buttons = ['first', 'middle', 'last'].map(name => ({
    closest: () => group, focus: () => moves.push('focus ' + name), click: () => moves.push('choose ' + name),
  }));
  const { radioKey } = loadSource(new URL('../src/lib/radioKey.ts', import.meta.url), {}, {
    HTMLElement: Element, getComputedStyle: () => ({ direction }),
  });
  return (key: string, options: Partial<KeyboardEvent> = {}) => {
    moves.length = 0;
    radioKey({ key, target: buttons[0], currentTarget: buttons[0], preventDefault: () => moves.push('prevent'), ...options });
    return moves;
  };
}

test('shared radio groups leave composition, platform shortcuts and handled events untouched', () => {
  const key = harness('ltr');
  for (const options of [
    { isComposing: true }, { keyCode: 229 }, { metaKey: true }, { altKey: true },
    { shiftKey: true }, { ctrlKey: true }, { defaultPrevented: true },
  ]) {
    for (const nav of ['ArrowRight', 'ArrowDown', 'Home', 'End']) assert.deepEqual(key(nav, options), []);
  }
  for (const other of ['Enter', 'Tab', ' ', 'Escape']) assert.deepEqual(key(other), []);
});

test('radio groups wrap, follow RTL arrows and preserve vertical and Home/End navigation', () => {
  for (const dir of ['ltr', 'rtl'] as const) {
    const key = harness(dir);
    for (const nav of [dir === 'ltr' ? 'ArrowRight' : 'ArrowLeft', 'ArrowDown']) {
      assert.deepEqual(key(nav), ['prevent', 'focus middle', 'choose middle']);
    }
    for (const nav of [dir === 'ltr' ? 'ArrowLeft' : 'ArrowRight', 'ArrowUp', 'End']) {
      assert.deepEqual(key(nav), ['prevent', 'focus last', 'choose last']);
    }
    assert.deepEqual(key('Home'), ['prevent', 'focus first', 'choose first']);
  }
});
