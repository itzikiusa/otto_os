// Select All inside a reading surface (lib/selectall.ts `selectScope`): the
// conversation the reader is in, not every label in the window around it.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { selectScope } from '../src/lib/selectall.ts';

interface FakeEl {
  nodeType: 1;
  parentElement: FakeEl | null;
  scope?: boolean;
  role?: 'dialog' | 'inert';
  closest(sel: string): FakeEl | null;
  contains(other: FakeEl): boolean;
}

const MATCH: Record<string, (at: FakeEl) => boolean> = {
  '[data-select-scope]': (at) => !!at.scope,
  '[role="dialog"]': (at) => at.role === 'dialog',
  '[inert]': (at) => at.role === 'inert',
};

function el(parent: FakeEl | null = null, scope = false, role?: FakeEl['role']): FakeEl {
  const self: FakeEl = {
    nodeType: 1,
    parentElement: parent,
    scope,
    role,
    closest(sel) {
      assert.ok(MATCH[sel], sel);
      for (let at: FakeEl | null = self; at; at = at.parentElement) if (MATCH[sel](at)) return at;
      return null;
    },
    contains(other) {
      for (let at: FakeEl | null = other; at; at = at.parentElement) if (at === self) return true;
      return false;
    },
  };
  return self;
}

const text = (parent: FakeEl) => ({ nodeType: 3, parentElement: parent });

function doc(active: FakeEl | null, anchorNode: unknown = null): Parameters<typeof selectScope>[0] {
  return { activeElement: active, getSelection: () => ({ anchorNode }) } as unknown as Parameters<typeof selectScope>[0];
}

test('focus inside a reading surface selects that surface', () => {
  const body = el();
  const transcript = el(body, true);
  const message = el(transcript);
  assert.equal(selectScope(doc(message)), transcript);
});

test('a click on plain text leaves focus on an ancestor: follow the caret', () => {
  const body = el();
  const pane = el(body);
  const transcript = el(pane, true);
  const bubble = el(transcript);
  assert.equal(selectScope(doc(pane, text(bubble))), transcript);
  assert.equal(selectScope(doc(body, bubble)), transcript);
  assert.equal(selectScope(doc(null, text(bubble))), transcript);
});

test('a stale caret in the conversation never claims a press made elsewhere', () => {
  const body = el();
  const transcript = el(body, true);
  const bubble = el(transcript);
  const sidebarRow = el(el(body));
  assert.equal(selectScope(doc(sidebarRow, text(bubble))), null);
});

test('a dialog opened from inside the conversation is the surface, not the transcript behind it', () => {
  const body = el();
  const transcript = el(body, true);
  const viewer = el(el(transcript), false, 'dialog');
  const close = el(viewer);
  assert.equal(selectScope(doc(close)), viewer);
  assert.equal(selectScope(doc(body, text(el(viewer)))), viewer);
  // A dialog that merely contains a conversation is not one: the conversation is.
  const sheet = el(body, false, 'dialog');
  const inner = el(sheet, true);
  assert.equal(selectScope(doc(el(inner))), inner);
});

test('a caret left in a hidden kept-alive page is not followed', () => {
  const content = el(el());
  const hiddenPage = el(content, false, 'inert');
  const bubble = el(el(hiddenPage, true));
  assert.equal(selectScope(doc(content, text(bubble))), null);
});

test('no reading surface: the whole document, as before', () => {
  const body = el();
  const page = el(body);
  assert.equal(selectScope(doc(page, text(page))), null);
  assert.equal(selectScope(doc(body)), null);
});
