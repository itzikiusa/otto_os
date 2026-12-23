import { test, expect, request, type APIRequestContext, type APIResponse, type Page } from '@playwright/test';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport } from './helpers';
import { openAccessRules } from './mcp-catalog-fixture';

// "As you: send without asking" against the REAL daemon: no mocked Otto route.
// The Slack account is written into the throwaway daemon's secret file, as
// connecting it in Settings leaves it. Nothing reaches Slack: recipients are
// ids (no directory lookup), and each executed call stops at its invalid
// Slack timestamp, which the route refuses before any transport.
// The bot's rule and the secret file belong to the whole daemon: one at a time.
test.describe.configure({ mode: 'default' });
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
const POST = 'otto.slack_post_message';
const TOOLS = [POST, 'otto.slack_react', 'otto.slack_upload_file', 'otto.slack_mark_unread'];

/** An API answer's body; any shape, since each test reads its own few fields. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
async function json(r: APIResponse): Promise<any> {
  expect(r.ok(), await r.text()).toBe(true);
  return r.status() === 204 ? null : r.json();
}

/** A fresh MCP admin with these Slack teams connected, signed in on `page`,
 *  and an external client's write token of theirs to play the agent. */
async function person(page: Page, teams: [id: string, name: string][]) {
  const { ctx: root, base } = await apiCtx();
  const username = `slack-${randomUUID().slice(0, 8)}`;
  const password = 'slack-owner-pw-123456';
  const ws = await seedWorkspace(root, base, `Studio ${username}`);
  const user = await json(await root.post(`${base}/api/v1/users`, { data: { username, password, display_name: 'Dana' } }));
  await json(await root.put(`${base}/api/v1/users/${user.id}/grants`, { data: { grants: ['mcp', 'channels'].map((feature) => ({ feature, capability: 'admin' })) } }));
  await json(await root.put(`${base}/api/v1/workspaces/${ws}/members`, { data: { members: [{ user_id: user.id, role: 'editor' }] } }));
  const on = (await json(await root.get(`${base}/api/v1/mcp/otto-server`))).tools.filter((t: { enabled: boolean }) => t.enabled).map((t: { name: string }) => t.name);
  await json(await root.patch(`${base}/api/v1/mcp/otto-server`, { data: { enabled: true, tools: [...new Set([...on, ...TOOLS])] } }));

  const { dataDir } = JSON.parse(readFileSync(join(process.cwd(), 'e2e', `.auth-${process.env.OTTO_E2E_SLOT ?? '0'}`, 'daemon.json'), 'utf8'));
  const file = join(dataDir, 'secrets.json');
  // A Slack member is one Otto person: two of them cannot hold the same rule.
  const member = `U${randomUUID().replaceAll('-', '').slice(0, 10).toUpperCase()}`;
  const secrets = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
  secrets[`slack-user-${user.id}`] = JSON.stringify(teams.map(([team_id, team]) => (
    { team_id, team, url: `https://${team.toLowerCase()}.slack.com/`, user_id: member, user: 'dana', added_at: new Date().toISOString() })));
  for (const [id] of teams) secrets[`slack-user-${user.id}-${id}`] = 'fixture';
  writeFileSync(file, JSON.stringify(secrets), { mode: 0o600 });

  const { token } = await json(await root.post(`${base}/api/v1/auth/login`, { data: { username, password } }));
  const signedIn = (bearer: string) => request.newContext({ extraHTTPHeaders: { Authorization: `Bearer ${bearer}` } });
  const me = await signedIn(token);
  const minted = await json(await me.post(`${base}/api/v1/mcp/tokens`, { data: { label: 'agent', scope: { tools: null, allow_writes: true, workspace_id: null } } }));
  const agent = await signedIn(minted.token);
  await page.addInitScript(([t, w]) => {
    localStorage.setItem('otto_token', t);
    localStorage.setItem('otto_workspace', w);
  }, [token, ws]);
  const invoke = async (args: object, tool = POST) => json(await agent.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
    data: { tool, arguments: { workspace_id: ws, text: 'Daily update: three reviews are waiting.', thread_ts: 'invalid', ...args } } }));
  const done = async () => { await Promise.all([root, me, agent].map((c: APIRequestContext) => c.dispose())); };
  /** Their MCP role changes after they granted something. */
  const mcp = async (capability: string) => {
    await json(await root.put(`${base}/api/v1/users/${user.id}/grants`, { data: { grants: [{ feature: 'mcp', capability }, { feature: 'channels', capability: 'admin' }] } }));
  };
  return { base, me, invoke, mcp, done };
}

