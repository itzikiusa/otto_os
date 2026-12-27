import { expect, test } from '@playwright/test';
import { computer, FINGERPRINT, PAIR_AGAIN, remoteRun, saysInFull, shot, standIn } from './remote-work-fixture';

// Running work on another Mac (Settings → Remote computers) and the phone's
// Cloudflare tunnel (Settings → Phone access), against a stand-in. The rules a
// person relies on: nothing is turned on, sent, cancelled or approved without
// their yes, and what is sent and exposed is said first.

test.use({ serviceWorkers: 'block' });
test.describe.configure({ timeout: 60_000 });
let errors: string[] = [];
test.beforeEach(({ page }) => {
  errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
});
test.afterEach(() => expect(errors, errors.join('\n')).toEqual([]));

test('a computer is added only when the codes were compared here and it accepted there', async ({ page }) => {
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/settings/remote-computers');
  const group = page.getByTestId('remote-computers-list');
  await expect(group).toContainText('No computer runs work for this Mac', { timeout: 20_000 });
  await shot(page, 'computers-empty');
  await group.getByRole('button', { name: 'Add computer…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Add a computer that runs work' });
  await dialog.getByRole('button', { name: 'Ask Studio' }).click();
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/computers', body: { address: 'https://studio.local:7701', fingerprint: FINGERPRINT, name: 'Studio' } });
  await expect(dialog.getByRole('img', { name: 'Code 0 4 2 9 1 7' })).toBeVisible();
  await expect(dialog).toContainText('Does Studio show this code?');
  await shot(page, 'add-code');
  // The other side says yes by itself: that adds nothing here.
  w.asking = { ...w.asking, status: 'allowed' };
  await expect(dialog).toContainText('Studio accepted. Did it show this code?');
  await expect(dialog.getByRole('button', { name: 'Done' })).toHaveCount(0);
  await shot(page, 'add-allowed');
  expect(w.calls.filter((c) => c.path.endsWith('/confirm'))).toEqual([]);
  w.fail['POST /remote-work/computers/pairings'] = { status: 500, message: 'the daemon is busy' };
  await dialog.getByRole('button', { name: 'The codes match' }).click();
  await expect(dialog.getByTestId('confirm-error')).toBeVisible();
  w.fail = {};
  await dialog.getByRole('button', { name: 'The codes match' }).click();
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/computers/pairings/a1/confirm', body: { matches: true } });
  await expect(dialog).toContainText('Adding Studio…');
  w.computers = [computer()];
  w.asking = { ...w.asking, status: 'approved', computer_id: 'c1' };
  await expect(dialog).toContainText('Studio runs work for this Mac');
  await dialog.getByRole('button', { name: 'Done' }).click();
  await expect(group.getByRole('listitem')).toContainText('12 cores, load 1.8');
  // An ended pairing is not taken back by closing the dialog.
  expect(w.calls.at(-1)?.body).toEqual({ matches: true });
});

test('other codes, or leaving before the end, take the request back', async ({ page }) => {
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/settings/remote-computers');
  const add = page.getByTestId('remote-computers-list').getByRole('button', { name: 'Add computer…' });
  const dialog = page.getByRole('dialog', { name: 'Add a computer that runs work' });
  const no = { method: 'POST', path: '/remote-work/computers/pairings/a1/confirm', body: { matches: false } };
  await add.click({ timeout: 20_000 });
  await dialog.getByRole('button', { name: 'Ask Studio' }).click();
  await dialog.getByRole('button', { name: 'They differ' }).click();
  await expect(dialog).toContainText('Nothing was set up');
  await expect(dialog).toContainText('another computer may have answered');
  await shot(page, 'add-differ');
  expect(w.calls.at(-1)).toEqual(no);
  const sent = w.calls.length;
  w.asking = { ...w.asking, status: 'waiting' };
  await dialog.getByRole('button', { name: 'Ask again' }).click();
  await dialog.getByRole('button', { name: 'Ask Studio' }).click();
  await dialog.getByRole('button', { name: 'The codes match' }).click();
  await expect(dialog).toContainText('Now approve this Mac on Studio');
  await shot(page, 'add-confirmed');
  await dialog.getByRole('button', { name: 'Stop waiting' }).click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => w.calls.length).toBe(sent + 3);
  expect(w.calls.at(-1)).toEqual(no);
  // Closed while that Mac was still being asked: its answer is taken back too.
  w.asking = { ...w.asking, status: 'waiting', confirmed: false };
  w.askDelay = 1000;
  await add.click();
  await dialog.getByRole('button', { name: 'Ask Studio' }).click();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => w.calls.length).toBe(sent + 5);
  expect(w.calls.at(-1)).toEqual(no);
});

