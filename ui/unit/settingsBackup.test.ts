import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const exported = { settings: { default_provider: 'demo' }, excluded_keys: [], export_format: 1 };
const snapshot = { settings: exported.settings, excluded_keys: [], backup_format: 1,
  manifest: { snapshot_at: '2026-01-01T00:00:00Z', workspace_names: [], workspace_count: 0, migration_level: '1', daemon_version: '1' } };

function backup() {
  const events: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/BackupRestore.svelte', import.meta.url),
    ['importSettings', 'restoreState', 'applySettingsFile'], {
      readingSettings: false, importing: false, restoring: false, alive: true, plural: () => 'one',
      toasts: { error: () => events.push('error'), success: () => events.push('success') },
      toastError: () => events.push('error'),
      auth: { refreshMeta: async () => { events.push('refresh'); return true; } },
      api: { post: async (url: string) => events.push(url) },
      confirmer: { ask: async () => { events.push('confirm'); return true; } },
    });
  const file = (data: unknown, text = async () => JSON.stringify(data)) =>
    ({ target: { files: [{ name: 'sample.json', text }], value: 'sample.json' } });
  return { c, events, file };
}

test('invalid settings files stop before confirmation and allow retry', async () => {
  const { c, events, file } = backup();
  for (const input of [{}, null, [], { settings: [] }, { settings: 7 }]) {
    await c.importSettings(file(input));
    await c.restoreState(file(input));
  }
  assert.deepEqual(events, Array(10).fill('error'));
});

test('imports and manifest restores refresh provider metadata before returning to the pickers', async () => {
  const { c, events, file } = backup();
  await c.importSettings(file(exported));
  await c.restoreState(file(snapshot));
  assert.deepEqual(events, ['confirm', '/settings/import', 'refresh', 'success',
    'confirm', '/state/restore', 'refresh', 'success']);
});

test('overlapping settings file reads cannot replace one another’s confirmation', async () => {
  const { c, events, file } = backup();
  const gate = deferred<string>();
  const reading = c.importSettings(file(null, () => gate.promise));
  await c.restoreState(file(snapshot));
  assert.deepEqual(events, []);
  gate.resolve(JSON.stringify(exported));
  await reading;
  assert.equal(c.importing, false);
});

test('leaving settings while reading a file cancels pending confirmation', async () => {
  const { c, events, file } = backup();
  const reading = c.restoreState(file(snapshot));
  c.alive = false;
  await reading;
  assert.deepEqual(events, []);
});

test('reject a malformed manifest before asking for a restore', async () => {
  const { c, events, file } = backup();
  await c.restoreState(file({ ...snapshot, manifest: {} }));
  assert.deepEqual(events, ['error']);
});

test('cancel before saving leaves the file trigger reusable and the daemon untouched', async () => {
  const { c, events, file } = backup();
  c.confirmer.ask = async () => false;
  const input = file(exported);
  await c.importSettings(input);
  assert.equal(input.target.value, '');
  assert.equal(c.readingSettings, false);
  assert.deepEqual(events, []);
});

function gitBackup() {
  const requests: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/GitBackup.svelte', import.meta.url),
    ['perform', 'sync', 'loadStatus', 'reset', 'chooseRepo', 'previewRestore', 'restoreSnapshot', 'previewExport', 'writeSnapshot'], {
      asking: false, busy: false, generation: 1, remote: 'origin', repoPath: '/repo', status: { branch: 'main', head: 'first' },
      restorePreview: { can_restore: true, preview_token: 'old' }, reviewed: true, conflicts: 'skip_existing',
      preview: { token: 'prior' }, exported: false, error: '', notice: '', browsing: false, loadErrorText: String,
      confirmer: { ask: async () => true },
      api: { post: async (path: string) => { requests.push(path); throw new Error('offline'); } },
    });
  return { c, requests };
}

test('a superseded Git backup confirmation cannot push after leaving the repository', async () => {
  const { c, requests } = gitBackup();
  const pending = c.sync('push');
  c.generation++; // onDestroy while the global confirmation sheet is open
  await pending;
  assert.deepEqual(requests, []);
  await c.sync('push');
  assert.deepEqual(requests, ['/state/git/sync']);
});

test('a failed Git restore re-preview retires the earlier review and token', async () => {
  const { c, requests } = gitBackup();
  await c.previewRestore();
  assert.match(c.error, /offline/);
  await c.restoreSnapshot();
  assert.equal(c.reviewed, false);
  assert.deepEqual(requests, ['/state/git/restore/preview']);
});

test('failed Git snapshot re-preview cannot offer the former write again', async () => {
  const { c, requests } = gitBackup();
  await c.previewExport();
  await c.writeSnapshot();
  assert.deepEqual(requests, ['/state/git/preview']);
});

test('changing the Git backup repository does not reuse an unrelated commit message or remote', () => {
  const { c } = gitBackup();
  c.message = 'snapshot of project A';
  c.chooseRepo('/other');
  assert.equal(c.message, '');
  assert.equal(c.remote, '');
});
