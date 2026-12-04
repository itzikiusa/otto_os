import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load() {
  const asked: { message: string; opts: Record<string, unknown> }[] = [];
  const outward = loadSource(new URL('../src/lib/confirmOutward.ts', import.meta.url), {
    './confirm.svelte': { confirmer: { ask: async (message: string, opts: Record<string, unknown>) => { asked.push({ message, opts }); return true; } } },
  });
  const mod = loadSource(new URL('../src/modules/personal-agents/routineDelivery.ts', import.meta.url), { '../../lib/confirmOutward': outward });
  return { mod, asked };
}

const AGENT_SLACK = { type: 'slack', chat_id: 'C-agent' };
const AS_ME = 'Brief me\n\n[Deliver: post the result to Slack as the user in #team with the slack_post_message tool, as yourself acting for the user. Post it once.]';

test('a routine confirms its own destination, not the agent default', async () => {
  const { mod, asked } = load();
  // Own Slack override beats the agent's.
  assert.equal(mod.routineDest({ directive: 'x', delivery: { type: 'slack', chat_id: 'C-own' } }, AGENT_SLACK).where, 'the Slack channel C-own');
  // Chat-only override: nothing leaves, even though the agent delivers.
  assert.equal(mod.routineDest({ directive: 'x', delivery: { type: 'none' } }, AGENT_SLACK), null);
  // No override: the agent's delivery.
  assert.equal(mod.routineDest({ directive: 'x', delivery: null }, AGENT_SLACK).where, 'the Slack channel C-agent');
  // Slack as you: its channel and identity, though its stored delivery is none.
  const me = mod.routineDest({ directive: AS_ME, delivery: { type: 'none' } }, null);
  assert.equal(me.where, 'the Slack channel #team, posted as you');
  assert.match(me.who, /written by you/);

  assert.equal(await mod.confirmRoutineRun('Brief', { directive: 'x', delivery: { type: 'none' } }, AGENT_SLACK), true);
  assert.equal(asked.length, 0);
  await mod.confirmRoutineRun('Brief', { directive: AS_ME, delivery: { type: 'none' } }, null);
  assert.equal(asked.length, 1);
  assert.match(asked[0].message, /Where: the Slack channel #team, posted as you/);
});

test('resume names every outward destination of the enabled routines', async () => {
  const { mod, asked } = load();
  assert.equal(await mod.confirmResume('Scout', [{ directive: 'x', enabled: true, delivery: { type: 'none' } }], AGENT_SLACK), true);
  assert.equal(asked.length, 0);
  await mod.confirmResume('Scout', [
    { directive: 'a', enabled: true, delivery: null },
    { directive: 'b', enabled: true, delivery: null },
    { directive: AS_ME, enabled: true, delivery: { type: 'none' } },
    { directive: 'c', enabled: false, delivery: { type: 'email', to: 'x@y.z' } },
  ], AGENT_SLACK);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].opts.confirmLabel, 'Resume');
  assert.match(asked[0].message, /Where: the Slack channel C-agent; the Slack channel #team, posted as you\n/);
  assert.doesNotMatch(asked[0].message, /x@y\.z/);
});
