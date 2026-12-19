import { test, expect, type Page } from '@playwright/test';
import { join } from 'node:path';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

async function shots(page: Page, name: string) {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (!dir) return;
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await page.screenshot({ path: join(dir, 'effort', `${name}-${test.info().project.name}-${colorScheme}.png`), scale: 'css', animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

type Hooks = {
  __mockRuntime: {
    seed: (row: Record<string, unknown>) => string;
    prompts: { effort?: string; model?: string }[];
  };
  fitPicker: (height: number, top: number) => void;
};

// Playwright has no software keyboard. Shrink and pan the visual viewport,
// leaving the layout viewport alone like Safari and Android Chrome.
test('named Codex reasoning choices stay tappable above browser bars and keyboard', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    let h: number | undefined;
    let offset = 0;
    const vv = Object.assign(new EventTarget(), { scale: 1, offsetLeft: 0 });
    Object.defineProperties(vv, { width: { get: () => innerWidth }, height: { get: () => h ?? innerHeight }, offsetTop: { get: () => offset } });
    Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => vv });
    (window as unknown as Hooks).fitPicker = (height, top) => {
      h = height;
      offset = top;
      vv.dispatchEvent(new Event('resize'));
    };
  });
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as Hooks).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    const levels = ['low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];
    window.fetch = (input, init) => {
      const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
      if (path.endsWith('/auth/provider-accounts')) {
        return Promise.resolve(Response.json([{ id: 'work', provider: 'codex', label: 'Work' }]));
      }
      if (path.endsWith('/auth/provider-accounts/work/models')) {
        return Promise.resolve(Response.json([
          { id: 'astra', label: 'Astra', supported_efforts: levels },
          { id: 'sol', label: 'Sol', supported_efforts: levels.slice(0, -1) },
          ...Array.from({ length: 22 }, (_, i) => ({ id: 'other-' + i, label: 'Other ' + i, supported_efforts: [] })),
        ]));
      }
      return mock(input, init);
    };
    (window as unknown as Hooks).__mockRuntime.seed({
      id: 'rt_effort', provider: 'codex', model: 'astra', effort: 'persistent',
      title: 'Work thread', meta: { account_id: 'work' },
      capabilities: { images: true, files: true, efforts: levels, steer: true },
    });
    location.hash = '#/threads/rt_effort';
  });
  const chip = page.getByTestId('runtime-model');
  const account = page.getByTestId('runtime-account');
  await expect(chip).toHaveAccessibleName(/Persistent/);
  await expect(account).toHaveAccessibleName(/Codex account: Work/);
  const composer = page.getByTestId('runtime-composer');
  for (const effort of ['Ultra', 'Persistent']) {
    await composer.fill('/effort ' + effort.toLowerCase());
    await page.getByTestId('runtime-send').tap();
    await expect(composer).toHaveValue('');
    await expect(chip).toHaveAccessibleName(new RegExp(effort));
    await expect(account).toHaveAccessibleName(/Codex account: Work/);
  }
  expect(await page.evaluate(() => (window as unknown as Hooks).__mockRuntime.prompts)).toHaveLength(0);
  await chip.tap();
  const picker = page.getByTestId('model-picker');
  const persistent = picker.getByRole('button', { name: 'Persistent' });
  await expect(persistent).toHaveAttribute('aria-pressed', 'true');
  await expect(picker.getByRole('option', { name: /^Astra/ })).toHaveAttribute('aria-selected', 'true');
  await page.evaluate(() => (window as unknown as Hooks).fitPicker(innerHeight - 68, 0));
  const reachable = () => persistent.evaluate((button) => {
    const rect = button.getBoundingClientRect();
    const vv = window.visualViewport!;
    return rect.top >= vv.offsetTop && rect.bottom <= vv.offsetTop + vv.height
      && !!document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)?.closest('button')?.isSameNode(button);
  });
  await expect.poll(reachable).toBe(true);
  await expectFullyInViewport(page, picker, 'model picker');
  await shots(page, 'picker');
  await picker.getByTestId('model-picker-search').tap();
  await page.evaluate(() => (window as unknown as Hooks).fitPicker(Math.min(innerHeight - 135, 360), 32));
  await persistent.scrollIntoViewIfNeeded();
  await expect.poll(reachable).toBe(true);
  await persistent.tap();
  await page.evaluate(() => (window as unknown as Hooks).fitPicker(innerHeight, 0));
  await picker.getByRole('option', { name: /^Sol/ }).tap();
  await expect(persistent).toHaveCount(0);
  await expect(picker.getByTestId('picker-effort').getByRole('button', { name: 'Default' })).toHaveAttribute('aria-pressed', 'true');
  await page.keyboard.press('Escape');
  await expect(chip).toBeFocused();
  await composer.fill('Use the model default');
  await page.getByTestId('runtime-send').tap();
  await expect.poll(() => page.evaluate(() => {
    const sent = (window as unknown as Hooks).__mockRuntime.prompts.at(-1);
    return [sent?.model, sent?.effort];
  })).toEqual(['sol', '']);
  await expectNoHorizontalOverflow(page);
});

