// The rest of the Settings pages and the guest's page follow changes made
// elsewhere. The rules are those of settingsLive.test.ts: no loading state in
// the background, the last data stays when a read fails, typed text stays.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const page = (name: string) => new URL(`../src/modules/settings/${name}.svelte`, import.meta.url);
const loadErrorText = (e: Error) => e.message;
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));
const offline = async () => { throw new Error('offline'); };

// ---- The guest's page -----------------------------------------------------

test('Shared session: the access check brings the new title', async () => {
  const s = componentFunctions(new URL('../src/modules/share/SharePage.svelte', import.meta.url), ['recheckAccess', 'isCurrent', 'withDeadline'], {
    sessionId: 'a', token: 't', generation: 1, viewState: 'ok', termView: null, RECHECK_TIMEOUT_MS: 50,
    session: { id: 'a', title: 'Old' }, getSharedSession: async () => ({ id: 'a', title: 'New' }),
  });
  assert.equal(await s.recheckAccess(), true);
  assert.equal(s.session.title, 'New');
  s.getSharedSession = offline;
  s.ApiError = Error;
  s.isDeadLink = () => false;
  assert.equal(await s.recheckAccess(), false, 'and the next read waits longer');
  assert.equal(s.viewState, 'ok', 'a network blip keeps the terminal');
});

// ---- Phone access ---------------------------------------------------------

function phone(over: Record<string, unknown> = {}) {
  return componentFunctions(page('PhoneAccess'), ['refresh'], {
    loading: false, devicesLoading: false, switching: false, revokingAll: false, destroyed: false, busy: new Set(), loadSeq: 1, devicesSeq: 1,
    phoneDevice: { isPairedPhone: false }, status: { enabled: false }, devices: [{ id: 'd1' }], loadError: '', devicesError: '',
    phoneApi: { status: async () => ({ enabled: true }), devices: async () => [{ id: 'd1' }, { id: 'd2' }] },
    ...over,
  });
}

test('Phone access: a phone paired elsewhere and the serving state show without a loading state', async () => {
  const c = phone();
  const pending = c.refresh();
  assert.equal(c.loading || c.devicesLoading, false);
  await pending;
  assert.equal(c.status.enabled, true);
  assert.equal(c.devices.length, 2);
});

test('Phone access: a paired phone reads its own name again, and nothing it may not see', async () => {
  let own = 0;
  const c = phone({ phoneDevice: { isPairedPhone: true, refresh: async () => { own++; return true; } }, phoneApi: { status: offline, devices: offline } });
  assert.equal(await c.refresh(), true);
  assert.equal(own, 1);
});

test('Phone access: a failed read keeps the list; a change made here wins', async () => {
  const c = phone();
  c.phoneApi = { status: offline, devices: offline };
  assert.equal(await c.refresh(), false);
  assert.equal(c.devices.length, 1);
  assert.equal(c.devicesError + c.loadError, '');
  const own = phone();
  const pending = own.refresh();
  own.devices = [];
  own.devicesSeq++;
  await pending;
  assert.equal(own.devices.length, 0);
});

// ---- Channels -------------------------------------------------------------

function channels(over: Record<string, unknown> = {}) {
  const slack = { channel: 'slack', enabled: true, channel_id: 'C1' };
  return componentFunctions(page('Channels'), ['refresh'], {
    wsId: 'w1', integrationsFor: 'w1', loading: false, loadError: '', integrations: [slack], editOpen: false, editBusy: false, editChannel: 'slack', editNewer: false,
    loads: { begin: () => ({ current: true }) },
    api: { get: async () => [{ ...slack, enabled: false }] },
    ...over,
  });
}

test('Channels: a card switched off elsewhere shows it, with no loading state', async () => {
  const c = channels();
  const pending = c.refresh();
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.integrations[0].enabled, false);
  assert.equal(c.editNewer, false);
});