async function openTool(page: Page, tool = POST) {
  await page.goto('/#/mcp/otto');
  await page.getByRole('searchbox', { name: 'Search tools' }).fill(tool);
  await page.getByTestId(`mcp-tool-details-${tool}`).click();
  const pane = page.getByTestId('mcp-tool-pane-body');
  await expect(pane.getByTestId('mcp-tool-detail')).toContainText(tool);
  return pane;
}

const line = (page: Page, part: 'what' | 'why') => page.locator(`[data-tool="${POST}"]`).getByTestId(`mcp-tool-${part}`);

for (const colorScheme of ['light', 'dark'] as const) {
  test(`one switch per sender: the label tells the truth and the daemon follows it (${colorScheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme });
    const { base, me, invoke, done } = await person(page, [['T00000001', 'Acme']]);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    const dm = { as: 'user', channel: 'D00000001' };
    expect((await invoke(dm)).decision).toBe('pending_approval');

    const dialog = await openTool(page);
    const asBot = dialog.getByRole('switch', { name: 'As the bot: send without asking' });
    const asYou = dialog.getByRole('switch', { name: 'As you: send without asking' });
    await expect(asYou).toHaveAttribute('aria-checked', 'false');
    await expect(dialog).toContainText('dana in Acme');
    await expect(dialog).toContainText('Uploading files, and marking messages read or unread, always ask.');

    // The bot alone: the state says that posts as the person still ask.
    if ((await asBot.getAttribute('aria-checked')) === 'false') {
      await asBot.click();
      await page.getByRole('dialog', { name: 'Auto-approve' }).getByRole('button', { name: 'Auto-approve' }).click();
    }
    await expect(asBot).toHaveAttribute('aria-checked', 'true');
    await expect(line(page, 'why')).toHaveText('Bot won’t ask · posts as you still ask');
    await shot(page, `${colorScheme}-1-bot-only`);
    expect((await invoke({ ...dm, channel: 'D00000002' })).decision).toBe('pending_approval');

    // Cancel changes nothing.
    const confirm = page.getByRole('dialog', { name: 'Let agents send as you without asking?' });
    await asYou.click();
    await expect(confirm).toContainText('message anyone as you (dana in Acme) without asking first');
    await expect(confirm).toContainText('Direct messages are included');
    await expect(confirm).toContainText(`MCP → Access → ${POST}`);
    await shot(page, `${colorScheme}-2-confirm`);
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    await expect(asYou).toHaveAttribute('aria-checked', 'false');
    expect((await invoke(dm)).decision).toBe('pending_approval');

    await asYou.click();
    await confirm.getByRole('button', { name: 'Send without asking' }).click();
    await expect(asYou).toHaveAttribute('aria-checked', 'true');
    await expect(line(page, 'what')).toHaveText('Runs');
    await expect(dialog.getByTestId('mcp-tool-sentence')).toHaveText('Runs without asking, as the bot and as you.');
    await shot(page, `${colorScheme}-3-both`);
    for (const channel of ['D00000001', 'U00000009', 'C00000001']) {
      const ran = await invoke({ ...dm, channel });
      expect(ran.auto_approved_by?.name, JSON.stringify(ran)).toBe('Slack posts as dana in Acme, every channel and direct message');
      expect(ran.content.error).toContain('not a Slack timestamp');
    }
    const audit = await json(await me.get(`${base}/api/v1/mcp/audit?tool=${POST}`));
    expect(audit.filter((r: { decision: string }) => r.decision === 'auto_approved')).toHaveLength(3);

    // The rules panel says whose it is, in words.
    const panel = await openAccessRules(page);
    const rule = panel.locator('.rule').filter({ hasText: 'Slack posts as dana in Acme' });
    if (!(await rule.isVisible())) await panel.locator('.title').click();
    await expect(rule).toContainText('Slack as you');
    await expect(rule).toContainText('Every channel and direct message');
    await expect(panel).toContainText('Bot only');
    await expect(panel).not.toContainText('posts as you still ask');
    await rule.scrollIntoViewIfNeeded();
    await shot(page, `${colorScheme}-4-rules`);

    // Off asks again.
    await openTool(page);
    await asYou.click();
    await expect(asYou).toHaveAttribute('aria-checked', 'false');
    await expect(line(page, 'why')).toHaveText('Bot won’t ask · posts as you still ask');
    await expect(panel).toContainText('Bot only, posts as you still ask');
    expect((await invoke({ ...dm, channel: 'D00000003' })).decision).toBe('pending_approval');
    expect(errors, errors.join('\n')).toEqual([]);
    await done();
  });
}

test('a waiting request offers the same choice and still waits for its own decision', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  const { invoke, done } = await person(page, [['T00000001', 'Acme']]);
  expect((await invoke({ as: 'user', channel: 'D00000001' })).decision).toBe('pending_approval');
  await page.goto('/#/mcp/approvals');
  const card = page.locator('.ap-card').filter({ hasText: 'D00000001' }).filter({ has: page.getByTestId('slack-as-me-offer') }).first();
  const offer = card.getByTestId('slack-as-me-offer');
  await expect(offer).toBeVisible();
  await expect(card.getByText('Check Slack approval rules')).toBeVisible();
  await shot(page, 'dark-5-approval');
  await offer.getByRole('button').click();
  await page.getByRole('dialog', { name: 'Let agents send as you without asking?' }).getByRole('button', { name: 'Send without asking' }).click();
  await expect(offer).toContainText('This request still needs your decision');
  await expect(card.getByRole('button', { name: 'Approve', exact: true })).toBeVisible();
  expect((await invoke({ as: 'me', channel: 'C00000001' })).auto_approved_by?.scope).toBe('global');
  // Reactions, uploads and read markers were not part of it.
  expect((await invoke({ as: 'me', channel: 'C00000001', ts: 'invalid', name: 'eyes' }, 'otto.slack_react')).decision).toBe('pending_approval');
  expect((await invoke({ channel: 'C00000001', ts: '1730800000.000200' }, 'otto.slack_mark_unread')).decision).toBe('pending_approval');
  await done();
});

test('no longer an MCP admin: your own permission can be taken back, not given again', async ({ page }) => {
  const { invoke, mcp, done } = await person(page, [['T00000001', 'Acme']]);
  const dm = { as: 'user', channel: 'D00000001' };
  let dialog = await openTool(page);
  const asYou = () => dialog.getByRole('switch', { name: 'As you: send without asking' });
  await asYou().click();
  await page.getByRole('dialog', { name: 'Let agents send as you without asking?' }).getByRole('button', { name: 'Send without asking' }).click();
  await expect(asYou()).toHaveAttribute('aria-checked', 'true');
  await mcp('view');
  await page.reload();
  dialog = await openTool(page);
  await expect(asYou()).toHaveAttribute('aria-checked', 'true');
  await expect(dialog.getByRole('switch', { name: 'As the bot: send without asking' })).toBeDisabled();
  await asYou().click();
  await expect(asYou()).toHaveAttribute('aria-checked', 'false');
  await expect(asYou()).toBeDisabled();
  await mcp('admin');
  expect((await invoke(dm)).decision).toBe('pending_approval');
  await done();
});

test('two accounts get one switch each; no account says where to connect one', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const { base, me, done } = await person(page, [['T00000001', 'Acme'], ['T00000002', 'Globex']]);
  let dialog = await openTool(page);
  const acme = dialog.getByRole('switch', { name: 'As you in Acme: send without asking' });
  const globex = dialog.getByRole('switch', { name: 'As you in Globex: send without asking' });
  await expect(globex).toHaveAttribute('aria-checked', 'false');
  await acme.click();
  const confirm = page.getByRole('dialog', { name: 'Let agents send as you without asking?' });
  await expectFullyInViewport(page, confirm.getByRole('button', { name: 'Send without asking' }), 'Confirm');
  await shot(page, 'phone-2-confirm');
  await confirm.getByRole('button', { name: 'Send without asking' }).click();
  await expect(acme).toHaveAttribute('aria-checked', 'true');
  await expect(globex).toHaveAttribute('aria-checked', 'false');
  await expect(dialog).not.toContainText('Runs without asking');
  await shot(page, 'phone-1-two-accounts');
  await page.keyboard.press('Escape');
  await expect(line(page, 'what')).toBeVisible();
  await shot(page, 'phone-3-list');
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);

  // Disconnected: the permission stays visible until it is turned off.
  for (const id of ['T00000001', 'T00000002']) await json(await me.delete(`${base}/api/v1/integrations/slack/me/${id}`));
  await page.reload();
  dialog = await openTool(page);
  await expect(dialog).toContainText('Connect your Slack account first');
  await expect(dialog).toContainText('no longer connected');
  await shot(page, 'phone-4-disconnected');
  await dialog.getByRole('switch', { name: 'Slack posts as dana in Acme, every channel and direct message' }).click();
  await expect(dialog).not.toContainText('no longer connected');
  await dialog.getByRole('link', { name: /Act as me in Slack/ }).click();
  await expect(page).toHaveURL(/settings\/channels/);
  await done();
});
