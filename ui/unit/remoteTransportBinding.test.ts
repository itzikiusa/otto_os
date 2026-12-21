import { test } from 'node:test';
import assert from 'node:assert/strict';
import { getBoundRemoteTransport } from '../src/lib/remoteTransportBinding.ts';

test('a socket opened before pairing uses the current guard, including after replacement', async () => {
  assert.equal(getBoundRemoteTransport(), undefined);
  const api = await import('../src/lib/remoteComputer.ts');
  const machine = { machineId: 'local', origin: 'https://test.invalid', fingerprint: null };
  const first = api.resetSharedRemoteActionGuard(machine);
  assert.equal(getBoundRemoteTransport()?.guard, first);
  assert.equal(getBoundRemoteTransport()?.prepareWsSend({ type: 'ping' })._target_machine.machine_id, 'local');
  first.markUnverifiedReconnect();
  assert.throws(() => getBoundRemoteTransport()?.prepareWsSend({ type: 'ping' }), api.MachineIdentityMismatchError);
  const next = api.resetSharedRemoteActionGuard({ ...machine, machineId: 'second' });
  assert.equal(getBoundRemoteTransport()?.guard, next);
  assert.equal(getBoundRemoteTransport()?.prepareWsSend({ type: 'ping' })._target_machine.machine_id, 'second');
});