test('Channels: the open form keeps its fields and says the saved one changed', async () => {
  const c = channels({ editOpen: true });
  await c.refresh();
  assert.equal(c.editNewer, true);
  const other = channels({ editOpen: true, editChannel: 'telegram' });
  await other.refresh();
  assert.equal(other.editNewer, false, 'another channel changed');
});

test('Channels: a failed read, or one overtaken by a save here, changes nothing', async () => {
  const c = channels({ api: { get: offline } });
  await c.refresh();
  assert.equal(c.integrations.length, 1);
  assert.equal(c.loadError, '');
  const slow = deferred<object[]>();
  const own = channels({ api: { get: () => slow.promise } });
  const pending = own.refresh();
  own.integrations = [];
  slow.resolve([{ channel: 'slack' }]);
  await pending;
  assert.equal(own.integrations.length, 0);
});

// ---- Slack: act as me -----------------------------------------------------

test('Act as me: the list follows quietly, and an unchanged one is not replaced', async () => {
  const teams = [{ team_id: 'T1', team: 'One' }];
  const c = componentFunctions(page('SlackActAsMe'), ['load'], {
    loadSeq: 0, destroyed: false, loading: false, loadError: '', teams, loadErrorText,
    api: { get: async () => [{ team_id: 'T1', team: 'One' }] },
  });
  const pending = c.load(true);
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.teams, teams, 'the defaults below would start over');
  c.api.get = async () => [];
  await c.load(true);
  assert.equal(c.teams.length, 0);
});

test('Act as me: a default chosen elsewhere replaces the shown one without blanking it', async () => {
  const c = componentFunctions(page('SlackAsMeDefaults'), ['refresh'], {
    wsId: 'w1', generation: 2, busy: false, cur: { effective: 'T1' }, error: '', url: () => '/x',
    api: { get: async () => ({ effective: 'T2' }) },
  });
  const pending = c.refresh();
  assert.equal(c.cur.effective, 'T1');
  await pending;
  assert.equal(c.cur.effective, 'T2');
});

// ---- Agent accounts -------------------------------------------------------

function picker(over: Record<string, unknown> = {}) {
  const c = componentFunctions(new URL('../src/lib/components/AccountPicker.svelte', import.meta.url), ['loadAccounts', 'followLogin'], {
    provider: 'codex', value: 'a1', accounts: [{ id: 'a1', provider: 'codex' }], accountLoadSeq: 0, actionSeq: 0, destroyed: false, busy: false,
    listLoading: false, listError: '', loadErrorText, loginSession: null, status: '', announce() {}, checked: [] as unknown[],
    api: { get: async () => [{ id: 'a1', provider: 'codex' }, { id: 'a2', provider: 'codex' }] },
    ...over,
  });
  c.onchecked = (id: string, ok: boolean) => c.checked.push([id, ok]);
  return c;
}

test('Agent accounts: an account added elsewhere joins the list, with no loading state', async () => {
  const c = picker();
  const pending = c.loadAccounts(true);
  assert.equal(c.listLoading, false);
  await pending;
  assert.equal(c.accounts.length, 2);
  c.api.get = offline;
  await c.loadAccounts(true);
  assert.equal(c.accounts.length, 2);
  assert.equal(c.listError, '');
});

test('Agent accounts: a sign-in finished in its terminal shows by itself', async () => {
  let asked = 0;
  const idle = picker({ api: { get: async () => (asked++, { signed_in: true }) } });
  await idle.followLogin();
  assert.equal(asked, 0, 'nobody is waiting for a sign-in');
  const c = picker({ loginSession: { id: 's' }, api: { get: async () => ({ signed_in: true }) } });
  await c.followLogin();
  assert.equal(c.status, 'Signed in');
  assert.deepEqual(plain(c.checked), [['a1', true]]);
});

// ---- Storage --------------------------------------------------------------

