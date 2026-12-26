// Sign-ins: what Otto reads on each sign-in page, and where it may type
// (crates/otto-signin/src/page/page.js, the exact script the daemon runs).
// Every page is a local fixture served under the real hosts' names by
// page.route: nothing here reaches a real identity provider.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test, type CDPSession, type Page } from '@playwright/test';

const CRATE = fileURLToPath(new URL('../../crates/otto-signin/', import.meta.url));
const SCRIPT = readFileSync(`${CRATE}src/page/page.js`, 'utf8');
const RULES = JSON.parse(readFileSync(`${CRATE}src/page/rules.json`, 'utf8')) as unknown;

const APP = 'jenkins.example.com';
const ENTRA = 'login.microsoftonline.com';
const ACCESS = 'example.cloudflareaccess.com';
const ARG = { app_host: APP, hosts: [ENTRA], username: 'person@example.com', provider: '' };
const PASSWORD = 'correct horse';

test.use({ storageState: { cookies: [], origins: [] }, ignoreHTTPSErrors: true, serviceWorkers: 'block' });
test.skip(({ browserName }) => browserName !== 'chromium', 'the daemon drives Chromium');

interface Sent { url: string; method: string; body: string }

/** Open `fixture` as `url`; every request the page makes afterwards is kept. */
async function open(page: Page, url: string, fixture: string): Promise<{ cdp: CDPSession; sent: Sent[] }> {
  const sent: Sent[] = [];
  let first = true;
  await page.route('**/*', (route) => {
    const req = route.request();
    if (first) {
      first = false;
      return route.fulfill({ contentType: 'text/html', body: readFileSync(`${CRATE}fixtures/${fixture}.html`, 'utf8') });
    }
    if (req.isNavigationRequest() && req.frame() !== page.mainFrame()) {
      return route.fulfill({ contentType: 'text/html', body: readFileSync(`${CRATE}fixtures/password.html`, 'utf8') });
    }
    if (!req.isNavigationRequest()) return route.fulfill({ body: '' });
    sent.push({ url: req.url(), method: req.method(), body: req.postData() ?? '' });
    return route.fulfill({ contentType: 'text/html', body: '<title>next</title>' });
  });
  await page.goto(url, { waitUntil: 'load' });
  return { cdp: await page.context().newCDPSession(page), sent };
}

/** Run the script the way LiveSession::call_isolated does. */
async function run(cdp: CDPSession, op: string, arg: Record<string, unknown> = {}): Promise<Record<string, unknown>> {
  const { targetInfo } = await cdp.send('Target.getTargetInfo');
  const world = await cdp.send('Page.createIsolatedWorld', { frameId: targetInfo.targetId, worldName: 'otto-signin' });
  const reply = await cdp.send('Runtime.callFunctionOn', {
    functionDeclaration: SCRIPT,
    executionContextId: world.executionContextId,
    arguments: [{ value: RULES }, { value: op }, { value: { ...ARG, ...arg } }],
    returnByValue: true,
    silent: true,
  });
  expect(reply.exceptionDetails, JSON.stringify(reply.exceptionDetails)).toBeUndefined();
  return reply.result.value as Record<string, unknown>;
}

