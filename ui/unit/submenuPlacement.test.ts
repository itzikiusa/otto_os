import assert from 'node:assert/strict';
import { test } from 'node:test';
import { placeSubmenu } from '../src/lib/submenuPlacement.ts';

test('a flyout prefers the reading direction, then a side that fits', () => {
  const bounds = { left: 8, top: 8, right: 1016, bottom: 720 };
  const row = { left: 400, top: 658, right: 590, bottom: 684 };
  assert.deepEqual(placeSubmenu(bounds, row, 240, 200, false), { x: 592, y: 520, maxHeight: 712 });
  assert.deepEqual(placeSubmenu(bounds, row, 240, 200, true), { x: 158, y: 520, maxHeight: 712 });
  assert.equal(placeSubmenu(bounds, { ...row, left: 50, right: 240 }, 240, 200, true).x, 242);
  assert.equal(placeSubmenu(bounds, { ...row, left: 800, right: 990 }, 240, 200, false).x, 558);
});

test('narrow menus stay in the visual viewport without covering their parent action', () => {
  for (const rtl of [false, true]) {
    const bounds = { left: 33, top: 63, right: 338, bottom: 355 };
    for (let top = bounds.top; top + 26 <= bounds.bottom; top += 7) {
      const row = { left: 60, right: 307, top, bottom: top + 26 };
      for (const height of [36, 170, 1280]) {
        const box = placeSubmenu(bounds, row, 244, height, rtl);
        const end = box.y + Math.min(box.maxHeight, height);
        assert.ok(box.x >= bounds.left && box.x + 244 <= bounds.right);
        assert.ok(box.y >= bounds.top && end <= bounds.bottom);
        assert.ok(end <= row.top || box.y >= row.bottom);
        assert.ok(box.maxHeight >= Math.min(height, Math.max(top - bounds.top, bounds.bottom - row.bottom)));
      }
    }
  }
});
