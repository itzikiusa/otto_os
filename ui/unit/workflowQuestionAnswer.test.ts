// Answering a step's question from the run page: the draft as the one text
// the run's answer route takes (runs/questionAnswer.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { oneAnswer } from '../src/modules/workflows/runs/questionAnswer.ts';
import type { RuntimeQuestion } from '../src/lib/api/types';

const q = (id: string, kind: RuntimeQuestion['kind']): RuntimeQuestion => ({ id, kind, header: '', prompt: id, options: [], required: true, allow_empty: false, allow_free_text: false }) as unknown as RuntimeQuestion;

test('one text or one choice goes as one answer; anything richer does not', () => {
  assert.equal(oneAnswer([q('a', 'text')], [{ question_id: 'a', type: 'text', text: '  yes ' }]), 'yes');
  assert.equal(oneAnswer([q('a', 'single')], [{ question_id: 'a', type: 'single', value: 'pg' }]), 'pg');
  assert.equal(oneAnswer([q('a', 'multi')], [{ question_id: 'a', type: 'multi', values: ['x'] }]), 'x');
  assert.equal(oneAnswer([q('a', 'multi')], [{ question_id: 'a', type: 'multi', values: ['x', 'y'] }]), null);
  assert.equal(oneAnswer([q('a', 'text'), q('b', 'text')], [{ question_id: 'a', type: 'text', text: 'x' }, { question_id: 'b', type: 'text', text: 'y' }]), null);
  assert.equal(oneAnswer([q('a', 'text')], [{ question_id: 'a', type: 'text', text: ' ' }]), null);
});
