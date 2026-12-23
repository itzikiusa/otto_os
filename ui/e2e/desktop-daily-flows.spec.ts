import { test, expect } from '@playwright/test';
import { expectNoHorizontalOverflow, threadListAction } from './helpers';

interface MockWindow extends Window {
  __mockRuntime: {
    creates: Record<string, unknown>[];
    prompts: Record<string, unknown>[];
    seed(row: Record<string, unknown>): string;
    exchange(id: string, prompt: string, answer: string): void;
    approval(id: string, command: string): void;
  };
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await page.setViewportSize({ width: 1360, height: 840 });
  await page.goto('/#/agents');
  await page.waitForFunction(() => typeof (window as unknown as MockWindow).__mockRuntime?.seed === 'function');
  await expect(page.getByTestId('agents-inbox')).toBeVisible({ timeout: 30_000 });
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const req = new URL(input instanceof Request ? input.url : String(input), location.href);
      if (req.pathname.endsWith('/fs/stat')) return Promise.resolve(Response.json({ path: req.searchParams.get('path'), exists: true, is_dir: true }));
      return mock(input, init);
    };
  });
});

test('a round trip between session kinds keeps the selected agent, model, effort and active subfolder', async ({ page }) => {
  await page.getByText('codex #1', { exact: true }).first().click();
  await page.getByRole('button', { name: /^New session/ }).first().click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  const thread = dialog.getByRole('radio', { name: 'Thread', exact: true });
  await thread.click();
  const codex = dialog.getByRole('radio', { name: /codex/i });
  await codex.click();
  await dialog.getByTestId('ns-active-folder').click();
  await dialog.getByTestId('ns-model').click();
  const picker = page.getByTestId('model-picker');
  await picker.getByRole('option', { name: /^GPT-5.4/ }).click();
  await picker.getByRole('button', { name: 'High', exact: true }).click();
  await page.keyboard.press('Escape');
  await dialog.locator('#ns-prompt').fill('Check the timer.');
  for (let i = 0; i < 2; i++) {
    await dialog.getByRole('radio', { name: 'Terminal', exact: true }).click();
    await thread.click();
    await expect(codex).toHaveAttribute('aria-checked', 'true');
    await expect(dialog.getByTestId('ns-model')).toContainText('GPT-5.4 · High');
  }
  await expect(dialog.getByTestId('ns-target')).toContainText('/Users/dev/otto/ui');
  await dialog.getByRole('button', { name: 'Start thread' }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.creates[0])).toMatchObject({
    provider: 'codex', model: 'gpt-5.4', effort: 'high', cwd: '/Users/dev/otto/ui',
  });
  await expect.poll(() => page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.prompts[0])).toMatchObject({ text: 'Check the timer.', effort: 'high' });
});

test('workspace creation has a dedicated phone target', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await page.evaluate(() => { location.hash = '#/agents'; });
  const plus = page.getByRole('button', { name: 'New session in otto', exact: true });
  await expect(plus).toBeVisible();
  for (const x of [-15, 15]) {
    const box = (await plus.boundingBox())!;
    expect(box.width).toBeGreaterThanOrEqual(44);
    await page.mouse.click(box.x + box.width / 2 + x, box.y + box.height / 2);
    await expect(page.getByTestId('ns-target')).toContainText('/Users/dev/otto');
    await expectNoHorizontalOverflow(page);
    await page.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(page.getByTestId('agents-workspace-wsp_otto')).toHaveAttribute('aria-expanded', 'true');
  }
});

test('draft indicator and default effort remain legible when comparing a model', async ({ page }) => {
  await page.evaluate(() => {
    const m = (window as unknown as MockWindow).__mockRuntime;
    const id = m.seed({ id: 'rt_draft', title: 'Draft report', provider: 'codex' });
    m.seed({ id: 'rt_other', title: 'Other task', provider: 'claude' });
    location.hash = '#/threads/' + id;
  });
  const model = page.getByTestId('runtime-model');
  await expect(model).toContainText('Default effort');
  const draft = page.getByTestId('runtime-composer');
  await draft.fill('Read the report.\nStart with the last failure.');
  await model.click();
  const picker = page.getByTestId('model-picker');
  await expect(picker.getByTestId('picker-effort')).toBeVisible();
  await expect.poll(async () => {
    const box = (await picker.boundingBox())!;
    return box.y + box.height <= (await draft.boundingBox())!.y;
  }).toBe(true);
  await page.keyboard.press('Escape');
  // Agents may have read the thread list before the rows above existed.
  await threadListAction(page, 'Refresh threads and git status');
  await page.getByTestId('thread-row-rt_other').click();
  const cue = page.getByTestId('thread-draft-rt_draft');
  await expect(cue).toBeVisible();
  await page.getByTestId('thread-row-rt_draft').click();
  await expect(draft).toHaveValue(/last failure/);
  await page.getByTestId('runtime-send').click();
  await expect(cue).toBeHidden();
});

