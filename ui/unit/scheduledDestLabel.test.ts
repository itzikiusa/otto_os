// A scheduled task row's destination label and its tooltip.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { destLabel, destTitle } from '../src/modules/scheduled-tasks/destLabel.ts';

test('each destination is worded', () => {
  assert.equal(destLabel({ destination: { type: 'slack' } }), 'Sends to Slack');
  assert.equal(destLabel({ destination: { type: 'email', to: 'a@b.c' } }), 'Emails a@b.c');
  assert.equal(destLabel({ destination: { type: 'none' } }), 'Report kept in Otto');
});

test('the tooltip names the exact target when known', () => {
  assert.equal(destTitle({ destination: { type: 'webhook', url: 'https://x.test/h' } }), 'https://x.test/h');
  assert.equal(destTitle({ destination: { type: 'telegram', chat_id: '42' } }), 'Chat / channel 42');
  assert.equal(destTitle({ destination: { type: 'slack' } }), 'Sends to Slack');
});