test('a refused or failed pairing says so and adds nothing', async ({ page }) => {
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/settings/remote-computers');
  await page.getByTestId('remote-computers-list').getByRole('button', { name: 'Add computer…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Add a computer that runs work' });
  w.fail['POST /remote-work/computers'] = { status: 409, message: 'Studio does not run work for others: turn on “Let this Mac run work” there' };
  await dialog.getByLabel('Address').fill('studio.local');
  await dialog.getByRole('button', { name: 'Ask this computer' }).click();
  await expect(dialog.getByTestId('ask-error')).toContainText('turn on “Let this Mac run work” there');
  w.fail = {};
  await dialog.getByRole('button', { name: 'Ask this computer' }).click();
  w.asking = { ...w.asking, status: 'denied' };
  await expect(dialog).toContainText('Studio refused');
  await dialog.getByRole('button', { name: 'Ask again' }).click();
  await expect(dialog.getByLabel('Address')).toHaveValue('studio.local');
});

test('a run shows what is sent first, streams, and keeps its exit code and files', async ({ page }) => {
  const w = await standIn(page, { computers: [computer(), computer({ id: 'c2', name: 'Mini', state: 'offline', status: null, least_busy: false, detail: 'It does not answer.' })] });
  await page.goto('/#/settings/remote-computers');
  await page.getByRole('button', { name: 'Run a command…' }).click();
  const form = page.getByRole('dialog', { name: 'Run on another Mac' });
  const go = form.getByRole('button', { name: /^Run/ });
  await form.getByLabel('Command').fill('cargo test --workspace');
  await expect(go).toBeDisabled();
  await form.getByLabel('Project folder').fill('/work/shop');
  const sent = form.getByTestId('remote-preview');
  await expect(sent).toContainText('1,204 files, 17.2 MB');
  await expect(sent).toContainText('.env files always stay here');
  await sent.getByText('2 files not sent').click();
  await expect(sent).toContainText('.env.local');
  await expect(form.getByRole('option', { name: /Mini/ })).toBeDisabled();
  await form.getByLabel('Files to bring back (optional)').fill('dist/app.zip, coverage/*.xml');
  await shot(page, 'run-form');
  expect(w.calls.filter((c) => c.path === '/remote-work/runs')).toEqual([]);
  await go.click();
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/runs', body: { folder: '/work/shop', command: 'cargo test --workspace', results: ['dist/app.zip', 'coverage/*.xml'], repository: '/work/shop' } });

  const view = page.getByRole('dialog', { name: 'shop on Studio' });
  await expect(view.getByTestId('run-output')).toContainText('Compiling shop');
  await expect(view.getByTestId('run-state')).toContainText('Running');
  w.outputs.new += '\x1b[31mtest totals ... FAILED\x1b[0m\n';
  await expect(view.getByTestId('run-output')).toContainText('test totals ... FAILED');
  await shot(page, 'run-running');
  w.runs = w.runs.map((r) => ({ ...r, state: 'done', exit_code: 101, finished_at: new Date().toISOString(), files: [{ path: 'dist/app.zip', bytes: 5 * 1024 ** 2, sha256: 'x' }] }));
  await expect(view.getByTestId('run-state')).toContainText('Failed · exit 101');
  await expect(view).toContainText('dist/app.zip');
  await shot(page, 'run-done');
  const download = page.waitForEvent('download');
  await view.getByRole('button', { name: 'Save dist/app.zip' }).click();
  expect((await download).suggestedFilename()).toBe('app.zip');
  // Again is a new run a person starts, with the same values to look over.
  const starts = w.calls.filter((c) => c.path === '/remote-work/runs').length;
  await view.getByRole('button', { name: 'Run again…' }).click();
  await expect(form.getByLabel('Command')).toHaveValue('cargo test --workspace');
  expect(w.calls.filter((c) => c.path === '/remote-work/runs')).toHaveLength(starts);
});

test('Run stays off while nothing answers, and a folder that can’t be read says why', async ({ page }) => {
  const w = await standIn(page, { computers: [computer({ state: 'identity_changed', status: null, least_busy: false, detail: 'Another certificate answered. Nothing was sent.' })] });
  w.fail['POST /remote-work/preview'] = { status: 400, message: 'this folder is not in a git repository' };
  await page.goto('/#/settings/remote-computers');
  await expect(page.getByTestId('remote-computers-list')).toContainText('Another certificate answered');
  await page.getByRole('button', { name: 'Run a command…' }).click();
  const form = page.getByRole('dialog', { name: 'Run on another Mac' });
  await form.getByLabel('Project folder').fill('/tmp/x');
  await form.getByLabel('Command').fill('make');
  await expect(form.getByTestId('remote-preview')).toContainText('not in a git repository');
  await expect(form).toContainText('No computer answers now');
  await expect(form.getByRole('button', { name: 'Run', exact: true })).toBeDisabled();
  await form.getByLabel('Command').press('Meta+Enter');
  expect(w.calls.filter((c) => c.path === '/remote-work/runs')).toEqual([]);
});

test('a Mac that may only be controlled is not offered for a command, and the form says why', async ({ page }) => {
  const only = computer({ id: 'c2', name: 'Mini', least_busy: false, status: { ...computer().status!, name: 'Mini', max_jobs: 0 } });
  const w = await standIn(page, { computers: [computer(), only] });
  await page.goto('/#/settings/remote-computers');
  await expect(page.getByTestId('remote-computers-list')).toContainText('Runs no commands for this Mac');
  await page.getByRole('button', { name: 'Run a command…' }).click();
  const form = page.getByRole('dialog', { name: 'Run on another Mac' });
  await expect(form.getByRole('option', { name: 'Studio', exact: true })).toHaveCount(1);
  await expect(form.getByRole('option', { name: /Mini/ })).toHaveCount(0);
  await form.getByRole('button', { name: 'Cancel' }).click();
  w.computers = [only];
  await page.getByRole('button', { name: 'Run a command…' }).click();
  await expect(form).toContainText('Mini runs no commands for this Mac');
  await expect(form).toContainText('turn on “Let this Mac run work”');
  await expect(form.getByRole('button', { name: /^Run/ })).toHaveCount(0);
  await shot(page, 'run-control-only');
});

test('a Mac that only controls this one is let run commands after a yes', async ({ page }) => {
  const w = await standIn(page);
  w.host = { ...w.host, enabled: true, clients: [{ id: 'k9', name: 'Laptop', created_at: w.computers[0].created_at, last_seen_at: w.computers[0].created_at, last_ip: null, can_work: false, can_control: true }] };
  await page.goto('/#/settings/remote-computers');
  await page.getByRole('button', { name: 'Allow Laptop to run commands' }).click();
  expect(w.calls).toEqual([]);
  await page.getByRole('dialog', { name: 'Let Laptop run commands here?' }).getByRole('button', { name: 'Allow', exact: true }).click();
  await expect.poll(() => w.calls.at(-1)).toEqual({ method: 'PATCH', path: '/remote-work/host/clients/k9', body: { can_work: true } });
  await expect(page.getByRole('list', { name: 'Computers that may run work here' })).toContainText('Laptop');
});

test('why a Mac could not be approved stays in its request, in full', async ({ page }) => {
  await page.clock.install();
  const w = await standIn(page);
  w.host = { ...w.host, enabled: true, pending: [{ id: 'q1', name: 'Laptop', peer_ip: '192.168.1.7', code: '042917', expires_at: new Date(Date.now() + 200_000).toISOString() }] };
  w.fail['POST /remote-work/host/pairings/'] = { status: 409, message: PAIR_AGAIN };
  await page.goto('/#/settings/remote-computers');
  const request = page.getByTestId('remote-ask');
  await request.getByRole('checkbox', { name: /Control this Mac/ }).check({ timeout: 20_000 });
  await request.getByRole('button', { name: 'The codes match, approve' }).click();
  await saysInFull(page, request, 'Couldn’t approve Laptop');
  await shot(page, 'worker-pair-again');
  // The request ends: what to do is still said, until it is dismissed.
  w.host = { ...w.host, pending: [] };
  await page.clock.fastForward(31_000);
  await expect(request).toHaveCount(0);
  await expect(page.getByTestId('mac-problem')).toContainText(PAIR_AGAIN);
  await page.getByRole('button', { name: 'Dismiss the message about Laptop' }).click();
  await expect(page.getByTestId('mac-problem')).toHaveCount(0);
});

test('a failed run that was refused something links to what the sandbox stops', async ({ page }) => {
  const said = 'xcrun: error: couldn\'t create cache file\nsandbox-exec: sandbox_apply: Operation not permitted\n';
  await standIn(page, {
    runs: [remoteRun({ id: 'swift', state: 'done', exit_code: 1, command: 'swift build' }), remoteRun({ id: 'fine', command: 'make' })],
    outputs: { swift: said, fine: said },
  });
  await page.goto('/#/settings/remote-computers');
  const rows = page.getByRole('list', { name: 'Runs on other Macs' }).getByRole('listitem');
  const view = page.getByRole('dialog', { name: 'shop on Studio' });
  await rows.nth(1).getByRole('button').click();
  await expect(view.getByTestId('run-output')).toContainText('Operation not permitted');
  await expect(view.getByTestId('run-sandbox-hint')).toHaveCount(0); // it succeeded
  await view.getByRole('button', { name: 'Close' }).last().click();
  await rows.first().getByRole('button').click();
  await expect(view.getByTestId('run-sandbox-hint')).toContainText('can come from the sandbox');
  await shot(page, 'run-sandbox');
  await view.getByRole('link', { name: 'What does not work there' }).click();
  await expect(view).toHaveCount(0);
  const list = page.locator('.guide-body li', { hasText: 'What the sandbox stops there' });
  await expect(list).toBeInViewport({ ratio: 1 });
  await expect(list).toContainText('Swift packages');
  await shot(page, 'sandbox-guide');
});

test('a lost connection is said, and only a confirmed cancel or give-up is sent', async ({ page }) => {
  const w = await standIn(page, {
    runs: [remoteRun({ id: 'open', state: 'running', exit_code: null, finished_at: null, by_agent: true, reconnecting_since: new Date(Date.now() - 70_000).toISOString() }), remoteRun()],
    outputs: { open: 'step 1\n' },
  });
  await page.goto('/#/settings/remote-computers');
  const rows = page.getByRole('list', { name: 'Runs on other Macs' }).getByRole('listitem');
  await expect(rows.first()).toContainText('Reconnecting');
  await expect(rows.first()).toContainText('Agent');
  await expect(rows.nth(1)).toContainText('Succeeded');
  await shot(page, 'settings-runs');
  await rows.first().getByRole('button').click();
  const view = page.getByRole('dialog', { name: 'shop on Studio' });
  await expect(view.getByTestId('run-reconnecting')).toContainText('never started twice');
  await shot(page, 'run-reconnecting');
  await view.getByRole('button', { name: 'Stop waiting…' }).click();
  const ask = page.getByRole('dialog', { name: 'Stop waiting?' });
  await expect(ask).toContainText('may still run there');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect(w.calls).toEqual([]);
  await view.getByRole('button', { name: 'Stop waiting…' }).click();
  await ask.getByRole('button', { name: 'Stop waiting' }).click();
  await expect(view.getByTestId('run-state')).toContainText('Unknown result');
  expect(w.calls).toEqual([{ method: 'POST', path: '/remote-work/runs/open/cancel', body: { give_up: true } }]);
});

test('this Mac runs work only after the person agrees, and each computer by its code', async ({ page }) => {
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/settings/remote-computers');
  const group = page.getByTestId('remote-worker');
  const toggle = group.getByRole('switch', { name: 'Let this Mac run work' });
  await expect(toggle).toHaveAttribute('aria-checked', 'false', { timeout: 20_000 });
  await toggle.click();
  const ask = page.getByRole('dialog', { name: 'Let this Mac run work?' });
  await expect(ask).toContainText('can then run any command on this Mac');
  await shot(page, 'worker-confirm');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect(w.calls).toEqual([]);
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  w.host.pending = [{ id: 'q1', name: 'Laptop', peer_ip: '192.168.1.7', code: '042917', expires_at: new Date(Date.now() + 200_000).toISOString() }];
  await toggle.click();
  await ask.getByRole('button', { name: 'Turn on' }).click();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await expect(group).toContainText('https://macbook.local:7701');
  const request = page.getByTestId('remote-ask');
  await expect(request).toContainText('042 917');
  await request.scrollIntoViewIfNeeded();
  await shot(page, 'worker-ask');
  // Nothing is chosen beforehand: a person says what the computer may do.
  await expect(request.getByRole('button', { name: 'The codes match, approve' })).toBeDisabled();
  await request.getByRole('checkbox', { name: /Run commands/ }).check();
  await request.getByRole('button', { name: 'The codes match, approve' }).click();
  await expect(group.getByRole('list', { name: 'Computers that may run work here' })).toContainText('Laptop');
  expect(w.calls.map((c) => c.path)).toEqual(['/remote-work/host', '/remote-work/host/pairings/q1/approve']);
  expect(w.calls.at(-1)?.body).toEqual({ control: false, commands: true });
  await group.getByRole('button', { name: 'Remove Laptop' }).click();
  await page.getByRole('dialog', { name: 'Remove Laptop?' }).getByRole('button', { name: 'Remove' }).click();
  await expect(group.getByRole('list', { name: 'Computers that may run work here' })).toHaveCount(0);
});

test('everything kept on the disk is shown, and one folder or all go only after a yes', async ({ page }) => {
  const w = await standIn(page);
  await page.goto('/#/settings/remote-computers');
  const group = page.getByTestId('remote-disk');
  w.fail['GET /remote-work/host/disk'] = { status: 500, message: 'the disk did not answer' };
  await group.getByRole('button', { name: 'Show', exact: true }).click({ timeout: 20_000 });
  await expect(group.getByRole('button', { name: 'Retry' })).toBeVisible();
  w.fail = {};
  await group.getByRole('button', { name: 'Retry' }).click();
  await expect(group).toContainText('7.1 GB in 3 folders');
  const rows = group.getByRole('listitem');
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(1)).toContainText('site, sent from this Mac');
  await expect(rows.nth(1).getByRole('button')).toHaveCount(0); // a run sends from it now
  await expect(rows.nth(2)).toContainText('Outputs of Laptop');
  await group.scrollIntoViewIfNeeded();
  await shot(page, 'disk');
  await rows.nth(2).getByRole('button', { name: /^Delete/ }).click();
  const one = page.getByRole('dialog', { name: 'Delete Outputs of Laptop?' });
  await expect(one).toContainText('the rest is lost');
  await one.getByRole('button', { name: 'Cancel' }).click();
  expect(w.calls).toEqual([]);
  await rows.nth(2).getByRole('button', { name: /^Delete/ }).click();
  await one.getByRole('button', { name: 'Delete' }).click();
  await expect(rows).toHaveCount(2);
  expect(w.calls).toEqual([{ method: 'POST', path: '/remote-work/host/clean', body: { kind: 'runs', client_id: 'k1' } }]);
  await group.getByRole('button', { name: 'Delete all…' }).click();
  await page.getByRole('dialog', { name: 'Delete all of it?' }).getByRole('button', { name: 'Delete' }).click();
  await expect(rows).toHaveCount(1);
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/host/clean', body: {} });
});

test('the tunnel is off until its exposure is confirmed, and its token is never shown', async ({ page }) => {
  const w = await standIn(page);
  await page.goto('/#/settings/phone-access');
  const group = page.getByTestId('phone-tunnel');
  await group.getByRole('button', { name: 'Set up…' }).click({ timeout: 20_000 });
  const setup = page.getByRole('dialog', { name: 'Set up a Cloudflare tunnel' });
  await expect(setup).toContainText('http://127.0.0.1:7700');
  await expect(setup.getByRole('button', { name: 'Save' })).toBeDisabled();
  await setup.getByLabel('Public hostname').fill('otto.example.com');
  await expect(setup.getByLabel('Tunnel token')).toHaveAttribute('type', 'password');
  await setup.getByLabel('Tunnel token').fill('eyJhIjoiZml4dHVyZSJ9');
  await shot(page, 'tunnel-setup');
  await setup.getByRole('button', { name: 'Save' }).click();
  await expect(group.getByTestId('tunnel-state')).toContainText('Off');
  await expect(page.getByRole('button', { name: 'Pair phone' })).toHaveCount(0);
  await group.getByRole('button', { name: 'Turn on…' }).click();
  const ask = page.getByRole('dialog', { name: 'Make Otto reachable from the internet?' });
  for (const said of ['Anyone on the internet', 'https://otto.example.com', 'Cloudflare decrypts the traffic', 'other hostnames']) await expect(ask).toContainText(said);
  await shot(page, 'tunnel-confirm');
  expect(w.calls.map((c) => c.path)).toEqual(['/phone/tunnel']);
  await ask.getByRole('button', { name: 'Turn on' }).click();
  await expect(group.getByTestId('tunnel-state')).toContainText('Connected');
  await group.getByRole('button', { name: 'Check' }).click();
  await expect(group).toContainText('leads to this Otto');
  await shot(page, 'tunnel-on');
  expect(await page.content()).not.toContain('eyJhIjoiZml4dHVyZSJ9');
  // The pairing code opens the tunnel's address.
  await page.getByRole('button', { name: 'Pair phone' }).click();
  await expect(page.getByRole('dialog', { name: 'Pair a phone' })).toContainText('It works from any network');
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/phone/pairings', body: { next: null, via: 'tunnel' } });
});

test('with Tailscale and the tunnel on, the person chooses the way', async ({ page }) => {
  const w = await standIn(page, { serving: true });
  w.tunnel = { ...w.tunnel, hostname: 'otto.example.com', has_token: true, enabled: true, state: 'connected' };
  await page.goto('/#/settings/phone-access');
  await page.getByRole('button', { name: 'Pair phone' }).click({ timeout: 20_000 });
  const dialog = page.getByRole('dialog', { name: 'Pair a phone' });
  await expect(dialog).toContainText('must be on your tailnet');
  await dialog.getByRole('button', { name: 'Cloudflare tunnel' }).click();
  await expect(dialog).toContainText('It works from any network');
  expect(w.calls.map((c) => (c.body as { via: string }).via)).toEqual(['tailscale', 'tunnel']);
});
