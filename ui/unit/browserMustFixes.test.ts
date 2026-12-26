// Wave 1 (MUST) tests for Browser module:
// 1. Autofill scopes username lookup to pwd.form (never fills an unrelated header search bar)
// 2. Autofill invokes HTMLInputElement.prototype's native value setter (React controlled inputs)
// 3. (page events once per window: nativePages.test.ts)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildFillScript } from '../src/modules/browser/autofill.ts';

type MockField = {
  value: string;
  focused: boolean;
  events: string[];
  form?: { querySelector(sel: string): MockField | null };
  focus(): void;
  dispatchEvent(ev: { type: string }): void;
};

function makeField(form?: MockField['form']): MockField {
  return {
    value: '',
    focused: false,
    events: [],
    form,
    focus() { this.focused = true; },
    dispatchEvent(ev: { type: string }) { this.events.push(ev.type); },
  };
}

test('autofill prefers pwd.form over a document-level search input[type="text"]', () => {
  const headerSearch = makeField();
  const formUser = makeField();
  const form = {
    querySelector(sel: string) {
      if (sel.includes('type="text"')) return formUser;
      return null;
    },
  };
  const pwd = makeField(form);
  const document = {
    querySelector(sel: string) {
      if (sel.includes('password')) return pwd;
      if (sel.includes('type="text"')) return headerSearch;
      return null;
    },
  };
  class Event { type: string; constructor(type: string) { this.type = type; } }
  const js = buildFillScript('example.com', 'alice', 'hunter2');
  const fn = new Function('location', 'document', 'Event', `return ${js};`);
  const result = fn({ hostname: 'login.example.com', protocol: 'https:' }, document, Event) as string;

  assert.equal(result, 'filled');
  assert.equal(headerSearch.value, '', 'unrelated header search box must stay untouched');
  assert.equal(formUser.value, 'alice');
  assert.equal(pwd.value, 'hunter2');
  assert.deepEqual(formUser.events, ['input', 'change']);
  assert.deepEqual(pwd.events, ['input', 'change']);
});

test('autofill does not fall back to document-global input[type="text"] when pwd.form has no text field', () => {
  const headerSearch = makeField();
  const form = { querySelector: () => null };
  const pwd = makeField(form);
  const document = {
    querySelector(sel: string) {
      if (sel.includes('password')) return pwd;
      if (sel.includes('type="text"')) return headerSearch;
      return null;
    },
  };
  class Event { type: string; constructor(type: string) { this.type = type; } }
  const js = buildFillScript('example.com', 'alice', 'hunter2');
  const fn = new Function('location', 'document', 'Event', `return ${js};`);
  const result = fn({ hostname: 'login.example.com', protocol: 'https:' }, document, Event) as string;

  assert.equal(result, 'filled');
  assert.equal(headerSearch.value, '', 'must not leak username into outside search input');
  assert.equal(pwd.value, 'hunter2');
});

test('autofill uses HTMLInputElement.prototype native value setter for React controlled inputs', () => {
  const nativeWrites: Array<{ target: unknown; val: string }> = [];
  class FakeInput {
    _val = '';
    events: string[] = [];
    focus() {}
    dispatchEvent(ev: { type: string }) { this.events.push(ev.type); }
    get value() { return this._val; }
    set value(v: string) {
      nativeWrites.push({ target: this, val: v });
      this._val = v;
    }
  }
  const user = new FakeInput();
  const pwd = new FakeInput();
  // Simulate React overriding the instance `value` property so direct `el.value = ...`
  // silently fails to notify React's internal _valueTracker.
  let directInstanceSetterCalled = 0;
  for (const el of [user, pwd]) {
    Object.defineProperty(el, 'value', {
      configurable: true,
      get() { return el._val; },
      set() { directInstanceSetterCalled += 1; },
    });
  }
  const document = {
    querySelector(sel: string) {
      if (sel.includes('password')) return pwd;
      if (sel.includes('email')) return user;
      return null;
    },
  };
  class Event { type: string; constructor(type: string) { this.type = type; } }
  const js = buildFillScript('example.com', 'react@example.com', 'p@ss');
  const fn = new Function('location', 'document', 'Event', 'HTMLInputElement', `return ${js};`);
  const result = fn({ hostname: 'example.com', protocol: 'https:' }, document, Event, FakeInput) as string;

  assert.equal(result, 'filled');
  assert.equal(directInstanceSetterCalled, 0, 'should bypass instance setter via prototype descriptor');
  assert.equal(nativeWrites.length, 2);
  assert.equal(user._val, 'react@example.com');
  assert.equal(pwd._val, 'p@ss');
});
