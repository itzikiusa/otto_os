import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clockText } from '../src/lib/intlCache.ts';
import { startsLabel, tasksByWorkflow } from '../src/modules/workflows/list/workflowStarts.ts';

const task = (x: object) => ({ id: 't', name: 'Nightly', kind: 'workflow', workflow_id: 'wf', enabled: true, timezone: 'UTC', schedule: { cadence: 'daily', at: '02:00' }, ...x }) as never;

test('a workflow nothing starts is started by hand', () => {
  assert.deepEqual(startsLabel(), { text: 'By hand', more: 0, all: 'Started by hand' });
});

test('each kind of trigger in the few words of the column', () => {
  const say = (kind: string, spec: Record<string, unknown> = {}) => startsLabel([{ kind, spec }]).text;
  assert.equal(say('schedule', { cadence: 'daily', at: '09:00', timezone: 'Asia/Jerusalem' }), `Every day at ${clockText('09:00')}`);
  assert.equal(say('schedule', { cadence: 'weekly', weekday: 0, at: '08:30' }), `Mondays at ${clockText('08:30')}`);
  assert.equal(say('schedule', { cadence: 'interval', every_min: 15 }), 'Every 15 min');
  assert.equal(say('schedule', { cadence: 'cron', expr: '0 9 * * 1-5' }), `Weekdays at ${clockText('09:00')}`);
  assert.equal(say('webhook'), 'Webhook');
  assert.equal(say('event', { event_kind: 'review_changed' }), 'On review changed');
  assert.equal(say('event', { event_kind: 'improvement_run_finished' }), 'On improvement finished');
  assert.equal(say('chat', { channel: 'slack' }), 'From Slack');
});

test('several ways: the first shows, the tooltip has them all with their timezones', () => {
  const l = startsLabel([{ kind: 'schedule', spec: { cadence: 'daily', at: '09:00', timezone: 'Asia/Jerusalem' } }, { kind: 'webhook', spec: {} }], [task({})]);
  assert.equal(l.text, `Every day at ${clockText('09:00')}`);
  assert.equal(l.more, 2);
  assert.equal(l.all, `Every day at ${clockText('09:00')} · Asia/Jerusalem\nWebhook\nEvery day at ${clockText('02:00')} · UTC (scheduled task Nightly)`);
});

test('only enabled tasks that launch a workflow count', () => {
  const by = tasksByWorkflow([task({ id: 'a' }), task({ id: 'b', enabled: false }), task({ id: 'c', kind: 'prompt' }), task({ id: 'd', workflow_id: 'other' })]);
  assert.deepEqual([...by].map(([k, v]) => [k, v.map((t) => t.id)]), [['wf', ['a']], ['other', ['d']]]);
});
