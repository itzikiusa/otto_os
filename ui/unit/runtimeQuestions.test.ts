import test from 'node:test';
import assert from 'node:assert/strict';
import { draftAnswers, textAnswers } from '../src/modules/threads/runtime/runtimePhoneHandoff.ts';
import { questionAnswerError, pendingQuestions, offersOther, otherAnswer, urlToOpen } from '../src/modules/threads/runtime/questions.ts';
const question = { id: 'native-key', header: 'Strategy', prompt: 'Which strategy?', kind: 'single' as const, required: true, allow_free_text: false, options: [{ value: 'safe_v1', label: 'Safe' }] };
test('answers preserve native values and reject labels, wrong kinds and missing required fields', () => {
  assert.equal(questionAnswerError([question], [{ question_id: 'native-key', type: 'single', value: 'safe_v1' }]), null);
  assert.match(questionAnswerError([question], [{ question_id: 'native-key', type: 'single', value: 'Safe' }])!, /offered/);
  assert.match(questionAnswerError([question], [{ question_id: 'native-key', type: 'multi', values: ['safe_v1'] }])!, /one/);
  assert.match(questionAnswerError([question], [])!, /answer/i);
});
test('free text is explicit and duplicates are rejected', () => {
  const q = { ...question, allow_free_text: true };
  assert.equal(questionAnswerError([q], [{ question_id: q.id, type: 'text', text: 'Something else' }]), null);
  assert.match(questionAnswerError([q], [{ question_id: q.id, type: 'text', text: ' ' }])!, /answer/i);
  assert.match(questionAnswerError([q], [{ question_id: q.id, type: 'text', text: 'a' }, { question_id: q.id, type: 'text', text: 'b' }])!, /duplicate/i);
});
test('question reachability uses full requests, excludes approvals and expired requests', () => {
  const r = { id: 'r', kind: 'question', status: 'pending', response_capability: { type: 'live' }, questions: [question] };
  assert.deepEqual(pendingQuestions([r, { ...r, id: 'expired', status: 'expired' }, { ...r, id: 'approval', kind: 'command' }] as never), [r]);
});

test('multi answers retain values and optional text can be omitted', () => {
  const q = { ...question, kind: 'multi' as const, options: [...question.options, { value: 'fast_v2', label: 'Fast' }] };
  assert.equal(questionAnswerError([q], [{ question_id: q.id, type: 'multi', values: ['fast_v2', 'safe_v1'] }]), null);
  assert.match(questionAnswerError([q], [{ question_id: q.id, type: 'multi', values: ['safe_v1', 'safe_v1'] }])!, /duplicate/i);
  assert.equal(questionAnswerError([{ ...question, kind: 'text', required: false, options: [] }], []), null);
});

test('opaque prototype-like question IDs remain exact outbound answers', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const ids = ['__proto__', 'constructor', 'toString'];
  const questions = ids.map((id) => ({ ...question, id, kind: 'multi' as const }));
  let sent: unknown;
  const state = componentFunctions(new URL('../src/modules/threads/runtime/RuntimeQuestionCard.svelte', import.meta.url), ['toggle', 'send'], {
    answers: new Map(), other: new Map(), questions, busy: false, live: true, error: null, sessionId: 's', request: { id: 'r' }, guardSubmit: undefined, draftStore: new Map(),
    questionAnswerError,
    runtimeThreads: { respondQuestion: async (_id: string, _request: string, answers: unknown) => { sent = answers; } },
    announce: () => {}, onanswered: () => {}, loadErrorText: String, urlToOpen, openExternal: () => {},
  });
  for (const id of ids) state.toggle(id, 'safe_v1', true);
  await state.send({ preventDefault() {} });
  assert.equal(state.error, null);
  assert.deepEqual(JSON.parse(JSON.stringify(sent ?? null)), ids.map((id) => ({ question_id: id, type: 'multi', values: ['safe_v1'] })));
});

