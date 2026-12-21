// Exercise the actual document-start script, without bundling a browser mock.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const bootstrap = readFileSync(new URL('../../apps/desktop/src-tauri/src/native/bridge.js', import.meta.url), 'utf8');

test('the documented desktop commands and argument keys match the Rust bridge', () => {
  const read = (path: string) => readFileSync(new URL('../../' + path, import.meta.url), 'utf8');
  const doc = read('docs/contracts/desktop.md');
  const rust = read('apps/desktop/src-tauri/src/native/bridge.rs');
  const names = [...doc.matchAll(/^([a-z_:|]+)\(([^)]*)\)$/gm)].map(([signature]) => signature);
  // Browser actions have their own nested match and unknown-command arm.
  // Stop at the outer fallback so the remaining desktop commands count too.
  const start = rust.lastIndexOf('match command.as_str() {');
  const end = rust.lastIndexOf('_ => Err("Unknown desktop command"');
  assert.ok(start >= 0 && end > start);
  const dispatch = rust.slice(start, end);
  const argumentsOf = (body: string) =>
    [...body.matchAll(/(?:\(\s*&args,\s*|&args\[)"(\w+)"/g)].map(([, key]) => key).join(', ');
  // The close guard is synchronous so it is applied in WebKit delivery order.
  const guard = rust.match(/if command == "(window_guard)"[^{}]*\{([\s\S]+?)\n    \}/);
  assert.ok(guard);
  const handlers = [guard[1] + '(' + argumentsOf(guard[2]) + ')'];
  const arms = dispatch.split(/^[ \t]+"([^"]+)" =>/m);
  for (let i = 1; i < arms.length; i += 2) handlers.push(arms[i] + '(' + argumentsOf(arms[i + 1]) + ')');
  assert.ok(names.length >= 94);
  assert.deepEqual(handlers.sort(), names.sort());
  assert.doesNotMatch(read('apps/desktop/src-tauri/Cargo.lock'), /^name = "tauri(?:-|")/m);
  assert.doesNotMatch(read('ui/package-lock.json'), /"@tauri-apps\//);
});

interface Envelope {
  key: string;
  documentId: string;
  id: number;
  command: string;
  args: Record<string, unknown>;
}
interface Bridge {
  metadata: { currentWebview: { label: string } };
  invoke(command: string, args?: Record<string, unknown>): Promise<unknown>;
  transformCallback(receive: (e: { payload: unknown }) => void): number;
  unregisterCallback(id: number): void;
  receive(event: string, payload: unknown): void;
  reply(documentId: string, id: number, ok: boolean, value: unknown): void;
}
function setup(url = 'tauri://localhost/index.html?embed=1#/git', subframe = false) {
  const messages: Envelope[] = [];
  const window = {
    ipc: { postMessage: (raw: string) => messages.push(JSON.parse(raw)) },
    __OTTO_DESKTOP__: undefined as Bridge | undefined,
  };
  const document = { addEventListener() {} };
  runInNewContext(bootstrap + '(...["otto-pane-main", "test-key"]);', {
    window, document, top: subframe ? {} : window, location: new URL(url),
    crypto: webcrypto, queueMicrotask, atob,
  });
  return { bridge: window.__OTTO_DESKTOP__, messages };
}

test('the desktop bridge belongs only to the bundled top document', () => {
  assert.equal(setup(undefined, true).bridge, undefined);
  for (const url of ['file:///index.html', 'https://localhost/', 'tauri://localhost:7070/', 'tauri://user@localhost/',
    'tauri://localhost/file-preview.html', 'otto-preview://localhost/index.html']) {
    assert.equal(setup(url).bridge, undefined, url);
  }
  const host = setup().bridge!;
  assert.equal(host.metadata.currentWebview.label, 'otto-pane-main');
  assert.ok(Object.isFrozen(host));
  assert.ok(Object.isFrozen(host.metadata.currentWebview));
});

test('a stale document reply cannot resolve an invocation after reload', async () => {
  const a = setup();
  const b = setup();
  const one = a.bridge!.invoke('windows_registry');
  const two = b.bridge!.invoke('windows_registry');
  const [old, fresh] = [a.messages[0], b.messages[0]];
  assert.equal(old.key, 'test-key');
  assert.equal(old.id, fresh.id);
  assert.notEqual(old.documentId, fresh.documentId);
  b.bridge!.reply(old.documentId, old.id, true, 'obsolete');
  b.bridge!.reply(fresh.documentId, fresh.id, true, 'current');
  a.bridge!.reply(old.documentId, old.id, false, 'window closed');
  assert.equal(await two, 'current');
  await assert.rejects(one, /window closed/);
});

test('window close listeners set the guard through the last unlisten and clean up queued deliveries', async () => {
  const { bridge: api, messages } = setup();
  const results: unknown[] = [];
  const event = 'otto://close-requested';
  const ids = [1, 2].map(() => api!.transformCallback((e) => results.push(e.payload)));
  await assert.rejects(api!.invoke('plugin:event|listen', {
    event, handler: ids[0], target: { kind: 'Webview', label: 'foreign' },
  }), /current view/);
  assert.equal(messages.length, 0);
  for (const id of ids) {
    const ready = api!.invoke('plugin:event|listen', { event, handler: id });
    const guard = messages.at(-1)!;
    assert.equal(guard.command, 'window_guard');
    assert.equal(guard.args.enabled, true);
    api!.reply(guard.documentId, guard.id, true, null);
    assert.equal(await ready, id);
  }
  api!.receive(event, 'first');
  await Promise.resolve();
  assert.deepEqual(results, ['first', 'first']);
  api!.receive(event, 'last');
  api!.unregisterCallback(ids[0]);
  await api!.invoke('plugin:event|unlisten', { event, eventId: ids[0] });
  assert.equal(messages.length, 2);
  assert.deepEqual(results, ['first', 'first', 'last']);
  const gone = api!.invoke('plugin:event|unlisten', { event, eventId: ids[1] });
  const guard = messages.at(-1)!;
  assert.equal(guard.args.enabled, false);
  api!.reply(guard.documentId, guard.id, true, null);
  await gone;
});

test('clipboard binary data survives transport without UTF-8 conversion', async () => {
  const { bridge: api, messages } = setup();
  for (const name of ['clipboard_icon', 'clipboard_image']) {
    const data = api!.invoke(name);
    const call = messages.at(-1)!;
    api!.reply(call.documentId, call.id, true, 'AAD/gA==');
    assert.deepEqual([...new Uint8Array(await data as ArrayBuffer)], [0, 0, 255, 128]);
  }
});