test('account settings and new thread share the chosen profile’s catalog', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_start_account:codex', 'work');
  });
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as Hooks).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
      if (path.endsWith('/auth/provider-accounts')) return Promise.resolve(Response.json([
        { id: 'work', provider: 'codex', label: 'Work' },
        { id: 'home', provider: 'codex', label: 'Personal' },
      ]));
      if (path.endsWith('/work/models')) return Promise.resolve(Response.json([
        { id: 'astra', label: 'Astra', supported_efforts: ['high', 'persistent'] },
      ]));
      if (path.endsWith('/home/models')) return Promise.resolve(Response.json([
        { id: 'sol', label: 'Sol', supported_efforts: ['low', 'high'] },
      ]));
      if (path.endsWith('/work/status')) return Promise.resolve(Response.json({ signed_in: true }));
      return mock(input, init);
    };
    location.hash = '#/settings/agent-accounts';
  });
  await page.getByRole('combobox', { name: 'Provider', exact: true }).selectOption('codex');
  const account = page.getByRole('combobox', { name: 'codex account' });
  await account.selectOption('work');
  await page.getByRole('button', { name: 'Check sign-in' }).tap();
  await expect(page.getByText('Signed in', { exact: true }).first()).toBeVisible();
  await expect(page.getByText('High · Persistent')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await shots(page, 'accounts');
  await account.selectOption('home');
  await expect(page.getByText('Low · High')).toBeVisible();
  await expect(page.getByText('High · Persistent')).toHaveCount(0);

  await page.evaluate(() => { location.hash = '#/threads/new'; });
  for (const id of ['new-thread-attach', 'picker-agent', 'new-thread-send-btn']) {
    const target = page.getByTestId(id);
    await expectFullyInViewport(page, target, id);
    const rect = (await target.boundingBox())!;
    expect(Math.min(rect.width, rect.height), id).toBeGreaterThanOrEqual(36);
  }
  await page.getByTestId('picker-agent').tap();
  const picker = page.getByTestId('model-picker');
  await picker.getByTestId('model-picker-provider-codex').tap();
  await picker.getByRole('option', { name: /^Astra/ }).tap();
  await page.keyboard.press('Escape');
  await expect(picker).toBeHidden();
  const login = page.getByTestId('picker-account');
  await expect(login).toHaveAccessibleName(/Work/);
  await login.tap();
  await page.locator('.ctx-menu [role^="menuitem"]').filter({ hasText: 'Personal' }).tap();
  await expect(login).toHaveAccessibleName(/Personal/);
  await expect(page.getByTestId('picker-agent')).not.toContainText('Astra');
  await page.getByTestId('picker-agent').tap();
  await expect(picker.getByRole('option', { name: /^Sol/ })).toBeVisible();
  await expect(picker.getByRole('option', { name: /^Astra/ })).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});
