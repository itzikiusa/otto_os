import assert from 'node:assert/strict';
import { createServer } from 'node:net';
import { once } from 'node:events';
import { test } from 'node:test';
import { checkFixturePort } from '../e2e/fixture-port.ts';

test('a second fixture refuses a busy port without contacting its owner and can reuse it after teardown', async () => {
  let calls = 0;
  const first = createServer(socket => { calls++; socket.end(); });
  first.listen(0, '127.0.0.1');
  await once(first, 'listening');
  const address = first.address();
  assert.ok(address && typeof address === 'object');
  const port = String(address.port);
  try {
    await assert.rejects(checkFixturePort(port), /in use/);
    assert.equal(calls, 0);
  } finally {
    await new Promise<void>(resolve => first.close(() => resolve()));
  }
  await checkFixturePort(port);
  await checkFixturePort(port);
});

test('test daemon setup rejects invalid or automatically assigned ports', async () => {
  for (const port of ['', '0', '65536', '-1', '4.5', '75e2']) {
    await assert.rejects(checkFixturePort(port), /OTTO_E2E_PORT/);
  }
});