function storage(over: Record<string, unknown> = {}) {
  const asked: string[] = [];
  const cat = { id: 'logs', bytes: 10, retention_days: 0 };
  const c = componentFunctions(page('StorageSettings'), ['follow'], {
    loading: false, busy: false, missed: false, owed: false, loadError: '', preview: { items: [] }, storageCache: { report: null }, loadSeq: 1,
    report: { computed_at: '1', outdated: false, categories: [cat] },
    api: { get: async (url: string) => (asked.push(url), { retention: { logs: 30 }, report: { computed_at: '1', outdated: true, categories: [{ id: 'logs', bytes: 10, retention_days: 30 }] } }) },
    ...over,
  });
  return { c, asked, cat };
}

test('Storage: follows the settings and last figures without measuring', async () => {
  const { c, asked, cat } = storage();
  await c.follow();
  assert.deepEqual(asked, ['/admin/storage?cached=true']);
  assert.equal(c.report.outdated, true);
  assert.equal(c.report.categories[0], cat, 'an open question about this category still knows it');
  assert.equal(cat.retention_days, 30);
  assert.ok(c.preview, 'the preview stays');
});

test('Storage: with no figures to give, the settings still show and the figures are asked for later', async () => {
  const { c, cat } = storage();
  c.report.categories.push({ id: 'caches', bytes: 1, retention_days: 7 });
  c.api.get = async () => ({ retention: { logs: 30 }, report: null });
  assert.equal(await c.follow(), true);
  assert.equal(c.report.categories.length, 2);
  assert.equal(cat.retention_days, 30);
  assert.equal(c.report.categories[1].retention_days, 0, 'switched off elsewhere');
  assert.equal(c.owed, true);
  c.api.get = async () => ({ retention: { logs: 30 }, report: { computed_at: '2', outdated: false, categories: plain(c.report.categories) } });
  await c.follow();
  assert.equal(c.owed, false);
  c.api.get = offline;
  assert.equal(await c.follow(), false, 'and the next read waits longer');
});

test('Storage: under an action it waits', async () => {
  const busy = storage({ busy: true });
  await busy.c.follow();
  assert.equal(busy.asked.length, 0);
  assert.equal(busy.c.missed, true);
});

// ---- Trust & safety -------------------------------------------------------

test('Trust & safety: new entries join the page and filter on screen, with no loading state', async () => {
  const asked: string[] = [];
  const c = componentFunctions(page('TrustSafety'), ['loadLog', 'loadPosture', 'startOfDayIso', 'endOfDayIso'], {
    logSeq: { begin: () => ({ current: true, signal: undefined }) }, logLoading: false, logError: '', PAGE_SIZE: 100, offset: 100, action: 'login.failure',
    fromDate: '', toDate: '', entries: [{ id: '1' }], total: 101, URLSearchParams, loadErrorText,
    postureReqId: 0, postureLoading: false, postureError: '', posture: { a: 1 }, daemonStatus: {},
    api: { get: async (url: string) => (asked.push(url), url.startsWith('/audit') ? { entries: [{ id: '2' }, { id: '1' }], total: 102 } : { a: 2 }) },
  });
  const pending = Promise.all([c.loadLog(true), c.loadPosture(true)]);
  assert.equal(c.logLoading || c.postureLoading, false);
  await pending;
  assert.match(asked[0], /offset=100&action=login\.failure/);
  assert.equal(c.entries.length, 2);
  assert.equal(c.posture.a, 2);
  c.api.get = offline;
  assert.equal(await c.loadLog(true), false);
  await c.loadPosture(true);
  assert.equal(c.entries.length, 2);
  assert.equal(c.logError + c.postureError, '');
});

test('Secret storage: a background read shows no loading state and keeps the status when it fails', async () => {
  const c = componentFunctions(page('SecretsStore'), ['load'], {
    loadSeq: 0, destroyed: false, loading: false, loadError: '', status: { mode: 'plaintext' }, loadErrorText, daemonStatus: { setSecrets() {} },
    api: { get: async () => ({ mode: 'encrypted' }) },
  });
  const pending = c.load(true);
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.status.mode, 'encrypted');
  c.api.get = offline;
  await c.load(true);
  assert.equal(c.loadError, '');
  assert.equal(c.status.mode, 'encrypted');
});

