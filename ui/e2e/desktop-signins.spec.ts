import { expect, test, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { openApiEditor } from './helpers';
import { advance, installSignins, setAnswer, signin, writes } from './signins-fixture';

// Settings > Sign-ins, the 2FA card and the sheet a connection opens, against
// the in-page mock (signins-fixture.ts). What the engine does on a real page is
// covered by desktop-signin-pages.spec.ts and the Rust tests of otto-signin.

const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ path: join(SHOTS, `${name}-${colorScheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

test.beforeEach(({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
});

const row = (page: Page, name: string) => page.getByTestId('signin-row').filter({ has: page.getByRole('heading', { name, exact: true }) });
const sheet = (page: Page) => page.getByTestId('signin-sheet');

const number = { state: 'waiting_2fa', two_factor: { kind: 'number', number: '47', refused: false }, at_host: 'login.microsoftonline.com', page_id: 'pg1' } as const;
const done = { state: 'signed_in', two_factor: null, at_host: null, reason: null, message: null, page_id: null, last_success_at: new Date().toISOString(), expires_at: new Date(Date.now() + 8 * 3600_000).toISOString() } as const;

test('adding one asks to confirm the exact hosts, keeps the password out of the sign-in, and starts it', async ({ page }) => {
  await installSignins(page);
  await page.goto('/#/settings/sign-ins');
  await expect(page.getByRole('heading', { name: 'No sign-ins yet' })).toBeVisible({ timeout: 20_000 });
  await shot(page, 'empty');
  await page.getByRole('button', { name: 'Add sign-in' }).click();
  const form = page.getByTestId('signin-form');
  await expect(form).toBeVisible();

  await page.getByTestId('signin-save').click();
  await expect(form).toContainText('Enter a name.');
  await expect(form).toContainText('Check the hosts, then tick the box.');
  expect(await writes(page)).toEqual([]);

  await form.getByLabel('Name', { exact: true }).fill('Jenkins');
  await form.getByLabel('Address of the service').fill('http://jenkins.example.com');
  await expect(form).toContainText('must start with https://');
  await form.getByLabel('Address of the service').fill('https://jenkins.example.com/');
  await form.getByLabel('Account', { exact: true }).selectOption('new');
  await form.getByLabel('User name').fill('dana@example.com');
  await form.getByLabel('Password', { exact: true }).fill('correct horse');
  // Entra ID's host is only suggested: nothing is saved before the box is ticked.
  await expect(form.getByLabel('Hosts that may get the password')).toHaveValue('login.microsoftonline.com');
  await page.getByTestId('signin-confirm-hosts').check();
  // Another host unticks it.
  await form.getByLabel('Hosts that may get the password').fill('login.microsoftonline.com, *.example.com');
  await expect(page.getByTestId('signin-confirm-hosts')).not.toBeChecked();
  await expect(form).toContainText('is a pattern');
  await form.getByLabel('Hosts that may get the password').fill('login.microsoftonline.com, sts.example.com');
  await page.getByTestId('signin-confirm-hosts').check();
  await shot(page, 'form');
  await page.getByTestId('signin-save').click();

  await expect(sheet(page)).toContainText('Signing in…');
  const sent = await writes(page);
  expect(sent.map((c) => `${c.method} ${c.path.replace(/workspaces\/[^/]+/, 'workspaces/ws')}`)).toEqual(['POST /workspaces/ws/browser/credentials', 'POST /signins', 'POST /signins/s-new/start']);
  expect(sent[0].body).toMatchObject({ domain: 'login.microsoftonline.com', username: 'dana@example.com', password: 'correct horse' });
  // Left out, the daemon stores it as not for agents; it must never be granted from here.
  expect(sent[0].body?.allow_agent_use ?? false).toBe(false);
  expect(sent[1].body).toEqual({ name: 'Jenkins', url: 'https://jenkins.example.com/', credential_id: 'cred-new', hosts: ['login.microsoftonline.com', 'sts.example.com'], provider: '' });
  expect(JSON.stringify(sent.slice(1))).not.toContain('correct horse');
  expect(sent[2].body).toEqual({});
});

test('the number to match shows large, in the row and in the sheet, and the sheet closes once signed in', async ({ page }) => {
  await installSignins(page, { signins: [signin({ id: 'a', name: 'Argo', ...done }), signin()] });
  await page.goto('/#/settings/sign-ins');
  await row(page, 'Jenkins').getByRole('button', { name: 'Sign in' }).click();
  await expect(row(page, 'Jenkins')).toHaveAttribute('data-state', 'signing_in');
  await advance(page, 's1', number);
  const card = row(page, 'Jenkins').getByTestId('signin-card');
  await expect(card.getByTestId('signin-number')).toHaveText('47');
  await expect(card).toContainText('Enter this number on your phone');
  // It waits for the person, so it comes first.
  await expect(page.getByTestId('signin-row').first()).toContainText('Jenkins');
  // Otto offers to show the page or stop, never to answer.
  await expect(card.getByRole('button')).toHaveText(['Open the page', 'Cancel']);
  await shot(page, 'number');

  await card.getByRole('button', { name: 'Open the page' }).click();
  await expect(sheet(page).getByTestId('signin-number')).toHaveText('47');
  await expect(page.getByTestId('signin-page')).toBeVisible();
  await expect.poll(async () => (await writes(page)).map((c) => c.path)).toContain('/browser/tabs/pg1/live');
  await advance(page, 's1', done);
  await expect(sheet(page)).toBeHidden();
  await expect(page.locator('.toast').filter({ hasText: 'Signed in' })).toBeVisible();
  await expect(row(page, 'Jenkins')).toHaveAttribute('data-state', 'signed_in');
  await shot(page, 'signed-in');
});

test('a code goes out once, and a refused one asks for another', async ({ page }) => {
  await installSignins(page, { signins: [signin({ state: 'waiting_2fa', two_factor: { kind: 'code', refused: false }, page_id: 'pg1' })] });
  await page.goto('/#/settings/sign-ins');
  const card = row(page, 'Jenkins').getByTestId('signin-card');
  const send = card.getByRole('button', { name: 'Send code' });
  await expect(send).toBeDisabled();
  await card.getByTestId('signin-code').fill('123 456');
  await card.getByTestId('signin-code').press('Enter');
  await expect(row(page, 'Jenkins')).toHaveAttribute('data-state', 'signing_in');
  expect((await writes(page)).filter((c) => c.path.endsWith('/code')).map((c) => c.body)).toEqual([{ code: '123 456' }]);
  await advance(page, 's1', { state: 'waiting_2fa', two_factor: { kind: 'code', refused: true }, page_id: 'pg1' });
  await expect(card).toContainText('That code was not accepted');
  await expect(card.getByTestId('signin-code')).toHaveValue('');
  await shot(page, 'code');
});

test('each stop says what to do: a bot check opens the page, a choice and a new host are the person’s', async ({ page }) => {
  await installSignins(page, {
    signins: [
      signin({ id: 'bot', name: 'Bot', state: 'needs_you', reason: 'bot_check', message: 'The page checks that a person is there. Open the page and answer it.', page_id: 'p1' }),
      signin({ id: 'pick', name: 'Pick', state: 'needs_you', reason: 'choose_provider', message: 'The page offers more than one way to sign in. Choose the one Otto should press.', options: ['Azure AD', 'One-time PIN'], page_id: 'p2' }),
      signin({ id: 'host', name: 'Host', state: 'needs_you', reason: 'host_not_allowed', message: 'The sign-in moved to a host you have not allowed. Otto typed nothing there.', at_host: 'sts.example.com', page_id: 'p3' }),
    ],
  });
  await page.goto('/#/settings/sign-ins');
  await expect(row(page, 'Bot').getByTestId('signin-card').getByRole('button')).toHaveText(['Open the page', 'Cancel']);
  await shot(page, 'needs-you');

  await row(page, 'Pick').getByLabel('Azure AD').check();
  await row(page, 'Pick').getByRole('button', { name: 'Continue' }).click();
  await expect(row(page, 'Pick')).toHaveAttribute('data-state', 'signing_in');

  await row(page, 'Host').getByRole('button', { name: 'Allow this host…' }).click();
  const ask = page.getByRole('dialog').filter({ hasText: 'Allow sts.example.com?' });
  await expect(ask).toContainText('Otto will type your password there');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect((await writes(page)).map((c) => `${c.method} ${c.path}`)).toEqual(['PATCH /signins/pick', 'POST /signins/pick/start']);
  await row(page, 'Host').getByRole('button', { name: 'Allow this host…' }).click();
  await ask.getByRole('button', { name: 'Allow and sign in' }).click();
  await expect(row(page, 'Host')).toHaveAttribute('data-state', 'signing_in');
  const sent = await writes(page);
  expect(sent.map((c) => c.body)).toEqual([{ provider: 'Azure AD' }, {}, { hosts: ['login.microsoftonline.com', 'sts.example.com'] }, {}]);
});

test('a refused password is typed again only after the person says so', async ({ page }) => {
  await installSignins(page, {
    signins: [signin({ state: 'failed', reason: 'wrong_password', message: 'The password was refused. Otto tried it once and stopped. Update the password, then sign in again.', error_code: 'AADSTS50126' })],
    answers: { 'POST /signins/s1/start': { status: 409, json: { code: 'password_refused', message: 'Otto typed this password last time.' } } },
  });
  await page.goto('/#/settings/sign-ins');
  const card = row(page, 'Jenkins').getByTestId('signin-card');
  await expect(card).toContainText('AADSTS50126');
  await shot(page, 'failed');
  await card.getByRole('button', { name: 'Try again' }).click();
  const ask = page.getByRole('dialog').filter({ hasText: 'Try the same password again?' });
  await expect(ask).toContainText('can lock the account');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect((await writes(page)).map((c) => c.body)).toEqual([{}]);

  // The way forward is a new password, for the same account.
  await card.getByRole('button', { name: 'Update password…' }).click();
  await expect(page.getByTestId('signin-form').getByLabel('New password')).toBeFocused();
  await page.getByTestId('signin-form').getByLabel('New password').fill('new horse');
  await setAnswer(page, 'POST /signins/s1/start', null);
  await page.getByTestId('signin-save').click();
  await expect(sheet(page)).toContainText('Signing in…');
  expect((await writes(page)).map((c) => `${c.method} ${c.path}`)).toEqual(['POST /signins/s1/start', 'PATCH /browser/credentials/cred1', 'PATCH /signins/s1', 'POST /signins/s1/start']);
});

test('a Jenkins connection takes the sign-in for its own address, and a signed-out test signs in and repeats', async ({ page }) => {
  await installSignins(page, {
    signins: [signin(), signin({ id: 's2', name: 'Other', url: 'https://other.example.com/', ...done })],
    controllers: [{ id: 'j1', name: 'ci', url: 'https://jenkins.example.com/' }],
    answers: { 'POST /jenkins/controllers/j1/test': { status: 200, json: { ok: false, latency_ms: 12, problem: 'signed_out', message: 'Signed out of “Jenkins” (s1). Sign in again to continue.', permissions: {}, plugins: {} } } },
  });
  await page.goto('/#/ci');
  await page.getByRole('button', { name: 'More actions' }).click({ timeout: 20_000 });
  await page.getByRole('menuitem', { name: 'Connections…' }).click();
  const dialog = page.getByTestId('jenkins-controllers');
  await dialog.getByRole('button', { name: 'Edit ci' }).click();
  const picker = page.getByTestId('signin-picker');
  await picker.getByLabel(/^Sign-in/).selectOption('s2');
  await expect(picker).toContainText('This sign-in is for https://other.example.com');
  await expect(page.getByTestId('jenkins-save')).toBeDisabled();
  await picker.getByLabel(/^Sign-in/).selectOption('s1');
  await expect(picker).toContainText('Signed out');
  await shot(page, 'picker');
  await page.getByTestId('jenkins-save').click();
  const result = page.getByTestId('jenkins-test-result');
  await expect(result).toContainText('Signed out of “Jenkins”. Sign in again');
  expect((await writes(page)).find((c) => c.method === 'PUT')).toMatchObject({ path: '/signins/bindings/jenkins/j1', body: { signin_id: 's1', options: { tcp: false } } });

  await shot(page, 'consumer-signed-out');
  await result.getByTestId('sign-in-again').click();
  await expect(sheet(page)).toContainText('Signing in…');
  await advance(page, 's1', number);
  await expect(sheet(page).getByTestId('signin-number')).toHaveText('47');
  await expect(sheet(page).getByTestId('signin-host')).toHaveText('login.microsoftonline.com');
  await shot(page, 'sheet');
  const tests = async () => (await writes(page)).filter((c) => c.path === '/jenkins/controllers/j1/test').length;
  expect(await tests()).toBe(1);
  await setAnswer(page, 'POST /jenkins/controllers/j1/test', { status: 200, json: { ok: true, latency_ms: 9, message: 'Connected.', version: '2.500', permissions: { read: 'yes', build: 'yes', replay: 'no', administer: 'no' }, plugins: { graph_view: 'yes', stage_view: 'yes' } } });
  await advance(page, 's1', done);
  await expect(result).toContainText('Connected.');
  expect(await tests()).toBe(2);
});

test('on a paired phone: read, sign in and answer; nothing stored can be changed', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installSignins(page, {
    paired: true,
    signins: [
      signin({ ...number, name: 'Jenkins for the whole platform team' }),
      signin({ id: 'c', name: 'Cluster', state: 'waiting_2fa', two_factor: { kind: 'code', refused: false } }),
      signin({ id: 'p', name: 'Password', state: 'failed', reason: 'wrong_password', message: 'The password was refused.' }),
      signin({ id: 'o', name: 'Out', used_by: [{ kind: 'k8s', id: 'k', name: 'prod-eu-1' }] }),
    ],
  });
  await page.goto('/#/settings/sign-ins');
  await expect(page.getByTestId('signin-number')).toHaveText('47');
  await expect(page.getByTestId('signin-add')).toHaveCount(0);
  await expect(page.getByRole('button', { name: /^Options for/ })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Update password…' })).toHaveCount(0);
  await expect(row(page, 'Out').getByRole('button', { name: 'Sign in' })).toBeVisible();
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(wide).toBeLessThanOrEqual(0);
  await shot(page, 'phone');
  await row(page, 'Out').getByRole('button', { name: 'Sign in' }).click();
  await expect(row(page, 'Out')).toHaveAttribute('data-state', 'signing_in');
});

test('a failed read shows in place with Retry; a shared window says why', async ({ page }) => {
  await installSignins(page, { answers: { 'GET /signins': { status: 500, json: { code: 'internal', message: 'internal error' } } } });
  await page.goto('/#/settings/sign-ins');
  await expect(page.getByTestId('load-error')).toContainText('Couldn’t load your sign-ins', { timeout: 20_000 });
  await setAnswer(page, 'GET /signins', { status: 403, json: { code: 'forbidden', message: 'sign-ins are for people' } });
  await page.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('load-error')).toContainText('private to each person');
  await expect(page.getByTestId('load-error').getByRole('button', { name: 'Retry' })).toHaveCount(0);
});

test('a cluster takes a sign-in, with TCP as an explicit choice', async ({ page }) => {
  await installSignins(page, { signins: [signin({ name: 'Prod cluster', url: 'https://k8s.example.com/', ...done })] });
  await page.goto('/#/kubernetes');
  // The menu offers Edit once the cluster's permissions have loaded.
  const edit = page.getByRole('menuitem', { name: 'Edit…' });
  await expect(async () => {
    await page.keyboard.press('Escape');
    await page.getByTestId('k8s-cluster-card').first().click({ button: 'right' });
    await expect(edit).toBeVisible({ timeout: 1_000 });
  }).toPass({ timeout: 20_000 });
  await edit.click();
  const picker = page.getByTestId('signin-picker');
  await expect(picker.getByTestId('signin-tcp')).toHaveCount(0);
  await picker.getByLabel(/^Sign-in/).selectOption('s1');
  await expect(picker).toContainText('Everyone who can use this connection goes through your session.');
  await picker.getByTestId('signin-tcp').check();
  await picker.scrollIntoViewIfNeeded();
  await shot(page, 'k8s-picker');
  await page.getByTestId('k8s-wizard-save').click();
  await expect.poll(async () => (await writes(page)).filter((c) => c.path.startsWith('/signins/bindings/k8s/')).map((c) => c.body)).toEqual([{ signin_id: 's1', options: { tcp: true } }]);
});

test('an API environment takes a sign-in with Save, and None takes it away', async ({ page }) => {
  await installSignins(page, { signins: [signin({ name: 'Internal APIs', ...done })], environments: [{ id: 'e1', name: 'Staging', variables: { base_url: 'https://jenkins.example.com' }, secret_keys: [] }] });
  await page.goto('/#/api');
  await openEnvironments(page);
  const picker = page.getByTestId('signin-picker');
  await expect(picker).toContainText('Used when you press Send yourself, never by agents or runs.');
  await picker.getByLabel(/^Sign-in/).selectOption('s1');
  await shot(page, 'api-env-picker');
  const binds = async () => (await writes(page)).filter((c) => c.path === '/signins/bindings/api_env/e1').map((c) => c.method);
  expect(await binds()).toEqual([]);
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(binds).toEqual(['PUT']);
  await picker.getByLabel(/^Sign-in/).selectOption('');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(binds).toEqual(['PUT', 'DELETE']);
});

test('a new Argo CD connection is stored first, then gets its sign-in; a gate without one asks to choose', async ({ page }) => {
  await installSignins(page, {
    signins: [signin({ name: 'Argo', url: 'https://argo.example.com/', ...done })],
    answers: { 'POST /argocd/connections/a-new/test': { status: 200, json: { ok: false, latency_ms: 3, problem: 'gated', message: 'Cloudflare Access is in front of this server.', can_sync: 'unknown' } } },
  });
  await page.goto('/#/ci');
  await page.getByRole('button', { name: /Add connection/ }).first().click({ timeout: 20_000 });
  await page.getByRole('dialog').getByText('Argo CD', { exact: true }).click();
  const next = page.getByRole('dialog').getByRole('button', { name: /^(Continue|Next|Choose|OK)$/ });
  if (await next.isVisible().catch(() => false)) await next.click();
  const dialog = page.getByTestId('argocd-connections');
  await dialog.getByLabel('Name', { exact: true }).fill('argo');
  await dialog.getByLabel(/URL/).fill('https://argo.example.com');
  await dialog.getByLabel(/token/i).first().fill('tok');
  await dialog.getByTestId('signin-picker').getByLabel(/^Sign-in/).selectOption('s1');
  await page.getByTestId('argocd-save').click();
  await expect(page.getByTestId('argocd-test-result')).toContainText('Cloudflare Access is in front');
  await expect(page.getByTestId('argocd-connections').getByRole('button', { name: 'Choose a sign-in…' })).toBeVisible();
  const paths = (await writes(page)).map((c) => `${c.method} ${c.path}`);
  expect(paths.slice(0, 2)).toEqual(['POST /argocd/connections', 'PUT /signins/bindings/argocd/a-new']);
});

test('two sign-ins of one name: Sign in opens the one the error is about, and never a colleague’s', async ({ page }) => {
  await installSignins(page, { signins: [signin({ id: 'mine-aaaaaa' }), signin({ id: 'mine-bbbbbb' })] });
  await page.goto('/#/settings/sign-ins');
  await expect(page.getByTestId('signin-row')).toHaveCount(2, { timeout: 20_000 });
  const fail = (title: string, ref: string) =>
    page.evaluate(async ([title, ref]) => {
      const path = '/src/lib/toast.svelte.ts';
      const { toasts } = await import(/* @vite-ignore */ path);
      toasts.error(title, `Signed out of “Jenkins” (${ref}). Sign in again to continue.`);
    }, [title, ref]);
  await fail('Couldn’t load the jobs', 'cccccc');
  await page.locator('.toast').filter({ hasText: 'Couldn’t load the jobs' }).getByRole('button', { name: 'Sign in' }).click();
  await expect(page.locator('.toast').filter({ hasText: 'Only the person who added this sign-in can sign in.' })).toBeVisible();
  await fail('Couldn’t start the build', 'bbbbbb');
  const toast = page.locator('.toast').filter({ hasText: 'Couldn’t start the build' });
  await expect(toast).not.toContainText('bbbbbb');
  await toast.getByRole('button', { name: 'Sign in' }).click();
  await expect(sheet(page)).toContainText('Signing in…');
  expect((await writes(page)).map((c) => c.path)).toEqual(['/signins/mine-bbbbbb/start']);
});

test('the same account in use by another sign-in is an error, not a question about the password', async ({ page }) => {
  await installSignins(page, {
    signins: [signin()],
    answers: { 'POST /signins/s1/start': { status: 409, json: { code: 'conflict', message: '“Argo CD” is signing in with the same account. Wait until it is done, or cancel it.' } } },
  });
  await page.goto('/#/settings/sign-ins');
  await row(page, 'Jenkins').getByRole('button', { name: 'Sign in' }).click({ timeout: 20_000 });
  await expect(page.locator('.toast')).toContainText('is signing in with the same account');
  await expect(page.getByRole('dialog').filter({ hasText: 'Try the same password again?' })).toHaveCount(0);
  expect(await writes(page)).toHaveLength(1);
});

test('an answer of a service that ended its session stays on screen, with Sign in above it', async ({ page }) => {
  const step = { label: 'Session ended', detail: 'Signed out of “Jenkins” (s1). Sign in again to continue.', ms: null, level: 'error' };
  const answer = { status: 401, status_text: 'Unauthorized', headers: [], body: '{"why":"log in first"}', content_type: 'application/json', duration_ms: 5, size_bytes: 22, truncated: false, too_large: false, trace: [step], cookies: [] };
  await installSignins(page, { signins: [signin()], answers: { 'POST /workspaces/ws/api-client/execute': { status: 200, json: answer } } });
  await page.goto('/#/api');
  await openApiEditor(page);
  await page.getByLabel('Request URL', { exact: true }).fill('https://jenkins.example.com/api/json');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const ended = page.getByTestId('api-session-ended');
  await expect(ended).toContainText('Signed out of “Jenkins”. Sign in again to continue. Otto sent the request once.');
  await expect(page.getByText('log in first')).toBeVisible();
  await shot(page, 'api-session-ended');
  await ended.getByTestId('sign-in-again').click();
  await expect(sheet(page)).toContainText('Signing in…');
  expect((await writes(page)).filter((c) => c.path.endsWith('/execute'))).toHaveLength(1);
});

test('a signed-out API send and a failed action both offer Sign in, and nothing is sent twice', async ({ page }) => {
  const out = { code: 'signed_out', message: 'Signed out of “Jenkins” (s1). Sign in again to continue.' };
  await installSignins(page, { signins: [signin()], answers: { 'POST /workspaces/ws/api-client/execute': { status: 502, json: out } } });
  await page.goto('/#/api');
  await openApiEditor(page);
  await page.getByLabel('Request URL', { exact: true }).fill('https://jenkins.example.com/api/json');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByText('Signed out of Jenkins', { exact: true })).toBeVisible();
  await shot(page, 'api-signed-out');
  await page.getByTestId('sign-in-again').click();
  await expect(sheet(page)).toContainText('Signing in…');
  await advance(page, 's1', done);
  await expect(sheet(page)).toBeHidden();
  expect((await writes(page)).filter((c) => c.path.endsWith('/execute'))).toHaveLength(1);

  await advance(page, 's1', { state: 'signed_out', last_success_at: null, expires_at: null });
  await page.evaluate(async (message) => {
    const path = '/src/lib/toast.svelte.ts';
    const { toasts } = await import(/* @vite-ignore */ path);
    toasts.error('Couldn’t start the build', message);
  }, out.message);
  await page.locator('.toast').filter({ hasText: 'Couldn’t start the build' }).getByRole('button', { name: 'Sign in' }).click();
  await expect(sheet(page)).toContainText('Signing in…');
});

async function openEnvironments(page: Page): Promise<void> {
  await openApiEditor(page);
  await page.getByRole('button', { name: /^Environment:/ }).click();
  await page.getByRole('menuitem', { name: 'Manage environments…', exact: true }).click();
  await page.getByTestId('api-env-row').filter({ hasText: 'Staging' }).click();
}
