import { test as baseTest, expect, type Page, type Request } from '@playwright/test';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';

// One real fake-Codex approval is already waiting at first render. Only the
// remote phone boundary is simulated: no pairing, host access or Tailscale.
interface Approval {
  workspace: string;
  session: string;
  revision: string;
  requestId: string;
  errors: string[];
  decisions: Request[];
}

const test = baseTest.extend<{ approval: Approval }>({
  approval: async ({ page }, use) => {
    const { base, ctx } = await apiCtx();
    const api = base + '/api/v1';
    const root = tempDir('otto-e2e-dock-');
    let session = '';
    try {
      const created = await ctx.post(api + '/workspaces', {
        data: { name: 'Dock handoff', root_path: root }, failOnStatusCode: true,
      });
      const workspace = (await created.json()).id as string;
      const started = await ctx.post(`${api}/workspaces/${workspace}/runtime-sessions`, {
        data: { provider: 'codex', cwd: root, title: 'Review this command' }, failOnStatusCode: true,
      });
      session = (await started.json()).id;
      const runtime = `${api}/runtime-sessions/${session}`;
      await ctx.post(runtime + '/prompt', { data: { text: 'ask' }, failOnStatusCode: true });
      let revision = '';
      let requestId = '';
      await expect.poll(async () => {
        const result = await ctx.get(runtime + '/events?after_sequence=0&tail_turns=12', { failOnStatusCode: true });
        const replay = await result.json();
        if (replay.kind !== 'snapshot') return false;
        const pending = replay.snapshot.runtime_requests.filter((r: { status: string }) => r.status === 'pending');
        if (pending.length !== 1 || pending[0].response_capability.type !== 'live') return false;
        revision = String(replay.snapshot_sequence);
        requestId = pending[0].id;
        return true;
      }, { timeout: 20_000, message: 'fake Codex has one live approval' }).toBe(true);

      const errors: string[] = [];
      const decisions: Request[] = [];
      page.on('pageerror', error => errors.push(error.message));
      page.on('request', req => {
        if (req.method() === 'POST' && /\/runtime-sessions\/[^/]+\/requests\//.test(req.url())) decisions.push(req);
      });
      await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
      await use({ workspace, session, revision, requestId, errors, decisions });
    } finally {
      if (session) await ctx.post(`${api}/runtime-sessions/${session}/close`).catch(() => {});
      await ctx.dispose();
    }
  },
});

test.use({ serviceWorkers: 'block' });

function expectOneDecision(a: Approval): void {
  expect(a.decisions.map(r => [new URL(r.url()).pathname, r.postDataJSON()])).toEqual([
    [`/api/v1/runtime-sessions/${a.session}/requests/${encodeURIComponent(a.requestId)}`, { decision: 'accept' }],
  ]);
  expect(a.errors).toEqual([]);
}

async function capture(page: Page, surface: string) {
  const target = process.env.OTTO_E2E_SHOTS;
  if (!target) return;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: join(target, 'approval', surface + '-' + scheme + '.png'), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

test('ordinary desktop approval mounts without a draft and answers once', async ({ page, approval }) => {
  const { session, requestId } = approval;
  await page.goto(`/#/threads/${session}`);
  const dock = page.getByTestId(`runtime-approval-dock-${requestId}`);
  await expect(dock.getByTestId('runtime-dock-accept')).toBeVisible({ timeout: 25_000 });
  await capture(page, 'ordinary');
  await dock.getByTestId('runtime-dock-accept').click();
  await expect(dock).toHaveCount(0);
  expectOneDecision(approval);
});

for (const scenario of ['phone', 'desktop', 'desktop lookup', 'phone replay'] as const) {
  const replay = scenario === 'phone replay';
  const byEntity = scenario === 'desktop lookup';
  const surface = scenario.startsWith('desktop') ? 'desktop' : 'phone';
  test.describe(`bound ${scenario}`, () => {
    if (surface === 'phone') {
      test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    }
    test(byEntity ? 'resolves an active handoff on an ordinary desktop thread URL'
      : replay ? 'a replayed answer never dispatches another runtime decision'
      : 'keeps the captured handoff after URL cleanup, saves the right draft and confirms once',
      async ({ page, approval, baseURL }) => {
        const { session, workspace, revision, requestId } = approval;
        const origin = new URL(baseURL!).origin;
        const machine = 'fixture-mac';
        const handoff = 'fixture-handoff';
        const route = `threads/${session}`;
        const query = new URLSearchParams({ m: machine, w: workspace, k: 'thread', e: session, r: revision, h: handoff });
        const draft = (side: string) => ({
          surface: side, text: `Private ${side} draft`, base_revision: revision, updated_at_ms: Date.now(),
        });
        const snapshot = {
          handoff_id: handoff, route,
          binding: { machine_id: machine, workspace_id: workspace, entity_kind: 'thread', entity_id: session, revision },
          phone_draft: draft('phone'), desktop_draft: draft('desktop'),
          has_divergent_drafts: true, merged_draft: '', expires_at_ms: Date.now() + 120_000,
        };
        const writes: Request[] = [];
        const path = `**/api/v1/phone/handoffs/${handoff}`;
        await page.route('**/api/v1/phone/identity', r => r.fulfill({ json: { origin, machine_id: machine } }));
        await page.route('**/api/v1/phone/device/me', r => r.fulfill({
          json: { device: surface === 'phone' ? { id: 'test-device', name: 'Test phone', current: true } : null },
        }));
        await page.route(path, r => r.fulfill({ json: snapshot }));
        await page.route(path + '/draft', r => {
          writes.push(r.request());
          return r.fulfill({ json: { ...snapshot, [surface + '_draft']: { ...draft(surface), text: r.request().postDataJSON().text } } });
        });
        await page.route(path + '/answer', r => {
          writes.push(r.request());
          const { text, idempotency_key } = r.request().postDataJSON();
          const accepted_answer = { answer_id: 'a1', text, idempotency_key, surface, revision, accepted_at_ms: Date.now() };
          return r.fulfill({ json: { idempotent_replay: replay, snapshot: { ...snapshot, accepted_answer } } });
        });

        const lookups: string[] = [];
        await page.route('**/api/v1/phone/handoffs/by-entity?**', r => {
          lookups.push(new URL(r.request().url()).search);
          return r.fulfill({ json: snapshot });
        });
        await page.goto(byEntity ? `/#/${route}` : `/#/${route}?${query}`);
        await expect(page).toHaveURL(url => url.hash === '#/' + route, { timeout: 25_000 });
        const dock = page.getByTestId(`runtime-approval-dock-${requestId}`);
        const note = dock.getByLabel('Approval note (optional)');
        await expect(note).toHaveValue(draft(surface).text, { timeout: 20_000 });
        await expect(dock).toContainText('Desktop and phone drafts differ');
        expect(lookups).toEqual(byEntity ? [`?entity_kind=thread&entity_id=${session}&revision=${revision}`] : []);
        const text = `Reviewed on ${surface}`;
        await note.fill(text);
        await dock.getByRole('button', { name: 'Save draft' }).click();
        await expect(dock).toContainText('Draft saved.');
        const hold = dock.getByRole('button', { name: /^Hold to Approve on / });
        if (surface === 'phone') {
          await expect(dock.getByText('Draft saved.', { exact: true })).toBeInViewport({ ratio: 1 });
          for (const radio of await dock.getByRole('radio').all()) {
            expect(await radio.evaluate(el => el.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
          }
          await expect(page.getByText('Web client out of sync', { exact: true })).toHaveCount(0);
          await expect(hold).toBeInViewport({ ratio: 1 });
          expect(await hold.evaluate(el => el.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
        }
        if (!replay) await capture(page, surface);
        if (surface === 'phone') {
          await hold.tap();
          await expect(dock).toContainText('Released before hold completed');
        }
        expect(writes).toHaveLength(1);
        expect(approval.decisions).toHaveLength(0);
        await hold.focus();
        await page.keyboard.down('Space');
        try {
          await expect.poll(() => writes.length, { message: 'deliberate hold submits one handoff answer' }).toBe(2);
        } finally {
          await page.keyboard.up('Space');
        }
        if (replay) {
          await expect(dock).toContainText('This handoff could not be confirmed');
          await expect(dock).not.toContainText(/Approve sent|Approve confirmed/);
          await expect(dock.getByText(/This handoff could not be confirmed/)).toBeInViewport({ ratio: 1 });
          await capture(page, 'replay');
          expect(approval.decisions).toHaveLength(0);
          expect(approval.errors).toEqual([]);
        } else {
          await expect(dock).toHaveCount(0);
          expectOneDecision(approval);
        }
        expect(writes.map(r => [r.method(), new URL(r.url()).pathname, r.postDataJSON()])).toEqual([
          ['POST', `/api/v1/phone/handoffs/${handoff}/draft`, { text, base_revision: revision }],
          ['POST', `/api/v1/phone/handoffs/${handoff}/answer`,
            { text, expected_revision: revision, idempotency_key: `${handoff}:${revision}` }],
        ]);
        for (const req of writes) {
          expect(req.headers()).toMatchObject({ 'x-otto-expected-machine': machine, 'x-otto-expected-origin': origin });
        }
      });
  });
}