const PAGES: [fixture: string, host: string, facts: Record<string, unknown>][] = [
  ['cloudflare-one', ACCESS, { kind: 'provider' }],
  ['cloudflare-choice', ACCESS, { kind: 'provider_choice', options: ['Azure AD ・ Example', 'Contractors', 'Send me a code'] }],
  ['cloudflare-denied', ACCESS, { kind: 'no_access' }],
  ['username', ENTRA, { kind: 'username', error: null }],
  ['username-error', ENTRA, { kind: 'username', error: 'refused' }],
  ['password', ENTRA, { kind: 'password', error: null, needs_username: false }],
  ['password-error', ENTRA, { kind: 'password', error: 'refused' }],
  ['password-locked', ENTRA, { kind: 'password', error: 'locked' }],
  ['adfs', ENTRA, { kind: 'password', needs_username: true }],
  ['accounts', ENTRA, { kind: 'account' }],
  ['accounts-other', ENTRA, { kind: 'other_account' }],
  ['stay-signed-in', ENTRA, { kind: 'stay_signed_in' }],
  ['push-number', ENTRA, { kind: 'push', number: '47' }],
  ['push', ENTRA, { kind: 'push' }],
  ['code', ENTRA, { kind: 'code' }],
  ['code-error', ENTRA, { kind: 'code', error: 'refused' }],
  ['choose-method', ENTRA, { kind: 'choose_method' }],
  ['denied', ENTRA, { kind: 'twofa_denied' }],
  ['expired', ENTRA, { kind: 'twofa_expired' }],
  ['consent', ENTRA, { kind: 'consent' }],
  ['more-info', ENTRA, { kind: 'more_info' }],
  ['blocked', ENTRA, { kind: 'blocked', code: 'AADSTS50105' }],
  ['new-password', ENTRA, { kind: 'new_password' }],
  ['challenge', ENTRA, { kind: 'bot_check' }],
  ['captcha-login', ENTRA, { kind: 'bot_check' }],
  ['framed', ENTRA, { kind: 'unknown' }],
  ['unknown', ENTRA, { kind: 'unknown' }],
  ['app', APP, { kind: 'app', provider: false }],
  ['app-password', APP, { kind: 'password' }],
];

for (const [fixture, host, facts] of PAGES) {
  test(`reads ${fixture} as ${String(facts.kind)}`, async ({ page }) => {
    const { cdp } = await open(page, `https://${host}/x`, fixture);
    expect(await run(cdp, 'read')).toMatchObject({ host, https: true, top: true, ...facts });
  });
}

test('the named provider is chosen, on Cloudflare and on the app’s own page', async ({ page }) => {
  const { cdp, sent } = await open(page, `https://${ACCESS}/cdn-cgi/access/login/${APP}`, 'cloudflare-choice');
  expect(await run(cdp, 'read', { provider: 'azure' })).toMatchObject({ kind: 'provider' });
  expect(await run(cdp, 'press', { provider: 'azure', target: 'provider' })).toEqual({ ok: true });
  await expect.poll(() => sent.map((s) => s.url)).toEqual([`https://${ACCESS}/cdn-cgi/access/sso/oidc/1?kid=a`]);
  await page.unrouteAll();
  const app = await open(page, `https://${APP}/`, 'app-choice');
  expect(await run(app.cdp, 'read', { provider: 'azure' })).toMatchObject({ kind: 'app', provider: true });
  expect(await run(app.cdp, 'read')).toMatchObject({ kind: 'app', provider: false });
});

test('the e-mail, password, account and "Stay signed in?" pages are answered', async ({ page }) => {
  let s = await open(page, `https://${ENTRA}/x`, 'username');
  expect(await run(s.cdp, 'type_username')).toEqual({ ok: true });
  await expect.poll(() => s.sent.length).toBe(1);
  expect(new URLSearchParams(s.sent[0].body).get('loginfmt')).toBe(ARG.username);

  await page.unrouteAll();
  s = await open(page, `https://${ENTRA}/x`, 'password');
  expect(await run(s.cdp, 'type_password', { password: PASSWORD })).toEqual({ ok: true });
  await expect.poll(() => s.sent.length).toBe(1);
  expect(s.sent[0]).toMatchObject({ method: 'POST', url: `https://${ENTRA}/tenant/login` });
  expect(new URLSearchParams(s.sent[0].body).get('passwd')).toBe(PASSWORD);

  await page.unrouteAll();
  s = await open(page, `https://${ENTRA}/x`, 'adfs');
  expect(await run(s.cdp, 'type_password', { password: PASSWORD })).toEqual({ ok: true });
  await expect.poll(() => s.sent.length).toBe(1);
  expect(new URLSearchParams(s.sent[0].body).get('UserName')).toBe(ARG.username);

  await page.unrouteAll();
  s = await open(page, `https://${ENTRA}/x`, 'accounts');
  await page.evaluate(() => document.addEventListener('click', (e) => (document.title = (e.target as Element).textContent ?? '')));
  expect(await run(s.cdp, 'press', { target: 'account' })).toEqual({ ok: true });
  await expect(page).toHaveTitle('person@example.com');

  await page.unrouteAll();
  s = await open(page, `https://${ENTRA}/x`, 'stay-signed-in');
  expect(await run(s.cdp, 'press', { target: 'stay_signed_in' })).toEqual({ ok: true });
  await expect.poll(() => s.sent.map((x) => x.url)).toEqual([`https://${ENTRA}/kmsi`]);
});

