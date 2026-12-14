import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { draftKey, tabDraft, updateTabDraft, type SkillTabDraft } from '../src/modules/skills-lab/skillTabDrafts.ts';

const key = draftKey('origin', 'owner', 'actor', 'workspace', 'audit')!;
const draft: SkillTabDraft = { kind: 'edit', text: 'aéב', anchor: 3, head: 1, base: 'a'.repeat(64), preview: true };

function store() {
  let value: string | null = null;
  let blocked = false;
  const before = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
  Object.defineProperty(globalThis, 'sessionStorage', { configurable: true, value: {
    getItem() { return value; },
    setItem(_key: string, next: string) { if (blocked) throw Error('No room'); value = next; },
    removeItem() { if (blocked) throw Error('Blocked'); value = null; },
  } });
  return {
    block() { blocked = true; },
    corrupt() { value = 'invalid'; },
    cleanup() {
      if (before) Object.defineProperty(globalThis, 'sessionStorage', before);
      else Reflect.deleteProperty(globalThis, 'sessionStorage');
    },
  };
}

test('a different daemon, owner, actor, workspace, skill or form never receives a stored edit', () => {
  const storage = store();
  try {
    assert.equal(updateTabDraft(key, draft), true);
    assert.deepEqual(tabDraft(key), draft);
    const form = draftKey('origin', 'owner', 'actor', 'workspace', null)!;
    for (const other of [
      draftKey('other', 'owner', 'actor', 'workspace', 'audit'),
      draftKey('origin', 'other', 'actor', 'workspace', 'audit'),
      draftKey('origin', 'owner', 'other', 'workspace', 'audit'),
      draftKey('origin', 'owner', 'actor', 'other', 'audit'),
      draftKey('origin', 'owner', 'actor', 'workspace', 'other'),
      draftKey('origin', undefined, 'actor', 'workspace', 'audit'),
      form,
    ]) assert.equal(tabDraft(other), null);
    const creation: SkillTabDraft = { kind: 'new', template: 'blank', name: 'next', category: 'work', description: '', fromBundled: '' };
    assert.equal(updateTabDraft(form, creation), true);
    assert.equal(updateTabDraft(key, null), true);
    assert.equal(tabDraft(key), null);
    assert.deepEqual(tabDraft(form), creation);
  } finally { storage.cleanup(); }
});

test('blocked storage never acknowledges a replacement or clear', () => {
  const storage = store();
  try {
    assert.equal(updateTabDraft(key, draft), true);
    storage.block();
    assert.equal(updateTabDraft(key, { ...draft, text: 'different' }), false);
    assert.equal(updateTabDraft(key, null), false);
    assert.deepEqual(tabDraft(key), draft);
  } finally { storage.cleanup(); }
});

test('bad hashes, selections and corrupted slot collections do not restore', () => {
  const storage = store();
  try {
    for (const bad of [{ head: -1 }, { anchor: 4 }, { anchor: 0.1 }, { base: 'unknown' }]) {
      updateTabDraft(key, { ...draft, ...bad });
      assert.equal(tabDraft(key), null);
    }
    storage.corrupt();
    assert.equal(updateTabDraft(key, draft), false);
    assert.equal(tabDraft(key), null);
  } finally { storage.cleanup(); }
});

test('account cleanup clears saved tab drafts even if the library is closed', () => {
  const removed: string[] = [];
  const state = componentFunctions(new URL('../src/lib/stores/auth.svelte.ts', import.meta.url), ['clearIdeAuthStorage'], {
    IDE_AUTH_CLEAR_EXACT_KEYS: [], ssRemove(name: string) { removed.push(name); },
  });
  state.clearIdeAuthStorage();
  assert.ok(removed.includes('otto.skillTabDrafts.v1'));
});
