import { test, expect, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { at, ITEMS, mockThread, TURNS } from './threadsReadingFixture';

// ─────────────────────────────────────────────────────────────────────────────
// The Threads reading experience on a mocked, finished thread (the shape every
// provider's driver emits: user / assistant messages, commands, file changes
// with a unified diff or old/new text): the 760 px reading column in reading
// type, the finished turn's one-line work fold, the end-of-turn changes card
// and the composer card. OTTO_E2E_SHOTS=<dir> keeps light/dark screenshots.
// ─────────────────────────────────────────────────────────────────────────────

test.use({ serviceWorkers: 'block' });
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
let workspaceId = '';

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base, 'Reading WS');
  await ctx.dispose();
});

async function shoot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: `${SHOTS}/${name}-${scheme}.png`, animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}


test('a long answer keeps rich text, working links and late diff lines', async ({ page }) => {
  const runs = Array.from({ length: 260 }, (_, i) => '**step' + i + '**').join(' ');
  const paragraphs = Array.from({ length: 110 }, (_, i) => 'Part ' + i + ' with an *example*');
  const additions = Array.from({ length: 128 }, (_, i) => '+value-' + i);
  const code = ['```diff', '@@ -1,1 +1,128 @@', '-before', ...additions, '```'].join('\n');
  const text = [runs, ...paragraphs, code, '[Read the final report](https://example.invalid/report)'].join('\n\n');
  await mockThread(page, workspaceId, 'long-answer', [ITEMS[0], { ...ITEMS.at(-1), text }], TURNS);
  await page.goto('/#/threads/long-answer');
  const answer = page.getByTestId('runtime-thread-long-answer').locator('.rt-assistant .md-body');
  await expect(answer.locator('strong')).toHaveCount(260);
  await expect(answer.locator('em')).toHaveCount(110);
  await expect(answer.getByRole('link', { name: 'Read the final report' })).toHaveAttribute('href', 'https://example.invalid/report');
  await expect(answer.locator('.language-diff .hljs-addition').last()).toHaveText('+value-127');
  await expectNoHorizontalOverflow(page);
});

test('a long turn retains every command in its expandable work history', async ({ page }) => {
  const commands = Array.from({ length: 48 }, (_, i) => ({
    ...ITEMS[1], id: 'cmd' + i, ordinal: i + 2, input: 'echo checkpoint-' + i, output: 'step ' + i,
  }));
  await mockThread(page, workspaceId, 'many-commands', [ITEMS[0], ...commands, { ...ITEMS.at(-1), ordinal: 50 }], TURNS);
  await page.goto('/#/threads/many-commands');
  const thread = page.getByTestId('runtime-thread-many-commands');
  const fold = thread.locator('[data-testid^="runtime-fold-"] > summary');
  await expect(fold).toContainText('48 commands');
  await fold.click();
  await thread.getByText('Ran 48 commands', { exact: true }).click();
  const entries = thread.locator('[data-item-type="command_execution"]');
  await expect(entries).toHaveCount(commands.length);
  await expect(entries.first()).toContainText('checkpoint-0');
  await expect(entries.last()).toContainText('checkpoint-47');
});

