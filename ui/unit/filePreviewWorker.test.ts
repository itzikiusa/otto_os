import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

test('HTML previews never enter the service worker app-shell path', async () => {
  const origin = 'https://otto.invalid';
  let dispatch!: (event: { request: Request; respondWith: (response: Promise<Response>) => void }) => void;
  const self = {
    location: { origin },
    addEventListener(type: string, callback: typeof dispatch) {
      if (type === 'fetch') dispatch = callback;
    },
  };
  runInNewContext(readFileSync(new URL('../public/sw.js', import.meta.url), 'utf8'), {
    URL, self, fetch: async () => new Response('shell'),
  });
  function intercepted(path: string) {
    let pending: Promise<Response> | undefined;
    dispatch({ request: new Request(origin + path), respondWith(response) { pending = response; } });
    return pending;
  }
  assert.equal(intercepted('/file-preview.html'), undefined);
  assert.equal(intercepted('/file-preview.html?open=1'), undefined);
  assert.equal(await (await intercepted('/'))?.text(), 'shell');
});
