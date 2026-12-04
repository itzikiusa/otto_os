// Live-browser engine state (lib/stores/browserLive.svelte.ts): the daemon's
// own readiness verdict decides "ready" (so a lighter / system / env build
// opens at once and an alternate download never unmounts a working stage),
// and device preview / inspector borrow Otto's Chromium without overwriting
// the saved per-device renderer preference.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load(native = true) {
  class ApiError extends Error {
    status = 0;
  }
  const { browserLive } = loadSource(new URL('../src/lib/stores/browserLive.svelte.ts', import.meta.url), {
    '../api/browserLive': {},
    '../live': { appLive: { connected: () => true } },
    '../api/client': { ApiError },
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
    '../nativeBrowser': { nativeBrowserAvailable: native },
    '../lazyModule': { announceModule() {} },
  });
  return browserLive;
}

const build = (b: string, installed: boolean) => ({ build: b, installed, version: '1', platform: 'mac-arm64', download_bytes: 1, label: b, sha256_pinned: true, path: null, source: null });
const settings = { build: 'chrome', headed: false, max_sessions: 6, idle_timeout_secs: 900, downloads: 'quarantine' };
const status = (over: Record<string, unknown> = {}) => ({ platform_supported: true, builds: [build('chrome', false), build('chrome-headless-shell', false)], settings, install: null, processes: 0, sessions: 0, ...over });

test('the daemon’s ready verdict wins: only the lighter build installed still opens', () => {
  const s = load();
  s.status = status({ ready: true, selected_build: 'chrome-headless-shell', builds: [build('chrome', false), build('chrome-headless-shell', true)] });
  assert.equal(s.engineState, 'ready');
  s.status = status({ ready: false, selected_build: null });
  assert.equal(s.engineState, 'missing');
});

test('a detected system browser is ready even where Otto has no download', () => {
  const s = load();
  s.status = status({ ready: true, platform_supported: true, download_supported: false });
  assert.equal(s.engineState, 'ready');
  s.status = status({ ready: false, platform_supported: false, download_supported: false });
  assert.equal(s.engineState, 'unsupported');
});

test('downloading an alternate build never unmounts a ready engine', () => {
  const s = load();
  const job = { build: 'chrome-headless-shell', version: '1', state: 'downloading', received_bytes: 1, total_bytes: 9, error: null, started_at: '', finished_at: null };
  s.status = status({ ready: true, install: job });
  assert.equal(s.engineState, 'ready');
  s.status = status({ ready: false, install: job });
  assert.equal(s.engineState, 'installing');
});

test('older daemons (no ready field) fall back to any installed build', () => {
  const s = load();
  s.status = status({ builds: [build('chrome', true), build('chrome-headless-shell', false)] });
  assert.equal(s.engineState, 'ready');
});

test('device preview / inspector borrow the remote renderer without touching the saved preference', () => {
  const s = load(true);
  assert.equal(s.pref, 'native');
  assert.equal(s.renderer, 'native');
  s.override = 'remote';
  assert.equal(s.renderer, 'remote');
  assert.equal(s.pref, 'native', 'the saved preference is untouched');
  s.override = null;
  assert.equal(s.renderer, 'native');
});

test('off the desktop app the renderer is always remote', () => {
  const s = load(false);
  s.override = 'native';
  assert.equal(s.renderer, 'remote');
});