// ── The hard rules ─────────────────────────────────────────────────────────

const REFUSED: [name: string, url: string, fixture: string, why: string][] = [
  ['another host', 'https://login.microsoftonline.com.evil.example/x', 'password', 'host'],
  ['a subdomain of an allowed host', `https://a.${ENTRA}/x`, 'password', 'host'],
  ['another port of an allowed host', `https://${ENTRA}:8443/x`, 'password', 'host'],
  ['plain http', `http://${ENTRA}/x`, 'password', 'scheme'],
  ['a form that posts to another host', `https://${ENTRA}/x`, 'foreign-form', 'form'],
  ['a form that posts over http', `https://${ENTRA}/x`, 'plain-form', 'form'],
  ['a form that would put it in the URL', `https://${ENTRA}/x`, 'get-form', 'form'],
  ['a button that posts to another host', `https://${ENTRA}/x`, 'button-form', 'form'],
  ['a form that hides its target behind a field name', `https://${ENTRA}/x`, 'clobbered', 'form'],
];
for (const [name, url, fixture, why] of REFUSED) {
  test(`the password is never typed into ${name}`, async ({ page }) => {
    const { cdp, sent } = await open(page, url, fixture);
    expect(await run(cdp, 'type_password', { password: PASSWORD })).toEqual({ ok: false, why });
    // Through the prototype: one fixture names an image "querySelectorAll".
    const typed = await page.evaluate(() => Array.from(Document.prototype.querySelectorAll.call(document, 'input[type=password]'), (e) => (e as HTMLInputElement).value));
    expect(typed).toEqual(['']);
    expect(sent).toEqual([]);
  });
}

test('the password is never typed into a frame, even of an allowed host', async ({ page }) => {
  const { cdp } = await open(page, `https://${ENTRA}/x`, 'framed');
  const inner = page.frameLocator('iframe').locator('input[type=password]');
  await expect(inner).toBeVisible();
  expect(await run(cdp, 'type_password', { password: PASSWORD })).toEqual({ ok: false, why: 'changed' });
  await expect(inner).toHaveValue('');
});

for (const fixture of ['push-number', 'push', 'code', 'choose-method', 'consent', 'more-info', 'new-password', 'captcha-login', 'challenge', 'unknown']) {
  test(`nothing is typed or pressed on ${fixture}`, async ({ page }) => {
    const { cdp, sent } = await open(page, `https://${ENTRA}/x`, fixture);
    await page.evaluate(() => {
      for (const t of ['click', 'input', 'submit']) document.addEventListener(t, () => (document.title = 'touched'), true);
    });
    expect(await run(cdp, 'type_username')).toMatchObject({ ok: false });
    expect(await run(cdp, 'type_password', { password: PASSWORD })).toMatchObject({ ok: false });
    for (const target of ['provider', 'account', 'other_account', 'stay_signed_in']) {
      expect(await run(cdp, 'press', { target })).toMatchObject({ ok: false });
    }
    await expect(page).not.toHaveTitle('touched');
    expect(sent).toEqual([]);
  });
}

test('a 2FA code goes only into the code page of an allowed host', async ({ page }) => {
  let s = await open(page, 'https://evil.example/x', 'code');
  expect(await run(s.cdp, 'type_code', { code: '123456' })).toEqual({ ok: false, why: 'host' });
  await page.unrouteAll();
  s = await open(page, `https://${ENTRA}/x`, 'code');
  expect(await run(s.cdp, 'type_code', { code: '123456' })).toEqual({ ok: true });
  await expect.poll(() => s.sent.length).toBe(1);
  expect(new URLSearchParams(s.sent[0].body).get('otc')).toBe('123456');
});