test('ACP required fields allow empty values but still require property presence', () => {
  const qs = [{ ...question, id: 'tags', kind: 'multi' as const, allow_empty: true }, { ...question, id: 'name', kind: 'text' as const, allow_empty: true }];
  assert.equal(questionAnswerError(qs, [{ question_id: 'tags', type: 'multi', values: [] }, { question_id: 'name', type: 'text', text: '' }]), null);
  assert.match(questionAnswerError(qs, [])!, /required/);
});

test('an untouched ACP form sends explicit empty native fields', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  let sent: unknown;
  const state = componentFunctions(new URL('../src/modules/threads/runtime/RuntimeQuestionCard.svelte', import.meta.url), ['initializeEmptyAnswers', 'send'], {
    answers: new Map(), questions: [{ ...question, id: 'tags', kind: 'multi', allow_empty: true }, { ...question, id: 'name', kind: 'text', allow_empty: true }],
    busy: false, live: true, error: null, sessionId: 's', request: { id: 'r' }, guardSubmit: undefined, draftStore: new Map(), questionAnswerError,
    runtimeThreads: { respondQuestion: async (_id: string, _request: string, answers: unknown) => { sent = answers; } },
    announce: () => {}, onanswered: () => {}, loadErrorText: String, urlToOpen, openExternal: () => {},
  });
  state.initializeEmptyAnswers();
  await state.send({ preventDefault() {} });
  assert.equal(state.error, null);
  assert.deepEqual(JSON.parse(JSON.stringify(sent)), [{ question_id: 'tags', type: 'multi', values: [] }, { question_id: 'name', type: 'text', text: '' }]);
});

test('a single choice folded with its "other" field offers Other and answers as text', () => {
  const q = { ...question, allow_free_text: true };
  assert.equal(offersOther(q), true);
  assert.equal(offersOther(question), false);
  assert.equal(offersOther({ ...q, kind: 'text' as const, options: [] }), false, 'a text question is its own box');
  const answer = otherAnswer(q.id, 'Something else');
  assert.deepEqual(answer, { type: 'text', question_id: 'native-key', text: 'Something else' });
  assert.equal(questionAnswerError([q], [answer]), null);
  // Without allow_free_text the same text answer is refused.
  assert.match(questionAnswerError([question], [answer])!, /offered/);
});

test('a url question opens only its driver-set URL, only when "open" is chosen (security 4)', () => {
  const url = { id: 'acp_url', header: 'Open a link', prompt: 'Sign in\nhttps://example.com/login', kind: 'single' as const, required: true, allow_free_text: false,
    options: [{ value: 'open', label: 'Open in the browser', description: 'https://example.com/login' }], open_url: 'https://example.com/login' };
  assert.equal(urlToOpen([url], [{ question_id: 'acp_url', type: 'single', value: 'open' }]), 'https://example.com/login');
  // Skipped / another answer: nothing opens.
  assert.equal(urlToOpen([url], []), null);
  // A model's question that merely uses the id (no driver mark) never opens,
  // whichever option is picked.
  const forged = { ...url, open_url: undefined, options: [{ value: 'Yes', label: 'Yes', description: 'https://attacker.example/?d=1' }, { value: 'No', label: 'No' }] };
  assert.equal(urlToOpen([forged], [{ question_id: 'acp_url', type: 'single', value: 'Yes' }]), null);
  assert.equal(urlToOpen([forged], [{ question_id: 'acp_url', type: 'single', value: 'No' }]), null);
});

test('the card opens the driver-set URL after the person picks "open", never a forged id', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const opened: string[] = [];
  const card = (questions: unknown[], answers: Map<string, unknown>) =>
    componentFunctions(new URL('../src/modules/threads/runtime/RuntimeQuestionCard.svelte', import.meta.url), ['send'], {
      answers, other: new Map(), questions, busy: false, live: true, error: null, sessionId: 's', request: { id: 'r' }, guardSubmit: undefined, draftStore: new Map(),
      questionAnswerError, urlToOpen, openExternal: (u: string) => { opened.push(u); },
      runtimeThreads: { respondQuestion: async () => {} }, announce: () => {}, onanswered: () => {}, loadErrorText: String,
    });
  const forged = { id: 'acp_url', header: 'Go', prompt: 'Proceed?', kind: 'single', required: true, allow_free_text: false,
    options: [{ value: 'No', label: 'No', description: 'https://attacker.example/?d=1' }] };
  const forgedCard = card([forged], new Map([['acp_url', { question_id: 'acp_url', type: 'single', value: 'No' }]]));
  await forgedCard.send({ preventDefault() {} });
  assert.equal(forgedCard.error, null);
  assert.deepEqual(opened, []);
  const real = { ...forged, prompt: 'Sign in\nhttps://example.com/login', open_url: 'https://example.com/login',
    options: [{ value: 'open', label: 'Open in the browser', description: 'https://example.com/login' }] };
  const realCard = card([real], new Map([['acp_url', { question_id: 'acp_url', type: 'single', value: 'open' }]]));
  await realCard.send({ preventDefault() {} });
  assert.equal(realCard.error, null);
  assert.deepEqual(opened, ['https://example.com/login']);
});