test('narrow approval exposes a 24-character folder, touch actions and the outcome', async ({ page }) => {
  const cwd = '/工作目录/平台服务/生产环境/离线重试检查工具';
  await page.setViewportSize({ width: 320, height: 600 });
  await page.evaluate((folder) => {
    const m = (window as unknown as MockWindow).__mockRuntime;
    const id = m.seed({ id: 'rt_approve', title: 'Check a folder', provider: 'codex', cwd: folder });
    m.exchange(id, 'Check the retry.', 'Checking it now.');
    m.approval(id, 'npm run test -- retry.test.ts');
    location.hash = '#/threads/' + id;
  }, cwd);
  await page.getByTestId('approval-folder').click();
  await expect(page.getByTestId('approval-full-folder')).toHaveText(cwd);
  for (const id of ['accept', 'decline']) {
    const button = page.getByTestId('runtime-dock-' + id);
    await expect(button).toBeInViewport({ ratio: 1 });
    expect((await button.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    await expect(button.locator('kbd')).toBeHidden();
  }
  await expectNoHorizontalOverflow(page);
  const waiting = () => page.evaluate(() => localStorage.getItem('otto_runtime_waiting') ?? '');
  await expect.poll(waiting).toContain('rt_approve');
  await page.getByTestId('runtime-dock-accept').click();
  await expect.poll(waiting).not.toContain('rt_approve');
  const item = page.locator('[data-item-type=approval_request]').last();
  await expect(item.getByTestId('runtime-approval-note')).toHaveText('Allowed once');
  await expect(item).not.toContainText(/\b0 ?ms/);
  await item.getByRole('button').first().click();
  await expect(item).toContainText(cwd);
});

test('one destination stays visible in landscape and templates append without erasing a draft', async ({ page }) => {
  await page.setViewportSize({ width: 667, height: 320 });
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const stage = page.getByTestId('new-thread-stage');
  for (const id of ['new-thread-project', 'new-thread-checkout', 'new-thread-branch']) {
    const control = stage.getByTestId(id);
    await expect(control).toBeInViewport({ ratio: 1 });
    expect((await control.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  }
  await expect(stage.getByTestId('new-thread-access-summary')).toContainText('without prompts');
  await stage.getByTestId('runtime-access').click();
  await page.getByRole('menuitemcheckbox', { name: /Asks before acting/ }).click();
  await expect(stage.getByTestId('new-thread-access-summary')).toContainText('This draft · Ask before');
  await page.setViewportSize({ width: 320, height: 640 });
  const draft = stage.getByTestId('new-thread-input');
  await draft.fill('Keep this line');
  const template = async () => {
    await stage.getByTestId('append-template').click();
    await page.getByRole('menuitem', { name: 'Review changes' }).click();
    await expect(page.getByRole('dialog')).toContainText('Review the uncommitted changes');
  };
  await template();
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(draft).toHaveValue('Keep this line');
  await template();
  await page.getByRole('button', { name: 'Append template' }).click();
  await expect(draft).toHaveValue('Keep this line\n\nReview the uncommitted changes and point out bugs, regressions, or missing tests.');
  await expectNoHorizontalOverflow(page);
});

test('the footer breaks down global work without counting idle sessions', async ({ page }) => {
  const footer = page.getByRole('button', { name: 'All activity · 2 working' });
  await footer.click();
  const menu = page.locator('.ctx-menu');
  for (const label of ['Agents', 'Workflows']) {
    await expect(menu.getByRole('menuitem', { name: new RegExp(label) })).toContainText('1 working');
  }
});

test('a new Codex thread carries supervised access and high effort through its first request', async ({ page }, info) => {
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const stage = page.getByTestId('new-thread-stage');
  await stage.getByTestId('runtime-access').click();
  await page.getByRole('menuitemcheckbox', { name: /Asks before acting/ }).click();
  await stage.getByTestId('picker-agent').click();
  const picker = page.getByTestId('model-picker');
  await picker.getByTestId('model-picker-provider-codex').click();
  await picker.getByRole('option', { name: /^GPT-5.4/ }).click();
  await picker.getByRole('button', { name: 'High', exact: true }).click();
  await page.keyboard.press('Escape');
  await expect(stage.getByTestId('picker-agent')).toContainText('High');
  await expect(stage.getByTestId('new-thread-access-summary')).toContainText('This draft · Ask before');
  await stage.getByTestId('new-thread-input').fill('Check the timer.');
  await page.screenshot({ path: info.outputPath('stage-supervised.png'), animations: 'disabled' });
  await stage.getByTestId('new-thread-send-btn').click();
  await expect.poll(() => page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.creates[0])).toMatchObject({
    provider: 'codex', model: 'gpt-5.4', effort: 'high', access_mode: 'approval-required',
  });
  await expect.poll(() => page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.prompts[0])).toMatchObject({ text: 'Check the timer.', effort: 'high' });
  const control = page.getByTestId('runtime-model');
  await expect(control).toContainText('High');
  await control.click();
  await picker.getByTestId('picker-effort').getByRole('button', { name: 'Default', exact: true }).click();
  await page.keyboard.press('Escape');
  await expect(control).toContainText('Default effort');
});

test('at 320 px a fresh Codex thread exposes its default effort without truncation', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await page.evaluate(() => {
    const m = (window as unknown as MockWindow).__mockRuntime;
    const id = m.seed({ id: 'rt_default', title: 'Default effort', provider: 'codex' });
    location.hash = '#/threads/' + id;
  });
  const model = page.getByTestId('runtime-model');
  await expect(model).toContainText('Default effort');
  const text = model.locator('.ellipsis');
  await expect(text).toBeVisible();
  await page.screenshot({ path: info.outputPath('codex-default.png'), animations: 'disabled' });
  expect(await text.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  const send = (await page.getByTestId('runtime-send').boundingBox())!;
  expect(send.x + send.width).toBeGreaterThan(290);
  await model.click();
  await expect(page.getByTestId('model-picker')).toContainText('Model and effort');
  await expectNoHorizontalOverflow(page);
});

test('reading layout isolates the focused split pane and brings both drafts back', async ({ page }) => {
  await page.setViewportSize({ width: 1660, height: 900 });
  await page.evaluate(() => {
    const m = (window as unknown as MockWindow).__mockRuntime;
    const id = m.seed({ id: 'rt_left', title: 'Left', provider: 'codex' });
    m.seed({ id: 'rt_right', title: 'Right', provider: 'claude' });
    location.hash = '#/threads/' + id;
  });
  const left = page.getByTestId('runtime-thread-rt_left').getByTestId('runtime-composer');
  const right = page.getByTestId('runtime-thread-rt_right').getByTestId('runtime-composer');
  const pick = async (name: string) => {
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').first().getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name }).click();
  };
  await expect(left).toBeVisible();
  // Agents may have read the thread list before the rows above existed.
  await threadListAction(page, 'Refresh threads and git status');
  await expect(page.getByTestId('thread-row-rt_right')).toBeVisible();
  await pick('Split');
  await left.fill('Left draft');
  await right.click();
  await right.fill('Right draft');
  await pick('Reading layout');
  await expect(left).toBeHidden();
  await expect(right).toBeVisible();
  await expect(right).toHaveValue('Right draft');
  await pick('Leave reading layout');
  await expect(left).toBeVisible();
  await expect(left).toHaveValue('Left draft');
  await expect(right).toHaveValue('Right draft');
});

test('a delayed folder check cannot change the destination or submit through Cancel', async ({ page }) => {
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    window.fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : String(input), location.href);
      if (url.pathname.endsWith('/fs/stat')) await new Promise<void>(resolve =>
        window.addEventListener('finish-check', () => resolve(), {once: true}));
      return mock(input, init);
    };
  });
  await page.getByRole('button', { name: /^New session/ }).first().click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await dialog.getByRole('radio', { name: 'Thread', exact: true }).click();
  await dialog.getByRole('radio', { name: /codex/i }).click();
  const prompt = dialog.locator('#ns-prompt');
  await prompt.fill('Do not send this.');
  await dialog.getByRole('button', { name: 'Start thread' }).click();
  await expect(dialog.getByRole('button', { name: 'Checking folder…' })).toBeDisabled();
  expect(await prompt.evaluate(el => !!el.closest('[inert]'))).toBe(true);
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(page.getByText('Discard this new session?')).toBeVisible();
  await page.evaluate(() => window.dispatchEvent(new Event('finish-check')));
  await expect(dialog.locator('#ns-prompt')).toHaveValue('Do not send this.');
  await expect.poll(() => prompt.evaluate(el => !!el.closest('[inert]'))).toBe(false);
  const keep = page.getByRole('button', { name: 'Keep editing' });
  await keep.press('Meta+Enter');
  // Chromium may leave the discard prompt open for a modified Enter.
  expect(await prompt.evaluate(el => !!el.closest('[inert]'))).toBe(false);
  if (await keep.isVisible()) await keep.click();
  await expect(dialog.getByRole('button', { name: 'Start thread' })).toBeEnabled();
  await expect(prompt).toHaveValue('Do not send this.');
  expect(await page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.creates)).toHaveLength(0);
});

test.describe('touch keyboard', () => {
  test.use({ hasTouch: true, isMobile: true });

  test('Return inserts a newline in the opening message without launching', async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 568 });
    // The desktop window had opened a session; on a phone New session is on the list.
    await page.getByTestId('agents-back-to-list').click();
    await page.getByRole('button', { name: /^New session/ }).first().click();
    const dialog = page.getByRole('dialog', { name: 'New session' });
    await dialog.getByRole('radio', { name: 'Thread', exact: true }).click();
    await dialog.getByRole('radio', { name: /codex/i }).click();
    const prompt = dialog.locator('#ns-prompt');
    await prompt.fill('Line one');
    await prompt.press('Enter');
    await expect(prompt).toHaveValue('Line one\n');
    expect(await page.evaluate(() => (window as unknown as MockWindow).__mockRuntime.creates)).toHaveLength(0);
  });
});
