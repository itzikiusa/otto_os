// The languages of a request's scripts: how they are kept, copied and exported,
// and which text counts as the person's own.
import assert from 'node:assert/strict';
import test from 'node:test';
import { history, redo, undo } from '@codemirror/commands';
import { EditorState, type Transaction } from '@codemirror/state';
import { restoresText } from '../src/lib/components/cm-outside-text.ts';
import { exportNote, langsByUse, scriptLang, storedScripts, variableWrites } from '../src/lib/api/scriptLangs.ts';
import { exportRequest, joinScripts, partSummary, wholeRequest } from '../src/lib/api/savedParts.ts';
import { classifyProdTarget } from '../src/modules/api/prodGuard.ts';
import { EXAMPLES, HINTS } from '../src/modules/api/saved/scriptExamples.ts';
import { typedScripts } from '../src/lib/stores/apiClient/typedScripts.ts';

const part = (id: string, code: string, lang?: string): any => ({ id, kind: 'script', name: id, data: { code, ...(lang ? { lang } : {}) } });
const parts = (...list: any[]) => new Map(list.map((p) => [p.id, p]));

test('JavaScript is stored without a language, an unknown one is kept', () => {
  assert.deepEqual(storedScripts({ code: 'a()', lang: 'js' }, { code: ' ' }), { pre: 'a()' });
  assert.deepEqual(storedScripts({ code: '', lang: 'go' }, { code: 'x', lang: 'python' }), { post: 'x', post_lang: 'python' });
  assert.equal(storedScripts({ code: '' }, { code: '' }), undefined);
  assert.equal(scriptLang('ruby'), 'ruby', 'it is refused when sent, not read as JavaScript');
  assert.equal(scriptLang(7), undefined);
});

test('only what a script changed becomes a variable of the session', () => {
  assert.deepEqual(variableWrites({ a: '1', b: '2', c: '3' }, { a: '1', b: 'x', d: '4' }), { b: 'x', d: '4', c: null });
  assert.equal(Object.hasOwn(variableWrites({}, JSON.parse('{"__proto__":"x"}')), '__proto__'), true);
});

test('the last chosen language comes first', () => {
  assert.deepEqual(langsByUse(['go', 'python']).map((l) => l.id), ['go', 'python', 'js', 'shell', 'java', 'rust']);
  assert.deepEqual(langsByUse(['gone']).map((l) => l.id)[0], 'js');
});

test('a send keeps each script with its language', () => {
  const draft: any = { kind: 'http', headers: [], auth: { type: 'none' }, pre_request_script: 'own()', saved: { pre: ['Sign'] } };
  const whole = wholeRequest(draft, parts(part('Sign', 'x = 1', 'python')));
  assert.deepEqual(whole.pre, [{ name: 'Sign', code: 'x = 1', lang: 'python' }, { name: null, code: 'own()' }]);
  assert.equal(whole.draft.pre_lang, 'python');
});

test('two programs never become one text', () => {
  const py = { code: 'x', lang: 'python' } as const;
  assert.deepEqual(joinScripts('p', py, { code: ' ', lang: 'go' }), py, 'an empty one takes the code and its language');
  assert.equal(joinScripts('p', py, { code: 'own()' }), null);
  assert.equal(joinScripts('p', py, py), null);
  assert.match(joinScripts('p', { code: 'a()' }, { code: 'b()' })?.code ?? '', /a\(\)[^]*b\(\)/);
});

test('an export keeps the language and names what found no place', () => {
  const all = parts(part('Sign', 'x', 'python'), part('Log', 'log()'));
  const request = (scripts: object | undefined, pre: string[]): any => ({ headers: [], auth: { type: 'none' }, extras: { v: 1, scripts, saved: { pre } } });
  const alone = exportRequest(request(undefined, ['Sign']), all);
  assert.deepEqual([alone.extras?.scripts, alone.left_out], [{ pre: 'x', pre_lang: 'python' }, undefined]);
  const mixed = exportRequest(request({ pre: 'own()' }, ['Sign']), all);
  assert.deepEqual([mixed.extras?.scripts, mixed.left_out], [{ pre: 'own()' }, ['Sign (Python)']]);
  assert.match(exportNote([alone, mixed]), /1 request with a script that isn’t JavaScript.*Left out.*Sign \(Python\)/);
  assert.equal(exportNote([exportRequest(request({ pre: 'own()' }, ['Log']), all)]), '');
});

test('a script in another language asks on production like one that changes the request', () => {
  const send = (preRequestScript: string, preRequestLang?: string) =>
    classifyProdTarget({ envName: 'Production', url: 'https://x.example', kind: 'http', method: 'GET', preRequestScript, preRequestLang }).mayMutate;
  assert.deepEqual([send('print(1)', 'python'), send(' ', 'python'), send('console.log(1)')], [true, false, false]);
});

test('every language has its hint and the same examples, a signed token first', () => {
  for (const { id } of langsByUse([])) {
    assert.ok(HINTS[id]?.pre && HINTS[id]?.post, id);
    assert.deepEqual(EXAMPLES[id]?.pre.map((x) => x.label), EXAMPLES.js?.pre.map((x) => x.label), id);
    assert.deepEqual(EXAMPLES[id]?.post.map((x) => x.label), EXAMPLES.js?.post.map((x) => x.label), id);
    assert.match(EXAMPLES[id]!.pre[0].code, /jwt_key/, id);
  }
  assert.equal(partSummary(part('p', 'import os', 'python'), () => ''), 'Python: import os');
});

test('only what a person typed from an empty editor on is their own', () => {
  typedScripts.edited('t:pre', '', 'a');
  typedScripts.edited('t:pre', 'a', 'ab');
  assert.equal(typedScripts.has('t:pre', 'ab'), true);
  // An import put another text there; one more letter doesn't make it theirs.
  typedScripts.edited('t:pre', 'imported', 'imported!');
  assert.equal(typedScripts.has('t:pre', 'imported!'), false);
  assert.equal(typedScripts.has('t:post', 'ab'), false);
  typedScripts.known('t:pre', 'imported!');
  typedScripts.edited('t:pre', 'imported!', 'mine');
  assert.equal(typedScripts.has('t:pre', 'mine'), true);
});

test('a text that undo or redo brought back is not the person\'s own', () => {
  const place = 'u:pre';
  let state = EditorState.create({ doc: 'imported', extensions: [history()] });
  // What the script's editor does with each change.
  const dispatch = (tr: Transaction): void => {
    const before = state.doc.toString();
    state = tr.state;
    typedScripts.edited(place, before, state.doc.toString(), restoresText([tr]));
  };
  const put = (text: string): void => dispatch(state.update({ changes: { from: 0, to: state.doc.length, insert: text }, userEvent: text ? 'input.type' : 'delete.selection' }));
  const own = (): boolean => typedScripts.has(place, state.doc.toString());

  put('');
  undo({ state, dispatch });
  assert.equal(state.doc.toString(), 'imported');
  assert.equal(own(), false, 'undo into the emptied editor');
  put('imported!');
  assert.equal(own(), false, 'one more letter does not make it theirs');

  undo({ state, dispatch });
  undo({ state, dispatch });
  redo({ state, dispatch });
  assert.equal(own(), false, 'redo');

  put('');
  put('mine');
  assert.equal(own(), true, 'typed from an empty editor on');
});