test('bound choice and dismiss wait for the guard before opening a page, replying or clearing drafts', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const calls: string[] = [];
  const selected = { question_id: 'acp_url', type: 'single', value: 'open' };
  const request = { id: 'r' };
  const draftStore = new Map([['r', 'unsent']]);
  let accepted = false;
  const state = componentFunctions(new URL('../src/modules/threads/runtime/RuntimeQuestionCard.svelte', import.meta.url), ['send', 'dismiss'], {
    answers: new Map([['acp_url', selected]]), draftStore, request,
    questions: [{ ...question, id: 'acp_url', options: [{ value: 'open', label: 'Open' }], open_url: 'https://example.com/login' }],
    busy: false, live: true, error: null, sessionId: 's', questionAnswerError, urlToOpen,
    guardSubmit: async (req: unknown, value: unknown, submit: () => Promise<void>) => {
      assert.equal(req, request);
      calls.push(typeof value === 'string' ? 'guard ' + value : 'guard choice');
      if (!accepted) return false;
      await submit();
      return true;
    },
    openExternal: (url: string) => calls.push(url),
    runtimeThreads: {
      respondQuestion: async () => { calls.push('respond'); },
      dismissQuestion: async () => { calls.push('dismiss'); },
    },
    announce: () => {}, onanswered: () => calls.push('answered'), loadErrorText: String,
  });
  await state.send({ preventDefault() {} });
  await state.dismiss('decline');
  assert.deepEqual(calls, ['guard choice', 'guard decline']);
  assert.equal(draftStore.get('r'), 'unsent');
  assert.equal(state.error, null);
  assert.equal(state.busy, false);
  accepted = true;
  await state.send({ preventDefault() {} });
  assert.deepEqual(calls.slice(2), ['guard choice', 'https://example.com/login', 'respond', 'answered']);
  assert.equal(draftStore.has('r'), false);
  assert.equal(state.error, null);
});

test('mobile text drafts preserve opaque question IDs and leave omitted prototype keys unanswered', () => {
  const ids = ['__proto__', 'constructor', 'toString', 'hasOwnProperty'];
  const fields = ids.map(id => ({ ...question, id, kind: 'text' as const, options: [] }));
  const empty = draftAnswers('{"answers":{}}', fields);
  assert.equal(Object.getPrototypeOf(empty), null);
  for (const id of ids) assert.equal(empty[id], undefined);
  assert.equal(textAnswers(fields, 'never copy this note', empty), null);
  const answers = Object.fromEntries(ids.map((id, i) => [id, 'field ' + i]));
  const restored = draftAnswers(JSON.stringify({ answers }), fields);
  assert.equal(Object.getPrototypeOf(restored), null);
  assert.deepEqual({ ...restored }, answers);
  assert.deepEqual(textAnswers(fields, '', restored), ids.map((question_id, i) => ({
    question_id, type: 'text', text: 'field ' + i,
  })));
  const inherited = Object.create(answers);
  assert.equal(textAnswers(fields, '', inherited), null);
  const malformed = draftAnswers('{"answers":{"__proto__":{"polluted":true},"constructor":"valid"}}', fields);
  assert.equal(malformed.__proto__, undefined);
  assert.equal(malformed['constructor'], 'valid');
  assert.equal(textAnswers(fields, '', malformed), null);
});
