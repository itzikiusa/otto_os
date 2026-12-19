import { test as baseTest, expect, type APIRequestContext, type Page } from '@playwright/test';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';

type Project = { ctx: APIRequestContext; base: string; id: string; root: string };
const test = baseTest.extend<{ project: Project }>({
  project: async ({}, use) => {
    const { ctx, base } = await apiCtx();
    const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-ide-links-')));
    try {
      writeFileSync(join(root, 'a.txt'), 'Start here');
      writeFileSync(join(root, 'target.txt'), 'One\nTwo\nThird line target\n');
      const workspace = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'IDE agent links', root_path: root } });
      expect(workspace.ok()).toBe(true);
      await use({ ctx, base, id: (await workspace.json()).id, root });
    } finally {
      await ctx.dispose();
      rmSync(root, { recursive: true, force: true });
    }
  },
});
test.use({ viewport: { width: 1520, height: 900 } });

async function openAgent(page: Page, { root, id }: Project) {
  await page.addInitScript(workspace => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agent.provider', 'claude');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto_right_open', '0');
  }, id);
  const params = new URLSearchParams({ root, file: join(root, 'a.txt') });
  await page.goto(`/#/ide?${params}`);
  const editor = page.locator('.ide-editor-area .cm-content').first();
  await expect(editor).toContainText('Start here', { timeout: 20_000 });
  await page.getByTestId('ide-toggle-agent').click();
  return editor;
}

test('removing a selection after a refused send prevents resending its old IDE context', async ({ page, project }) => {
  const editor = await openAgent(page, project);
  await page.getByTestId('ide-agent-composer').fill('Open the discussion');
  await page.getByTestId('ide-agent-send').click();
  const thread = page.getByTestId('embedded-runtime-thread');
  await expect(thread.locator('.rt-assistant').last()).toContainText('Open the discussion', { timeout: 20_000 });
  await editor.click();
  await page.keyboard.press('Meta+a');
  await page.getByTestId('ide-selection-add-agent').click();
  const chip = page.getByTestId('ide-context-chip').filter({ hasText: 'a.txt' });
  await expect(chip).toBeVisible();
  const sent: string[] = [];
  await page.route('**/api/v1/runtime-sessions/*/prompt', r => {
    sent.push(r.request().postDataJSON().text);
    return sent.length === 1 ? r.fulfill({ status: 409, json: { message: 'Please retry' } }) : r.continue();
  });
  const composer = thread.getByTestId('ide-agent-composer');
  const send = thread.getByTestId('ide-agent-send');
  await composer.fill('Explain the implementation');
  await send.click();
  const resend = thread.getByRole('button', { name: 'Resend', exact: true });
  await expect(resend).toBeVisible();
  expect(sent[0]).toContain('Start here');
  await chip.getByRole('button', { name: /^Remove / }).click();
  await expect(chip).toHaveCount(0);
  await expect(resend).toHaveCount(0);
  await expect(composer).toHaveValue('Explain the implementation');
  await send.click();
  await expect.poll(() => sent.length).toBe(2);
  expect(sent[1]).toContain('Explain the implementation');
  expect(sent[1]).not.toContain('Start here');
});

for (const width of [1520, 820, 390]) {
  test(`embedded IDE agent link reveals the editor and preserves the thread and draft at ${width}px`, async ({ page, project }) => {
    const sheet = width < 1520;
    await page.setViewportSize({ width, height: 900 });
    const editor = await openAgent(page, project);
    await page.getByTestId('ide-agent-composer').fill('Check `target.txt:3:7` in the editor.');
    await page.getByTestId('ide-agent-send').click();
    const thread = page.getByTestId('embedded-runtime-thread');
    const link = thread.locator('a.file-ref[data-path="target.txt"][data-anchor="3:7"]').last();
    await expect(link).toBeVisible({ timeout: 20_000 });
    if (sheet) await expect(page.getByTestId('ide-agent')).toHaveClass(/sheet/);
    else await expect(page.getByTestId('ide-agent')).not.toHaveClass(/sheet/);
    const draft = thread.getByTestId('ide-agent-composer');
    await draft.fill('Keep this follow-up');
    await link.click();
    await expect(editor).toContainText('Third line target');
    if (sheet) {
      await expect(thread).not.toBeVisible();
      await expect(editor).toBeVisible();
      await page.getByTestId('ide-toggle-agent').click();
    } else {
      await expect(page.getByText('Ln 3, Col 7')).toBeVisible();
    }
    await expect(draft).toHaveValue('Keep this follow-up');
    await expect(link).toBeVisible();
    await expect(page.getByTestId('rpanel-close')).not.toBeVisible();
  });
}