test('a finished thread reads as one calm column', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  await mockThread(page, workspaceId, 'read-1', ITEMS, TURNS);
  await page.goto('/#/threads/read-1');
  const thread = page.getByTestId('runtime-thread-read-1');
  await expect(thread.getByText('Offline edits now survive')).toBeVisible({ timeout: 30_000 });
  // R1: one 760 px column in reading type.
  const prose = thread.locator('.rt-assistant .md-body').first();
  expect(await prose.evaluate((el) => getComputedStyle(el).fontSize)).toBe('15px');
  const col = (await thread.locator('.rt-col').boundingBox())!;
  const dock = (await thread.locator('.rt-composer').boundingBox())!;
  expect(col.width).toBeLessThanOrEqual(760 + 2 * 24 + 1);
  expect(Math.abs(dock.x + dock.width / 2 - (col.x + col.width / 2))).toBeLessThan(2);
  // R2: the finished turn is one line that says what was done.
  await expect(thread.locator('[data-testid^="runtime-fold-"] > summary')).toHaveText(/^\s*Worked for 2 min 13 s · ran 4 commands and edited 3 files\s*$/);
  // R3: the end-of-turn changes card, names only where an edit carries no text.
  const card = thread.getByTestId('runtime-turn-changes');
  await expect(card).toContainText('3 changed files');
  await expect(card).toContainText('+6');
  await expect(card).toContainText('−2');
  await expect(card.getByRole('button', { name: /3 changed files/ })).toHaveAttribute('aria-expanded', 'true'); // ≤ 5 files: open
  await expect(card.locator('li')).toHaveText([/src\/sync\/queue\.ts\s*\+4\s*−1/, /src\/notes\.ts\s*\+2\s*−1/, /^\s*README\.md\s*$/]);
  // R5: times show on hover only (still in the accessibility tree).
  const time = thread.getByTestId('runtime-assistant-time');
  await page.mouse.move(5, 500);
  await expect(time).toHaveCSS('opacity', '0');
  await thread.locator('.rt-assistant').hover();
  await expect(time).toHaveCSS('opacity', '1');
  // R4: the composer row keeps only "+", the non-default access, the model and the primary.
  await expect(thread.getByTestId('runtime-plan')).toHaveCount(0);
  await thread.getByTestId('runtime-plus').click();
  const menu = page.locator('.ctx-menu');
  await expect(menu.getByRole('menuitem', { name: /Attach an image or PDF/ })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: /Mention a file or agent/ })).toBeVisible();
  await expect(menu.getByRole('menuitemcheckbox', { name: /Access: Asks before acting/ })).toBeVisible();
  await page.keyboard.press('Escape');
  await shoot(page, 'desktop');
  await card.getByTestId('runtime-turn-changes-open').click();
  await expect(page.getByTestId('threads-inspector').or(page.locator('[data-testid^="thread-changes"]')).first()).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(thread.getByText('Offline edits now survive')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'phone');
});

test('while a turn runs, its finished steps fold to "N earlier steps" and the live one shows', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  const live = ITEMS.slice(0, 8).map((i) => (i.id === 'c4' ? { ...i, status: 'running', completed_at: null } : i));
  await mockThread(page, workspaceId, 'read-2', live, [{ id: 't1', ordinal: 1, status: 'running', started_at: at(0), completed_at: null }]);
  await page.goto('/#/threads/read-2');
  const thread = page.getByTestId('runtime-thread-read-2');
  const earlier = thread.getByTestId('runtime-earlier-steps');
  await expect(earlier).toContainText('6 earlier steps', { timeout: 30_000 });
  await expect(thread.locator('[data-item-type="command_execution"]').filter({ hasText: 'npm run lint' })).toBeVisible();
  const older = thread.locator('[data-item-type="command_execution"]').filter({ hasText: 'npm test -- sync' });
  await expect(older).toBeHidden();
  await earlier.locator('summary').click();
  await expect(older).toBeVisible();
  await shoot(page, 'running');
});

test('a paged transcript identifies the copied excerpt without fetching the rest', async ({ page }) => {
  await mockThread(page, workspaceId, 'read-excerpt', ITEMS, TURNS);
  await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', {
    value: { writeText: async (text: string) => { sessionStorage.setItem('copied', text); } },
  }));
  let olderRequests = 0;
  await page.route('**/api/v1/runtime-sessions/read-excerpt/events**', (route) => {
    if (route.request().url().includes('before_turn_ordinal')) olderRequests++;
    return route.fulfill({ json: {
      kind: 'snapshot', snapshot_sequence: 3, snapshot: {
        provider_session: { status: 'ready', cwd: '/tmp/harbor', model: null, updated_at: at(134), last_error: null },
        provider_thread: null, turns: [{ ...TURNS[0], ordinal: 51 }], turn_items: ITEMS,
        runtime_requests: [], plans: [], has_older: true, oldest_turn_ordinal: 51, older_turns: 50,
      },
    } });
  });
  await page.goto('/#/threads/read-excerpt');
  await expect(page.getByText('Offline edits now survive')).toBeVisible();
  await page.getByTestId('threads-thread-menu').click();
  await page.getByRole('menuitem', { name: 'Copy loaded messages' }).click();
  await expect.poll(() => page.evaluate(() => sessionStorage.getItem('copied'))).toMatch(/Earlier turns omitted[\s\S]*Notes typed offline[\s\S]*Offline edits now survive/);
  expect(olderRequests).toBe(0);
});
