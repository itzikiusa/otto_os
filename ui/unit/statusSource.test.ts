// How a session's status is known (Session.status_source): the client's copy of
// the daemon's rule, for rows that arrive without it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { statusSourceOf } from '../src/lib/providerRegistry.ts';
import { withStatusSource } from '../src/lib/stores/sessionPatch.ts';
import type { MetaResp, Session } from '../src/lib/api/types.ts';

const agent = (provider: string) => ({ kind: 'agent', provider }) as Session;

test('claude and codex report their turns, other agents are read from the screen, the rest says nothing', () => {
  for (const p of ['claude', 'codex']) assert.equal(statusSourceOf(agent(p)), 'turns', p);
  for (const p of ['agy', 'grok', 'opencode', 'pi', 'muse', 'acme']) assert.equal(statusSourceOf(agent(p)), 'screen', p);
  assert.equal(statusSourceOf(agent('shell')), undefined);
  assert.equal(statusSourceOf({ kind: 'connection', provider: 'mysql' }), undefined);
  // A custom provider follows the family the daemon gives it.
  const meta = { provider_families: { acme: 'claude' } } as unknown as MetaResp;
  assert.equal(statusSourceOf(agent('acme'), meta), 'turns');
});

test('a bare row gets its source; a known one and a shell stay as they are', () => {
  assert.equal(withStatusSource(agent('agy'), null).status_source, 'screen');
  const known = { ...agent('agy'), status_source: 'turns' } as Session;
  assert.equal(withStatusSource(known, null), known);
  const shell = agent('shell');
  assert.equal(withStatusSource(shell, null), shell);
});
