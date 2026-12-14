import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const notice = { title: 'Private title', body: 'Private summary', argument: 'Private argument' };

function fixture() {
  let saved: string | null = null;
  let blocked = false;
  const { notificationPreviews } = loadSource(
    new URL('../src/lib/stores/notificationPreviews.svelte.ts', import.meta.url),
    { '../storage': {
      lsGet: () => saved,
      lsSet: (_: string, value: string) => { if (!blocked) saved = value; },
      lsRemove: () => { if (!blocked) saved = null; },
    } },
    { window: undefined },
  );
  const calls: string[] = [];
  const banners: unknown[] = [];
  const permission = { granted: true, request: () => 'denied' };
  const { sendNativeNotice } = loadSource(new URL('../src/lib/stores/nativeNotice.ts', import.meta.url), {
    './notificationPreviews.svelte': { notificationPreviews },
    '@tauri-apps/api/core': { invoke: async (cmd: string, payload: unknown) => {
      calls.push(cmd);
      if (cmd.endsWith('|is_permission_granted')) return permission.granted;
      if (cmd.endsWith('|request_permission')) return permission.request();
      if (cmd.endsWith('|notify')) banners.push(structuredClone(payload));
    } },
  });
  return { sendNativeNotice, notificationPreviews, permission, calls, banners, block: () => { blocked = true; } };
}

test('the desktop banner keeps normal previews by default, with reversible local privacy', async () => {
  const f = fixture();
  await f.sendNativeNotice(notice);
  assert.equal(f.notificationPreviews.set(true), true);
  await f.sendNativeNotice(notice);
  assert.equal(f.notificationPreviews.set(false), true);
  await f.sendNativeNotice(notice);
  assert.deepEqual(f.banners, [
    { options: { title: notice.title, body: notice.body } },
    { options: { title: 'Otto', body: 'Open Otto to view this notification.' } },
    { options: { title: notice.title, body: notice.body } },
  ]);
});

test('a preview change during the permission dialog applies before display', async () => {
  const f = fixture();
  f.permission.granted = false;
  f.permission.request = () => { f.notificationPreviews.set(true); return 'granted'; };
  await f.sendNativeNotice(notice);
  assert.equal(f.banners.length, 1);
  assert.doesNotMatch(JSON.stringify(f.banners), /Private/);
});

test('a declined permission never sends or repeats the prompt', async () => {
  const f = fixture();
  f.permission.granted = false;
  await f.sendNativeNotice(notice);
  await f.sendNativeNotice(notice);
  assert.equal(f.calls.filter(name => name.endsWith('|request_permission')).length, 1);
  assert.deepEqual(f.banners, []);
});

test('blocked writes report failure and retain the previous preference', () => {
  const f = fixture();
  f.block();
  assert.equal(f.notificationPreviews.set(true), false);
  assert.equal(f.notificationPreviews.hidden, false);
});
