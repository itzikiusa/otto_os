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