// ---- Sharing: sender and domain -------------------------------------------

function sender(over: Record<string, unknown> = {}) {
  return componentFunctions(page('EmailSenderSetup'), ['load', 'loadBaseUrl'], {
    senderSeq: 0, baseUrlSeq: 0, senderAbort: null, baseUrlAbort: null, destroyed: false, loading: false, domainLoading: false, loadError: '', baseUrlError: '',
    status: { gmail_address: 'old@x.io' }, fGmail: 'old@x.io', fPassword: '', senderNewer: false,
    fBaseUrl: 'https://old', savedBaseUrl: 'https://old', baseUrlDirty: false, baseUrlNewer: false, loadErrorText, AbortController: undefined,
    api: { get: async (url: string) => (url === '/settings' ? { share_base_url: 'https://new' } : { gmail_address: 'new@x.io', verified: true }) },
    ...over,
  });
}

test('Sharing: an untouched sender and domain follow what was saved elsewhere', async () => {
  const c = sender();
  const pending = Promise.all([c.load(true), c.loadBaseUrl(true)]);
  assert.equal(c.loading || c.domainLoading, false);
  await pending;
  assert.equal(c.fGmail, 'new@x.io');
  assert.equal(c.fBaseUrl, 'https://new');
  assert.equal(c.senderNewer || c.baseUrlNewer, false);
});

test('Sharing: a typed address, password or domain stays, and the page says so', async () => {
  const c = sender({ fGmail: 'mine@x.io', fPassword: 'abcd', fBaseUrl: 'https://mine', baseUrlDirty: true });
  await Promise.all([c.load(true), c.loadBaseUrl(true)]);
  assert.equal(c.fGmail, 'mine@x.io');
  assert.equal(c.fPassword, 'abcd');
  assert.equal(c.status.gmail_address, 'new@x.io');
  assert.equal(c.fBaseUrl, 'https://mine');
  assert.equal(c.savedBaseUrl, 'https://new');
  assert.equal(c.senderNewer && c.baseUrlNewer, true);
});

test('Sharing: a failed background read says nothing', async () => {
  const c = sender({ api: { get: offline } });
  await Promise.all([c.load(true), c.loadBaseUrl(true)]);
  assert.equal(c.loadError + c.baseUrlError, '');
  assert.equal(c.fGmail, 'old@x.io');
});

// ---- Language servers, database, backup -----------------------------------

test('Language servers: a server installed in a terminal shows without a loading state', async () => {
  const c = componentFunctions(page('LanguageServers'), ['load'], {
    loadSeq: 0, destroyed: false, loading: false, checking: '', checkingError: 'kept', error: '', caps: { servers: [] }, loadErrorText,
    api: { get: async () => ({ servers: [{ lang: 'go', available: true }] }) },
  });
  const pending = c.load(true);
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.caps.servers.length, 1);
  assert.equal(c.checkingError, 'kept');
  c.api.get = offline;
  await c.load(true);
  assert.equal(c.error, '');
  c.checking = 'go';
  const seq = c.loadSeq;
  await c.load(true);
  assert.equal(c.loadSeq, seq, 'a check asked for here is not cancelled');
});

test('Database storage: size and run history follow quietly', async () => {
  const c = componentFunctions(page('DatabaseCompact'), ['load', 'loadSettings'], {
    loadSeq: 0, settingsSeq: 0, destroyed: false, loading: false, loadError: '', historyError: '', savingHistory: false, stats: { size_bytes: 1 }, settings: {}, loadErrorText,
    api: { get: async (url: string) => (url === '/settings' ? { data_retention: {} } : { size_bytes: 2 }) },
  });
  const pending = Promise.all([c.load(true), c.loadSettings(true)]);
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.stats.size_bytes, 2);
  assert.ok(c.settings.data_retention);
  c.api.get = offline;
  await Promise.all([c.load(true), c.loadSettings(true)]);
  assert.equal(c.loadError + c.historyError, '');
});

