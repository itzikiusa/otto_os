import { test } from 'node:test';
import assert from 'node:assert/strict';
import { localMinute, taskDraft, taskPath, taskUpdate } from '../src/modules/ide/security/reviewTaskModel.ts';

const now = Date.parse('2026-12-14T00:00:00Z');
const task = { id: 'revision-1', assignee: 'sam', reason: 'check', due_at: '2026-12-14T09:00:05.125Z', snoozed_until: '2026-12-15T01:30:15Z' };

test('review task uses exact identifiers and retains immutable timestamps on a handoff', () => {
  assert.equal(taskPath('/base', 'one/2', 'a+b#c'), '/base/scans/one%2F2/review-task?fingerprint=a%2Bb%23c');
  const draft = taskDraft(task, 'lee', now);
  assert.equal(draft.assignee, 'sam');
  assert.equal(draft.due, localMinute(task.due_at));
  const { id, ...fields } = task;
  assert.deepEqual(taskUpdate({ ...draft, assignee: ' lee ' }, task, now), { ...fields, expected_id: id, assignee: 'lee' });
});

test('an elapsed snooze never blocks a handoff or drops due-date precision', () => {
  const end = Date.parse(task.snoozed_until);
  const before = taskDraft(task, 'lee', end - 1);
  const after = taskDraft(task, 'lee', end);
  assert.equal(before.snooze, localMinute(task.snoozed_until));
  assert.equal(after.snooze, '');
  for (const draft of [before, after]) {
    assert.deepEqual(taskUpdate({ ...draft, assignee: 'lee' }, task, end), {
      expected_id: task.id, assignee: 'lee', reason: task.reason, due_at: task.due_at, snoozed_until: null,
    });
  }
  assert.equal(typeof taskUpdate({ ...after, snooze: '2026-12-01T09:00' }, task, end), 'string');
});

test('review task defaults to self without scheduling or changing decisions', () => {
  const draft = taskDraft(null, 'lee');
  assert.deepEqual(taskUpdate(draft, null, now), {
    expected_id: null, assignee: 'lee', reason: '', due_at: null, snoozed_until: null,
  });
  assert.equal(typeof taskUpdate({ ...draft, reason: 'א'.repeat(400) }, null, now), 'object');
  assert.equal(typeof taskUpdate({ ...draft, reason: 'א'.repeat(401) }, null, now), 'string');
  assert.equal(typeof taskUpdate({ ...draft, assignee: ' ' }, null, now), 'string');
});

test('review task rejects impossible or elapsed reminders and preserves local clock intent', () => {
  const draft = taskDraft(null, 'lee');
  const due = '2026-12-20T10:00';
  const snooze = '2026-12-21T10:00';
  for (const dates of [{ snooze }, { due, snooze: due }, { due, snooze: '2026-12-01T01:00' },
    { due: '2026-02-30T02:30' }, { due: 'invalid' }]) {
    assert.equal(typeof taskUpdate({ ...draft, ...dates }, null, now), 'string');
  }
  assert.deepEqual(taskUpdate({ ...draft, due, snooze }, null, now), {
    expected_id: null, assignee: 'lee', reason: '',
    due_at: new Date(due).toISOString(), snoozed_until: new Date(snooze).toISOString(),
  });
});
