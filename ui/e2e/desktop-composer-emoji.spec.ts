import { test, expect, type Page } from '@playwright/test';

// Emoji in Threads (desktop-browser, MOCK mode — ui/src/lib/api/mock-runtime.ts):
//   1. the composer turns `:) ` into 🙂 on the space; Backspace deletes the
//      space, the next one restores `:)`; never inside inline code;
//   2. `:roc` lists shortcodes, Enter inserts the emoji (no send);
//   3. agent replies show `:rocket:` as 🚀 — or as written with the
//      "Show emoji in agent replies" setting off.

type Hooks = {
  seed: (row: Record<string, unknown>) => string;
  say: (sid: string, texts: string[]) => void;
  stream: (sid: string, messageId: string, text: string, streaming: boolean) => void;
};

test.beforeEach(async ({ page }, ti) => {
  test.skip(ti.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.setViewportSize({ width: 1400, height: 900 });
});

async function openThread(page: Page): Promise<void> {
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: Hooks }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.seed({ id: 'rt_emoji', title: 'Emoji thread' });
    location.hash = '#/threads';
  });
  await expect(page.getByTestId('runtime-thread-rt_emoji')).toBeVisible({ timeout: 15_000 });
}

test('emoticons convert on space and Backspace restores them', async ({ page }) => {
  await openThread(page);
  const box = page.getByTestId('runtime-composer');
  await box.click();

  await box.pressSequentially('hi :)');
  await expect(box).toHaveValue('hi :)');
  await box.press(' ');
  await expect(box).toHaveValue('hi 🙂 ');
  await box.press('Backspace');
  await expect(box).toHaveValue('hi 🙂');
  await box.press('Backspace');
  await expect(box).toHaveValue('hi :)');
  await box.pressSequentially(' and <3 ');
  await expect(box).toHaveValue('hi 🙂 and ❤️ ');

  await box.fill('');
  await box.pressSequentially('`x :) ');
  await expect(box).toHaveValue('`x :) ');
  await box.fill('');
  await box.pressSequentially('a:) ');
  await expect(box).toHaveValue('a:) ');
});

test('`:` shortcodes list emoji and Enter inserts one', async ({ page }) => {
  await openThread(page);
  const box = page.getByTestId('runtime-composer');
  await box.click();
  await box.pressSequentially('ship it :rocke');
  const pop = page.getByTestId('emoji-pop');
  await expect(pop).toBeVisible();
  await expect(pop.getByRole('option', { name: /:rocket:/ })).toBeVisible();
  await box.press('Enter');
  await expect(box).toHaveValue('ship it 🚀 ');
  await expect(pop).toHaveCount(0);

  await box.pressSequentially(':smi');
  await expect(pop).toBeVisible();
  await box.press('Escape');
  await expect(pop).toHaveCount(0);
  await expect(box).toHaveValue('ship it 🚀 :smi');
});

test('agent replies render shortcodes, never emoticons', async ({ page }) => {
  await openThread(page);
  await page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.say('rt_emoji', ['Shipped :rocket: `:fire:` :)']));
  const thread = page.getByTestId('runtime-thread-rt_emoji');
  await expect(thread.getByText('Shipped 🚀')).toBeVisible();
  await expect(thread.locator('code', { hasText: ':fire:' })).toBeVisible();
  await expect(thread.getByText('🙂')).toHaveCount(0);
});

test('with "Show emoji in agent replies" off, shortcodes stay as written', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_agent_emoji', '0'));
  await openThread(page);
  await page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.say('rt_emoji', ['Shipped :rocket:']));
  await expect(page.getByTestId('runtime-thread-rt_emoji').getByText('Shipped :rocket:')).toBeVisible();
});

