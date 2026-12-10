// The build log / artefact download never holds the file in the page:
// the desktop app asks the daemon to write it into Downloads (no response
// body read at all); a browser with a save picker streams chunk by chunk.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const SRC = new URL('../src/modules/ci/jenkins/artifactDownload.ts', import.meta.url);
const LOG = '/jenkins/controllers/c1/log/download?job=team%2Fapp&number=7&errors=true';
const ART = '/jenkins/controllers/c1/artifact?job=team%2Fapp&number=7&path=out%2Fbig.bin';

/** A response whose body may only be read as a stream. */
function streamOnly(chunks: Uint8Array[]): Response {
  const body = new ReadableStream<Uint8Array>({
    start(c) {
      for (const ch of chunks) c.enqueue(ch);
      c.close();
    },
  });
  const r = new Response(body, { headers: { 'content-length': String(chunks.reduce((n, c) => n + c.byteLength, 0)) } });
  for (const m of ['blob', 'arrayBuffer', 'text', 'json', 'bytes', 'formData'] as const) {
    Object.defineProperty(r, m, { value: () => { throw new Error(`the page read the whole body with ${m}()`); } });
  }
  return r;
}

function load(opts: { desktop: boolean; picker?: () => Promise<unknown>; post?: (path: string) => Promise<unknown>; fetched?: () => Response }) {
  const calls = { posts: [] as string[], revealed: [] as string[], gets: [] as string[] };
  const mod = loadSource(SRC, {
    '../../../lib/api/client': {
      api: { long: { post: (path: string) => { calls.posts.push(path); return opts.post!(path); } } },
      authedResponse: async (path: string) => {
        calls.gets.push(path);
        if (!opts.fetched) throw new Error('the page fetched the download itself');
        return opts.fetched();
      },
      isAbortError: (e: unknown) => (e as Error)?.name === 'AbortError',
    },
    '../../../lib/downloadBlob': { downloadBlobUrl: () => { throw new Error('buffered into a Blob'); } },
    '../../../lib/pathLinks/open': {
      canRevealInFinder: () => opts.desktop,
      revealInFinder: async (p: string) => { calls.revealed.push(p); },
    },
  }, { window: opts.picker ? { showSaveFilePicker: opts.picker } : {}, navigator: { webdriver: false }, ReadableStream, Blob });
  return { download: mod.streamArtifactDownload as (p: string, n: string, s: AbortSignal, cb: (p: { loaded: number; total: number | null }) => void) => Promise<boolean>, calls };
}

test('the desktop app saves into Downloads through the daemon and reads no body', async () => {
  for (const [path, save] of [
    [LOG, '/jenkins/controllers/c1/log/download/save?job=team%2Fapp&number=7&errors=true'],
    [ART, '/jenkins/controllers/c1/artifact/save?job=team%2Fapp&number=7&path=out%2Fbig.bin'],
  ]) {
    const { download, calls } = load({ desktop: true, post: async () => ({ path: '/Users/me/Downloads/app-7.log', bytes: 150_000_000 }) });
    const seen: number[] = [];
    assert.equal(await download(path, 'app-7.log', new AbortController().signal, (p) => seen.push(p.loaded)), true);
    assert.deepEqual(calls.posts, [save]);
    assert.deepEqual(calls.gets, [], 'no GET of the file in the page');
    assert.deepEqual(calls.revealed, ['/Users/me/Downloads/app-7.log']);
    assert.deepEqual(seen, [150_000_000]);
  }
});

test('cancelling a desktop save is not an error and reveals nothing', async () => {
  const ac = new AbortController();
  const { download, calls } = load({
    desktop: true,
    post: async () => {
      ac.abort();
      throw Object.assign(new Error('aborted'), { name: 'AbortError' });
    },
  });
  assert.equal(await download(LOG, 'app-7.log', ac.signal, () => {}), false);
  assert.deepEqual(calls.revealed, []);
});

test('a failed desktop save surfaces the daemon error', async () => {
  const { download } = load({ desktop: true, post: async () => { throw new Error('an agent session cannot save files'); } });
  await assert.rejects(download(LOG, 'app-7.log', new AbortController().signal, () => {}), /agent session/);
});

test('a browser with a save picker streams chunk by chunk to the file', async () => {
  const written: number[] = [];
  let closed = false;
  const picker = async () => ({
    createWritable: async () => ({
      write: async (c: Uint8Array) => { written.push(c.byteLength); },
      close: async () => { closed = true; },
    }),
  });
  const chunks = Array.from({ length: 40 }, () => new Uint8Array(64 * 1024));
  const { download, calls } = load({ desktop: false, picker, fetched: () => streamOnly(chunks) });
  assert.equal(await download(LOG, 'app-7.log', new AbortController().signal, () => {}), true);
  assert.deepEqual(calls.posts, [], 'no daemon-side save outside the desktop app');
  assert.equal(written.length, 40);
  assert.ok(written.every((n) => n === 64 * 1024));
  assert.ok(closed);
});