function backup(over: Record<string, unknown> = {}) {
  const status = { repo_path: '/r', branch: 'main', head: 'a', ahead: 0, remotes: ['origin'] };
  return componentFunctions(page('GitBackup'), ['refresh'], {
    generation: 1, busy: false, browsing: false, asking: false, repoPath: '/r', status, seen: status, remote: 'origin', preview: { token: 't' }, restorePreview: null, error: 'kept',
    api: { post: async () => ({ ...status, head: 'b', ahead: 1 }) },
    ...over,
  });
}

test('Git backup: commits made in a terminal show; the preview and message stay', async () => {
  const c = backup();
  await c.refresh();
  assert.equal(c.status.ahead, 1);
  assert.equal(c.preview.token, 't');
  assert.equal(c.error, 'kept');
  assert.equal(c.busy, false);
});

test('Git backup: nothing is read before a repository is shown, or while asking to push', async () => {
  for (const over of [{ status: null }, { asking: true }, { busy: true }, { repoPath: '/other' }]) {
    let asked = 0;
    const c = backup({ ...over, api: { post: async () => { asked++; return {}; } } });
    await c.refresh();
    assert.equal(asked, 0);
  }
});

// ---- Providers ------------------------------------------------------------

function providers(over: Record<string, unknown> = {}) {
  const tools = (version: string) => ({ tools: [{ name: 'claude', found: true, version }] });
  const c = componentFunctions(page('Providers'), ['follow', 'held', 'loadSettings'], {
    formOpen: false, saving: false, savingAuto: false, savingSkip: false, missed: false, settingsLoadSeq: 0, destroyed: false, loading: false, loadError: '', loadErrorText,
    allSettings: {}, custom: {}, defaultProvider: '', disabled: new Set(), autoUpdate: {}, lastRun: 'yesterday', skipPermissions: true, draftModel: '',
    AUTO_UPDATE_DEFAULTS: { enabled: true },
    api: { get: async () => ({ cli_auto_update_last_run: 'today' }) },
    ...over,
  });
  c.auth = { isRoot: true, meta: tools('1.0'), followMeta: async () => { c.auth.meta = tools('2.0'); return true; }, ...(over.auth as object) };
  return c;
}

test('Providers: after the nightly update both the run and the new CLI versions show', async () => {
  const c = providers();
  await c.follow();
  assert.equal(c.lastRun, 'today');
  assert.equal(c.auth.meta.tools[0].version, '2.0');
  const admin = providers({ auth: { isRoot: false } });
  await admin.follow();
  assert.equal(admin.auth.meta.tools[0].version, '2.0', 'versions show to everyone who may open the page');
  assert.equal(admin.lastRun, 'yesterday', 'the settings only to the owner');
});

test('Providers: a failed background read keeps the page and says nothing', async () => {
  const c = providers({ api: { get: offline } });
  const pending = c.follow();
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.loadError, '');
  assert.equal(c.lastRun, 'yesterday');
  const shown = providers({ loadError: 'offline', api: { get: offline } });
  await shown.follow();
  assert.equal(shown.loadError, 'offline', 'an error on screen stays until a read succeeds');
  const first = providers({ loading: true, api: { get: offline } });
  await first.follow();
  assert.equal(first.loadError, 'offline', 'a read that overtakes the first load reports for it');
  assert.equal(first.loading, false);
});

test('Providers: under an open form or a save it waits, and says it is owed', async () => {
  for (const over of [{ formOpen: true }, { saving: true }, { savingAuto: true }, { savingSkip: true }]) {
    const c = providers(over);
    await c.follow();
    assert.equal(c.lastRun, 'yesterday');
    assert.equal(c.missed, true);
  }
});
