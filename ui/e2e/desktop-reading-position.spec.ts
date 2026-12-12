import { test, expect, type Locator } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { longThread, mockThread } from './threadsReadingFixture';

test.use({ serviceWorkers: 'block' });

const offset = (row: Locator) => row.evaluate(async el => {
  await new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
  return el.getBoundingClientRect().top - el.closest('.rt-scroll')!.getBoundingClientRect().top;
});

async function readAt(row: Locator, position = 4): Promise<void> {
  await expect(async () => {
    await row.evaluate((el, y) => {
      const list = el.closest('.rt-scroll')!;
      list.dispatchEvent(new WheelEvent('wheel', { deltaY: -400 }));
      list.scrollTop += el.getBoundingClientRect().top - list.getBoundingClientRect().top - y;
    }, position);
    expect(Math.abs(await offset(row) - position)).toBeLessThanOrEqual(2);
  }).toPass({ timeout: 5000 });
}

test('paging into older history, changing tabs and returning to live keep the right message visible', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const { items, turns } = longThread(165);
  await mockThread(page, wsId, 'older', items, turns);
  await page.goto('/#/threads/older');
  const list = page.locator('.rt-scroll');
  await expect(list.locator('.rt-older-meta')).toContainText('Showing 200', { timeout: 30_000 });
  // Capture the first answer before crossing the 240px auto-page boundary.
  await list.evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -400 }));
    el.scrollTop = 390;
  });
  await expect(list).toHaveAttribute('data-at-bottom', '0');
  // Let the first offscreen row resolve its intrinsic height before
  // recording a visible text position.
  await expect(list.locator('[data-rt-msg="a67"]')).toBeVisible();
  await offset(list.locator('[data-rt-msg="a67"]'));
  const before = await list.evaluate((el) => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -400 }));
    el.scrollTop = 155;
    const row = el.querySelector<HTMLElement>('.rt-assistant[data-rt-msg]')!;
    return { id: row.dataset.rtMsg!, y: row.getBoundingClientRect().top - el.getBoundingClientRect().top };
  });
  await expect(list.locator('.rt-newer')).toBeVisible();
  expect(Math.abs(await offset(list.locator('[data-rt-msg="' + before.id + '"]')) - before.y), 'first answer after prepend').toBeLessThanOrEqual(2);

  const old = list.locator('[data-rt-msg="a35"]');
  await expect(old).toBeVisible();
  await readAt(old, -6);
  await page.evaluate(() => { location.hash = '#/settings/threads'; });
  await expect(page.getByTestId('settings-threads')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/threads/older'; });
  await expect(old).toBeVisible();
  expect(Math.abs(await offset(old) + 6), 'return to an answer outside the live window').toBeLessThanOrEqual(2);
  await page.getByTestId('runtime-new-pill').click();
  await expect(list.locator('[data-rt-msg="a165"]')).toBeInViewport();
  await expect(list.locator('.rt-newer')).toHaveCount(0);
});

type RuntimeMock = {
  seed: (row: Record<string, unknown>) => void;
  say: (sid: string, texts: string[]) => void;
  stream: (sid: string, messageId: string, text: string) => void;
  prompts: { id: string }[];
};

test('a parent keeps its paragraph through a live append, a child visit and an offscreen update', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => !!(window as unknown as { __mockRuntime?: RuntimeMock }).__mockRuntime?.seed);
  await page.evaluate(() => {
    const m = (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime;
    m.seed({ id: 'parent', title: 'Release review', provider: 'claude' });
    m.seed({ id: 'reviewer', title: 'Review files', provider: 'codex', parent_id: 'parent' });
    m.say('parent', Array.from({ length: 40 }, (_, i) => 'Note ' + i + '\n\nSome further detail here.'));
    location.hash = '#/threads/parent';
  });
  const thread = page.getByTestId('runtime-thread-parent');
  const note = thread.getByText('Note 21', { exact: true });
  await expect(note).toBeVisible({ timeout: 15_000 });
  await readAt(note);
  await page.evaluate(() => (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime.stream('parent', 'stream-1', 'A new result'));
  await expect(thread.getByTestId('runtime-new-pill')).toBeVisible();
  expect(Math.abs(await offset(note) - 4), 'live update').toBeLessThanOrEqual(2);
  await page.getByTestId('thread-family-fold-parent').click();
  await page.getByTestId('thread-row-reviewer').locator('.tr-main').click();
  const child = page.getByTestId('thread-pane-reviewer');
  await expect(child).toBeVisible();
  await page.evaluate(() => (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime.say('parent', ['While away']));
  await child.getByRole('button', { name: 'Back to Release review' }).click();
  await expect(note).toBeVisible();
  await expect(thread.getByText('While away', { exact: true })).toBeVisible();
  expect(Math.abs(await offset(note) - 4), 'back from child').toBeLessThanOrEqual(2);
});

test('embedded PR conversation keeps its line while maximised and after another PR opens', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_rail_expanded', '0');
  });
  await page.setViewportSize({ width: 1600, height: 950 });
  await page.goto('/#/git');
  const open = async (id: number) => {
    await page.evaluate(n => { location.hash = '#/git/rep_otto/pr/' + n; }, id);
    await expect(page.locator('.prd[data-pr="' + id + '"] .prd-title')).toBeVisible();
  };
  await open(51);
  await page.getByRole('button', { name: 'More pull request actions' }).click();
  await page.locator('.ctx-menu').getByText('Explain this PR', { exact: true }).click();
  const panel = page.getByTestId('pr-agent-panel');
  await expect(panel.getByTestId('embedded-runtime-thread')).toBeVisible();
  await page.waitForFunction(() => !!(window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime.prompts.length);
  await page.evaluate(() => {
    const m = (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime;
    m.say(m.prompts[0].id, Array.from({ length: 24 }, (_, i) => 'Finding ' + i + '\n\n' + 'Check the changed file. '.repeat(10)));
  });
  const finding = panel.getByText('Finding 12', { exact: true });
  await readAt(finding);
  const width = (await panel.boundingBox())!.width;
  await panel.getByTestId('embedded-thread-maximize').click();
  await expect.poll(async () => (await panel.boundingBox())!.width).toBeGreaterThan(width + 100);
  expect(Math.abs(await offset(finding) - 4), 'maximised').toBeLessThanOrEqual(2);
  await open(42);
  await expect(panel.getByTestId('embedded-runtime-draft')).toBeVisible();
  await open(51);
  await expect(finding).toBeVisible();
  expect(Math.abs(await offset(finding) - 4), 'returning to the PR').toBeLessThanOrEqual(2);
});
