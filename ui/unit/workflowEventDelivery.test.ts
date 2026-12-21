import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { buildTriggerSpec, defaultTriggerForm, EVENT_KINDS, formFromTrigger, validateTriggerForm } from '../src/modules/workflows/triggerForm.ts';
import { deliveryNotes, exampleEvent, scheduleZoneSummary, testEventFilter } from '../src/modules/workflows/triggerDelivery.ts';
import type { WorkflowTrigger } from '../src/lib/api/types.ts';

const event: WorkflowTrigger = { id: 't', workflow_id: 'wf', created_at: '', enabled: true, kind: 'event', revision: 2,
  spec: { event_kind: 'review_changed', filter_json: { status: 'done' } } };

test('the inbox is opt-in, persisted with a bounded age, and independent of the separate schedule limit', () => {
  const form = formFromTrigger(event);
  assert.equal(buildTriggerSpec(form).queue_if_busy, undefined);
  form.queueIfBusy = true;
  form.maxQueueMinutes = 15;
  const spec = buildTriggerSpec(form);
  assert.equal(spec.max_queue_minutes, 15);
  assert.equal(spec.queue_if_busy, true);
  assert.equal(formFromTrigger({ ...event, spec }).maxQueueMinutes, 15);
  for (const maxQueueMinutes of [0, -1, 1.5, 1441, NaN]) assert.ok(validateTriggerForm({ ...form, maxQueueMinutes }).maxQueueMinutes);
  assert.equal(buildTriggerSpec({ ...form, queueIfBusy: false }, spec).queue_if_busy, undefined);
  assert.equal(buildTriggerSpec({ ...form, kind: 'schedule' }).max_queue_minutes, undefined);
  assert.equal(buildTriggerSpec({ ...form, kind: 'schedule', limitQueue: true }).max_queue_minutes, 15);
});

test('test events are local and compare all fields including type, workspace, null and missing', () => {
  for (const [kind] of EVENT_KINDS) assert.equal(testEventFilter(kind, '{}', exampleEvent(kind)), 'Matches the filter.');
  const match = (filter: string, json: string) => testEventFilter('review_changed', filter, json, 'ws');
  assert.match(match('{"session_id":null}', '{}'), /No match.*session_id/);
  assert.match(match('{"session_id":null}', '{"session_id":null}'), /^Matches/);
  assert.match(match('{"status":"done","review_id":"a"}', '{"status":"done","review_id":"b"}'), /No match.*review_id/);
  assert.match(match('{}', '{"workspace_id":"other"}'), /another workspace/);
  assert.match(match('{}', '{"type":"insight_ready"}'), /kind differs/);
  assert.match(match('{}', '[]'), /JSON object/);
  assert.match(testEventFilter('improvement_run_finished', '{"pending":0}', '{"pending":"0"}'), /No match/);
});

test('interval, local daily, UTC and all-hour cron summaries explain the right clock', () => {
  const form = defaultTriggerForm();
  assert.match(scheduleZoneSummary(form), /elapsed minutes/);
  const daily = { ...form, cadence: 'daily', timezone: 'America/New_York' };
  assert.match(scheduleZoneSummary(daily), /09:00 in America\/New_York.*first occurrence.*gap/);
  assert.match(scheduleZoneSummary({ ...daily, timezone: '' }), /UTC never changes/);
  assert.match(scheduleZoneSummary({ ...daily, cadence: 'cron' }), /all-hour expressions/);
});

test('diagnostics require three no-op runs and avoid suggesting an existing filter', () => {
  const stats = { waiting: 14, duplicates: 2, expired: 4, overflow: 1, overlap_sha: 'abcdef0123456789', no_op_runs: 2 };
  const lines = deliveryNotes({ ...event, event_stats: stats });
  assert.equal(lines.length, 2);
  assert.match(lines[0], /14 of 16 waiting.*2 duplicates.*4 expired.*1 skipped/);
  assert.match(lines[1], /abcdef012345/);
  assert.match(deliveryNotes({ ...event, event_stats: { ...stats, no_op_runs: 3 } })[2], /filtering by review_id/);
});

test('pause all confirms approval impact, sends only revision-guarded disables and reloads after conflicts', async () => {
  const requests: string[] = [];
  const messages: string[] = [];
  const ctx = componentFunctions(new URL('../src/modules/workflows/TriggersPanel.svelte', import.meta.url), ['pauseAll'], {
    alive: true, toggling: null, workflowId: 'wf', workflowName: 'Test', mutationSeq: 0,
    enabledRows: [event, { ...event, id: 'other' }], pendingApprovalWarning: async () => ' 1 approval pending.',
    confirmer: { ask: async (copy: string) => { messages.push(copy); return true; } },
    api: { patch: async (path: string, body: object) => { requests.push(path + JSON.stringify(body)); if (path.endsWith('other')) throw Error(); } },
    load: async () => { messages.push('refresh'); }, toasts: { error: (msg: string) => messages.push(msg), success: assert.fail },
  });
  await ctx.pauseAll();
  assert.equal(requests.length, 2);
  assert.equal(requests[0], '/workflow-triggers/t{"enabled":false,"expected_revision":2}');
  assert.match(messages[0], /Admitted runs can finish.*1 approval pending/);
  assert.equal(messages[1], 'refresh');
  assert.match(messages[2], /1 of 2/);
  assert.equal(ctx.toggling, null);
});
