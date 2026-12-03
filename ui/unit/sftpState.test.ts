import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
test('failed first listing retains attempted state until explicit retry', async () => {
  let calls = 0;
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    '../api/client': { api: { get: async () => { calls++; throw new Error('authentication failed'); } } },
  });
  await sftp.list('ssh');
  assert.equal(sftp.state('ssh').attempted, true);
  assert.equal(sftp.state('ssh').loading, false);
  assert.match(sftp.state('ssh').error, /authentication failed/);
  assert.equal(calls, 1);
});
test('transfer polling waits through finalizing and returns completed bytes', async () => {
  let polls = 0;
  const base = { id: 'transfer', direction: 'download', local_path: '/fixture/out', remote_path: '/fixture/source', bytes: 12, total_bytes: 12, elapsed_secs: 1, error: null };
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    '../api/client': { api: {
      post: async () => ({ ...base, status: 'running' }),
      get: async () => [{ ...base, status: ++polls === 1 ? 'finalizing' : 'completed' }],
    } },
  }, { setTimeout: (fn: () => void) => { queueMicrotask(fn); return 0; } });
  const result = await sftp.download('ssh', '/fixture/source', '/fixture/out');
  assert.equal(polls, 2);
  assert.equal(result.bytes, 12);
  assert.equal(result.local_path, '/fixture/out');
});

test('submitting a second SFTP path during a slow listing aborts the first and navigates (#51)', async () => {
  const signals: Array<AbortSignal | undefined> = [];
  let resolveFirst!: (v: unknown) => void;
  let calls = 0;
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    '../api/client': {
      api: {
        get: async (url: string, signal?: AbortSignal) => {
          calls++;
          signals.push(signal);
          if (calls === 1) {
            return await new Promise((res) => { resolveFirst = res; });
          }
          assert.match(url, /path=%2Fsecond/);
          return { path: '/second', entries: [{ name: 'b.txt', kind: 'file', size: 1, perms: '-rw-r--r--' }], truncated: false };
        },
      },
    },
  });
  const first = sftp.navigate('ssh', '/first');
  const second = sftp.navigate('ssh', '/second');
  await second;
  assert.equal(signals[0]?.aborted, true, 'first slow listing must be aborted');
  assert.equal(sftp.state('ssh').cwd, '/second');
  assert.equal(sftp.state('ssh').entries[0]?.name, 'b.txt');
  assert.equal(sftp.state('ssh').loading, false);
  resolveFirst({ path: '/first', entries: [{ name: 'stale.txt', kind: 'file', size: 1, perms: '-rw-r--r--' }], truncated: false });
  await first;
  assert.equal(sftp.state('ssh').cwd, '/second', 'late first response must not overwrite second');
});

test('transfer waiter ignores an in-flight GET started before waiter registration', async () => {
  let resolveStaleGet!: (v: unknown) => void;
  let getCount = 0;
  const started = {
    id: 'up-1',
    direction: 'upload',
    local_path: '/tmp/file.bin',
    remote_path: '/remote/file.bin',
    bytes: 0,
    total_bytes: 100,
    elapsed_secs: 0,
    status: 'running',
    error: null,
  };
  const { sftp } = loadSource(
    new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url),
    {
      '../api/client': {
        api: {
          get: async () => {
            getCount++;
            if (getCount === 1) {
              return await new Promise((res) => { resolveStaleGet = res; });
            }
            return [{ ...started, bytes: 100, status: 'completed' }];
          },
          post: async () => started,
        },
      },
    },
    { setTimeout: (fn: () => void) => { queueMicrotask(fn); return 0; }, clearTimeout: () => {} },
  );

  // Start a transfer-list poll BEFORE the upload POST starts.
  const release = sftp.retainTransferPoller('ssh');
  assert.equal(getCount, 1);

  // Start the upload while that earlier GET is still in flight.
  const uploadPromise = sftp.uploadTo('ssh', '/tmp/file.bin', '/remote/file.bin');
  await Promise.resolve();
  await Promise.resolve();

  // The earlier GET arrives without 'up-1'; it must NOT reject the new waiter.
  resolveStaleGet([]);
  await uploadPromise;
  assert.equal(getCount, 2, 'must wait for a poll started after registration');
  release();
});
