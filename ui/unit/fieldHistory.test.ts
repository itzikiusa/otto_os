// Undo / redo never replays a step the field has moved past (lib/fieldHistory.ts).
//
// `Page` models what the engines do: one undo list and one redo list for the
// whole page, a step that survives a value set by code, and a cancelled step
// that still moves to the other list.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { noteFieldInput, staleHistoryStep } from '../src/lib/fieldHistory.ts';

interface FakeField { tagName: string; value: string; inert?: boolean; xterm?: boolean; closest(sel: string): unknown }
interface Step { field: FakeField; before: string; after: string }

function field(tagName = 'TEXTAREA', opts: { inert?: boolean; xterm?: boolean } = {}): FakeField {
  const self: FakeField = {
    tagName, value: '', ...opts,
    closest: (sel) => ((sel === '[inert]' && self.inert) || (sel === '.xterm' && self.xterm) ? self : null),
  };
  return self;
}

const ev = (target: FakeField, inputType: string, isTrusted = true) =>
  ({ target, inputType, isTrusted }) as unknown as Parameters<typeof staleHistoryStep>[0];

class Page {
  undo: Step[] = [];
  redo: Step[] = [];
  /** A person's edit. */
  type(f: FakeField, after: string): void {
    assert.equal(staleHistoryStep(ev(f, 'insertText')), false);
    this.undo.push({ field: f, before: f.value, after });
    this.redo = [];
    f.value = after;
    noteFieldInput(ev(f, 'insertText'));
  }
  /** ⌘Z / ⇧⌘Z. A stale step replays blindly, as the engine does: it appends
   *  or strips its own text whatever the field holds now. */
  press(kind: 'historyUndo' | 'historyRedo'): void {
    const [from, to] = kind === 'historyUndo' ? [this.undo, this.redo] : [this.redo, this.undo];
    const step = from.pop();
    if (!step) return;
    to.push(step);
    if (staleHistoryStep(ev(step.field, kind))) return;
    const f = step.field;
    if (kind === 'historyUndo') f.value = f.value === step.after ? step.before : f.value.replace(step.after.slice(step.before.length), '');
    else f.value = f.value === step.before ? step.after : f.value + step.after.slice(step.before.length);
    noteFieldInput(ev(f, kind));
  }
  z(times = 1): void { for (let i = 0; i < times; i++) this.press('historyUndo'); }
  y(times = 1): void { for (let i = 0; i < times; i++) this.press('historyRedo'); }
}

test('a field undoes and redoes its own edits, and no further', () => {
  const page = new Page();
  const f = field();
  page.type(f, 'hello');
  page.type(f, 'hello world');
  page.y();
  assert.equal(f.value, 'hello world');
  page.z();
  assert.equal(f.value, 'hello');
  page.z(3);
  assert.equal(f.value, '');
  page.y();
  assert.equal(f.value, 'hello');
  page.y(3);
  assert.equal(f.value, 'hello world');
});

test('a sent message does not come back, however often ⌘Z and ⇧⌘Z are pressed', () => {
  const page = new Page();
  const f = field();
  page.type(f, 'hello there');
  f.value = ''; // sent: the composer is emptied by code
  page.type(f, 'world');
  page.z(4);
  assert.equal(f.value, '');
  page.y(1);
  assert.equal(f.value, '', 'the cancelled step comes back first and is cancelled again');
  page.y(1);
  assert.equal(f.value, 'world');
  page.y(4);
  assert.equal(f.value, 'world');
  page.z(6);
  assert.equal(f.value, '');
  page.y(6);
  assert.equal(f.value, 'world');
});

test('a redo left over from before a send is not replayed either', () => {
  const page = new Page();
  const f = field();
  page.type(f, 'draft');
  page.z();
  f.value = 'restored'; // a draft restored by code while a redo was pending
  page.y(2);
  assert.equal(f.value, 'restored');
  page.z(3);
  assert.equal(f.value, 'restored');
  page.type(f, 'restored!');
  page.z();
  assert.equal(f.value, 'restored');
  page.z(3);
  assert.equal(f.value, 'restored', 'the cancelled redo sits under the new edit and stays cancelled');
  page.y();
  page.y(3);
  assert.equal(f.value, 'restored!');
});

test('a conversation open in two places: the hidden copy is never undone into', () => {
  const page = new Page();
  const hidden = field();
  const shown = field();
  page.type(hidden, 'earlier');
  hidden.inert = true;
  hidden.value = '';
  page.type(shown, 'alpha beta');
  hidden.value = 'alpha beta'; // the shared draft
  page.z(3);
  assert.deepEqual([shown.value, hidden.value], ['', 'alpha beta']);
  page.y(3);
  assert.deepEqual([shown.value, hidden.value], ['alpha beta', 'alpha beta']);
});

test('a hidden field keeps its own history for when it is shown again', () => {
  const page = new Page();
  const f = field();
  page.type(f, 'draft');
  f.inert = true;
  page.z(2);
  assert.equal(f.value, 'draft');
  f.inert = false;
  page.y(2);
  assert.equal(f.value, 'draft');
  page.z();
  assert.equal(f.value, '');
});

test('typing after an undo drops the redo', () => {
  const page = new Page();
  const f = field();
  page.type(f, 'one');
  page.type(f, 'one two');
  page.z();
  page.type(f, 'one three');
  page.y(2);
  assert.equal(f.value, 'one three');
  page.z();
  assert.equal(f.value, 'one');
});

test('a change dispatched by code is not an edit', () => {
  const page = new Page();
  const f = field('INPUT');
  page.type(f, 'see ');
  f.value = 'see @';
  noteFieldInput(ev(f, '', false)); // setRangeText + a synthetic input event
  page.z(2);
  assert.equal(f.value, 'see @');
  page.y(2);
  page.type(f, 'see @you');
  page.z(3);
  assert.equal(f.value, 'see @');
});

test('editors, terminals and other targets are left alone', () => {
  assert.equal(staleHistoryStep(ev(field('DIV'), 'historyUndo')), false);
  assert.equal(staleHistoryStep(ev(field('TEXTAREA', { xterm: true }), 'historyUndo')), false);
  assert.equal(staleHistoryStep({ target: null, inputType: 'historyUndo', isTrusted: true } as never), false);
});
