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
    ['perform', 'sync', 'loadStatus', 'reset', 'chooseRepo', 'previewRestore', 'restoreSnapshot', 'previewExport', 'writeSnapshot', 'commitSnapshot', 'useStatus', 'refresh', 'hasMoved'], {
      asking: false, busy: false, generation: 1, remote: 'origin', repoPath: '/repo', status: { branch: 'main', head: 'first' }, seen: { branch: 'main', head: 'first' },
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

/** The daemon behind the page: `now` is what its repository looks like. */
function followed() {
  const now = { repo_path: '/repo', branch: 'main', head: 'first', remotes: ['origin', 'mirror'], dirty: false };
  const sent: Record<string, any>[] = [];
  const { c } = gitBackup();
  Object.assign(c, {
    status: { ...now }, preview: { token: 't', snapshot_digest: 'd' }, exported: true, message: 'Backup', preferenceKey: 'k',
    localStorage: { setItem() {} },
    api: { post: async (path: string, body: object) => {
      if (path === '/state/git/status') return { ...now };
      sent.push({ path, ...body });
      return { status: { ...now } };
    } },
  });
  return { c, now, sent };
}

test('Git backup: Commit, Fetch, Pull and Push name the commit the person saw, never one a background read brought', async () => {
  for (const [act, path] of [['commit', '/state/git/commit'], ['fetch', '/state/git/sync'], ['pull', '/state/git/sync'], ['push', '/state/git/sync']]) {
    const { c, now, sent } = followed();
    now.head = 'theirs';
    // The read lands while the person is already pressing the button.
    c.status = { ...now };
    c.hasMoved = () => false;
    await (act === 'commit' ? c.commitSnapshot() : c.sync(act));
    assert.deepEqual(sent.map((s) => [s.path, s.expected_head]), [[path, 'first']], act);
  }
});

test('Git backup: a repository that moved holds the actions until it is checked again', async () => {
  const moves: Record<string, any>[] = [{ head: 'theirs' }, { branch: 'elsewhere' }];
  for (const move of moves) {
    const { c, now, sent } = followed();
    Object.assign(now, move);
    await c.refresh();
    assert.equal(c.status.head, now.head, 'the status line follows');
    assert.equal(c.hasMoved(), true);
    await c.commitSnapshot();
    for (const action of ['fetch', 'pull', 'push']) await c.sync(action);
    assert.equal(sent.length, 0);
    assert.equal(c.message, 'Backup', 'and the message stays');
    await c.loadStatus();
    assert.equal(c.hasMoved(), false);
    await c.sync('pull');
    assert.equal(sent[0].expected_head, now.head);
  }
});

test('Git backup: a commit that lands while the snapshot is written is not taken as seen', async () => {
  const { c, now } = followed();
  now.head = 'theirs';
  c.api.post = async () => ({ token: 'n', snapshot_digest: 'd2', changes: [], status: { ...now } });
  await c.writeSnapshot();
  assert.equal(c.exported, true);
  assert.equal(c.hasMoved(), true);
});

test('Git backup: a background read never picks another remote', async () => {
  const { c, now, sent } = followed();
  now.remotes = ['mirror'];
  await c.refresh();
  assert.equal(c.remote, '');
  await c.sync('push');
  assert.equal(sent.length, 0);
  await c.previewExport();
  assert.equal(c.remote, '', 'nor does a preview');
  await c.loadStatus();
  assert.equal(c.remote, 'mirror', 'Check repository offers the first one');
});