test('streamed mixed-language replies preserve source order through Copy and keep code LTR', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (text: string) => { sessionStorage.setItem('copied', text); } },
    });
  });
  await openThread(page);
  const thread = page.getByTestId('runtime-thread-rt_emoji');
  const stream = async (text: string, streaming: boolean) => page.evaluate(({ text, streaming }) => {
    (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.stream('rt_emoji', 'm1', text, streaming);
  }, { text, streaming });
  await stream('שלום 👩🏽', true);
  await expect(thread.getByText('שלום 👩🏽')).toBeVisible();
  const rtl = 'שלום 👩🏽‍💻 مرحبا 👨‍👩‍👧‍👦 🇦🇪 ❤️';
  const source = rtl + '\n\nEnglish — مرحبا\n\nThe greeting in Arabic is مرحبا.\n\n```js\ncall("שלום");\n```';
  await stream(source, false);
  await expect(thread.getByText(rtl, { exact: true })).toHaveCSS('direction', 'rtl');
  // Otto favors RTL for equal word counts (textDirection.ts) so a leading
  // English identifier does not flip a Hebrew or Arabic paragraph.
  await expect(thread.getByText('English — مرحبا', { exact: true })).toHaveCSS('direction', 'rtl');
  await expect(thread.getByText('The greeting in Arabic is مرحبا.', { exact: true })).toHaveCSS('direction', 'ltr');
  await expect(thread.locator('pre code')).toHaveCSS('direction', 'ltr');
  await thread.locator('.rt-assistant').hover();
  await thread.getByTestId('runtime-copy-reply').click();
  expect(await page.evaluate(() => sessionStorage.getItem('copied'))).toBe(source);
});

test('Appearance shows the emoji setting; its lazy sections still load', async ({ page }) => {
  await page.goto('/#/settings/appearance');
  const toggle = page.getByTestId('agent-emoji-toggle');
  await expect(toggle).toBeVisible({ timeout: 15_000 });
  // The workspace previews put these sections below the fold. Trigger
  // their IntersectionObserver the same way a reader reaches them.
  await page.getByRole('radiogroup', { name: 'When closing a session tab' }).scrollIntoViewIfNeeded();
  await expect(page.getByTestId('db-auto-vertical')).toBeVisible();
  await expect(page.getByTestId('settings-sidebar-list')).toBeVisible();
});

test('the searchable picker replaces a selection and preserves mixed-direction graphemes', async ({ page }) => {
  await openThread(page);
  const box = page.getByTestId('runtime-composer');
  const prefix = 'שלום 🇮🇱 مرحبا 👩🏽‍💻 ❤️ 👨‍👩‍👧‍👦 ';
  const suffix = ' — call(x)';
  await box.fill(prefix + 'here' + suffix);
  await box.evaluate((el, at) => (el as HTMLTextAreaElement).setSelectionRange(at, at + 4), prefix.length);
  await page.getByTestId('runtime-plus').click();
  await page.getByRole('menuitem', { name: 'Insert emoji…' }).click();
  const filter = page.getByPlaceholder('Search emoji');
  await filter.fill('rocket');
  await expect(page.getByRole('menuitem', { name: /🚀/ })).toBeVisible();
  await filter.press('Enter');
  await expect(box).toBeFocused();
  await expect(box).toHaveValue(prefix + '🚀' + suffix);
  expect(await box.evaluate((el) => (el as HTMLTextAreaElement).selectionStart)).toBe(prefix.length + 2);
  await expect(box).toHaveCSS('direction', 'rtl');
});

test('IME confirmation, Shift+Tab and Escape do not insert or send a completion', async ({ page }) => {
  await openThread(page);
  const box = page.getByTestId('runtime-composer');
  const pop = page.getByTestId('emoji-pop');
  await box.focus();
  await box.dispatchEvent('compositionstart');
  await box.fill(':smi');
  await box.dispatchEvent('keydown', { key: 'Enter', isComposing: true });
  await box.dispatchEvent('keydown', { key: 'Enter', isComposing: false });
  await expect(pop).toHaveCount(0);
  await expect(box).toHaveValue(':smi');
  await box.dispatchEvent('compositionend');
  await expect(pop).toBeVisible();
  await box.press('Escape');
  await expect(pop).toHaveCount(0);
  await box.fill('');
  await box.fill(':roc');
  await expect(pop).toBeVisible();
  await box.press('Shift+Tab');
  await expect(box).toHaveValue(':roc');
  await expect(box).not.toBeFocused();
});