test('IDE PTY thread link menu uses the paired editor', async ({ page, project }) => {
  const { base, ctx, root, id } = project;
  const sessionId = '00000000-0000-4000-8000-000000000123';
  const path = join(root, `${sessionId}.jsonl`);
  const text = 'See `target.txt:2:3` for the result.';
  writeFileSync(path, [
    { type: 'user', uuid: 'first', message: { role: 'user', content: 'Where is the answer?' } },
    { type: 'assistant', uuid: 'reply', message: { role: 'assistant', id: 'answer', content: [{ type: 'text', text }] } },
  ].map(item => JSON.stringify({ ...item, sessionId, timestamp: '2026-09-13T12:00:00Z' }) + '\n').join(''));
  const pty = await ctx.post(`${base}/api/v1/workspaces/${id}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Report chat', cwd: root,
      meta: { surface: 'threads', origin: 'e2e', nested_provider: 'claude', e2e_transcript_path: path } },
  });
  expect(pty.ok()).toBe(true);
  const editor = await openAgent(page, project);
  await page.getByTestId('ide-agent-sessions').click();
  await page.locator('.ctx-menu').getByText('Report chat', { exact: true }).first().click();
  const link = page.getByTestId('ide-agent-messages').locator('a.file-ref[data-path="target.txt"]');
  await link.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Open in editor' }).click();
  await expect(editor).toContainText('Third line target');
  await expect(page.getByText('Ln 2, Col 3')).toBeVisible();
  await expect(link).toBeVisible();
  await expect(page.getByTestId('rpanel-close')).not.toBeVisible();
});

test('leaving the paired thread cancels an outstanding editor link', async ({ page, project }) => {
  const editor = await openAgent(page, project);
  await page.getByTestId('ide-agent-composer').fill('See [the answer](target.txt#L3).');
  await page.getByTestId('ide-agent-send').click();
  const thread = page.getByTestId('embedded-runtime-thread');
  const link = thread.locator('a.file-ref[data-path="target.txt"]').last();
  await expect(link).toBeVisible({ timeout: 20_000 });

  let resume!: () => void;
  const paused = new Promise<void>(resolve => { resume = resolve; });
  await page.route('**/api/v1/fs/resolve', async route => {
    await paused;
    await route.continue();
  });
  const [lookup] = await Promise.all([page.waitForRequest('**/api/v1/fs/resolve'), link.click()]);
  try {
    await page.getByTestId('ide-agent-new').click();
    await expect(thread).not.toBeVisible();
  } finally {
    resume();
  }
  const response = await lookup.response();
  expect(response?.ok()).toBe(true);
  expect((await response!.json()).results[0].exists).toBe(true);
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await expect(editor).toContainText('Start here');
  await expect(page.getByTestId('rpanel-close')).not.toBeVisible();
});

for (const width of [1360, 820]) {
  test(`IDE agent and global panel share one visible toggle at ${width}px`, async ({ page, project }) => {
    await page.setViewportSize({ width, height: 900 });
    await openAgent(page, project);
    const agent = page.getByTestId('ide-agent-composer');
    await expect(agent).toBeVisible();
    const toggle = page.getByTestId('open-side-panel');
    await expect(toggle).toHaveCount(1);
    await toggle.click();
    await expect(page.locator('.rpanel')).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'AI coding agent' })).not.toBeVisible();
    await expect(toggle).toHaveCount(1);
    await toggle.click();
    await expect(page.locator('.rpanel')).not.toBeVisible();
    await expect(agent).toBeVisible();
    await expect(toggle).toBeFocused();
  });
}

test('a typed IDE question hides replacement prompts and a failed link retries in the sheet', async ({ page, project }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const editor = await openAgent(page, project);
  const draft = page.getByTestId('ide-agent-composer');
  const suggestions = page.getByTestId('ide-agent-suggestions');
  await expect(suggestions).toBeVisible();
  await draft.fill('Check `target.txt:3:7` and `missing.ts`.');
  await expect(suggestions).not.toBeVisible();
  await expect(draft).toHaveValue('Check `target.txt:3:7` and `missing.ts`.');
  await page.getByTestId('ide-agent-send').click();
  const thread = page.getByTestId('embedded-runtime-thread');
  const link = thread.locator('.rt-user a.file-ref[data-path="target.txt"][data-anchor="3:7"]').first();
  await expect(link).toHaveAttribute('data-resolved-path', join(project.root, 'target.txt'));
  await expect(thread.locator('.rt-user a[data-path="missing.ts"]')).toHaveCount(0);
  await thread.getByTestId('ide-agent-composer').fill('Keep this follow-up');
  await expect(thread.locator('.rt-foot .rt-plus')).toHaveCount(1);
  await expect(thread.getByTestId('ide-agent-add-context')).toHaveCount(0);
  await thread.getByTestId('runtime-plus').click();
  await expect(page.getByText('Mark current editor selection', { exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.route('**/api/v1/ide/fs/file?**', async route => {
    if (new URL(route.request().url()).searchParams.get('path')?.endsWith('target.txt')) {
      await route.fulfill({ status: 403, json: { code: 'forbidden', message: 'Sample read denied' } });
    } else await route.continue();
  });
  await link.click();
  const failure = page.getByTestId('ide-agent-panel').getByRole('alert');
  await expect(failure).toContainText('target.txt');
  await expect(editor).toContainText('Start here');
  await expect(thread.getByTestId('ide-agent-composer')).toHaveValue('Keep this follow-up');
  await page.unroute('**/api/v1/ide/fs/file?**');
  await failure.getByRole('button', { name: 'Retry' }).click();
  await expect(editor).toContainText('Third line target');
  await expect(thread).not.toBeVisible();
  await page.getByRole('button', { name: 'Back to a.txt' }).click();
  await expect(editor).toContainText('Start here');
});
