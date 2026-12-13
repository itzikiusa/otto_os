import { test, expect } from '@playwright/test';
import { checkToolbars, recordTask } from './interaction-evidence';
import { expectNoHorizontalOverflow } from './helpers';

// Emulation is repeatable coverage, separate from device sign-off. Drive
// the real app with mock provider data. Only the visual viewport and the
// installed-app media query are synthetic.
const modes = [
  { name: 'browser bars', project: 'iphone-portrait', width: 390, height: 844, keyboard: 353 },
  { name: 'standalone', project: 'iphone-portrait', width: 390, height: 844, keyboard: 336 },
  { name: 'split view', project: 'ipad-portrait', width: 560, height: 1024, keyboard: 410 },
  { name: 'hardware keyboard', project: 'ipad-portrait', width: 834, height: 1194, keyboard: 0 },
  { name: 'Android bars', project: 'android-phone', width: 412, height: 856, keyboard: 342 },
];

type Harness = {
  fit: (height?: number) => void;
  __mockRuntime: {
    seed: (row: object) => string;
    approval: (id: string, cmd: string) => void;
    prompts: unknown[];
  };
};

for (const mode of modes) test('composer, choices and approval with ' + mode.name, async ({ page }, info) => {
  test.skip(info.project.name !== mode.project, mode.project);
  const { width, height, keyboard } = mode;
  const standalone = mode.name === 'standalone';
  await page.setViewportSize({ width, height });
  await page.addInitScript(standalone => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    if (standalone) {
      const match = window.matchMedia.bind(window);
      window.matchMedia = q => match(q === '(display-mode: standalone)' ? 'all' : q);
      Object.defineProperty(navigator, 'standalone', { get: () => true });
    }
    let visible: number | undefined;
    const viewport = Object.assign(new EventTarget(), { scale: 1, offsetLeft: 0, offsetTop: 0 });
    Object.defineProperties(viewport, { width: { get: () => innerWidth }, height: { get: () => visible ?? innerHeight } });
    Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => viewport });
    (window as unknown as Harness).fit = h => {
      visible = h;
      viewport.dispatchEvent(new Event('resize'));
    };
  }, standalone);
  await page.goto('/');
  await page.waitForFunction(() => '__mockRuntime' in window);
  await page.evaluate(() => {
    const fetch = window.fetch.bind(window);
    const levels = ['low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];
    window.fetch = (input, init) => {
      const path = String(input);
      if (path.endsWith('/auth/provider-accounts')) return Promise.resolve(Response.json([{ id: 'work', provider: 'codex', label: 'Work' }]));
      if (path.endsWith('/auth/provider-accounts/work/models')) return Promise.resolve(Response.json([
        { id: 'model', label: 'Work model', supported_efforts: levels },
      ]));
      return fetch(input, init);
    };
    (window as unknown as Harness).__mockRuntime.seed({
      id: 'rt_signoff', provider: 'codex', title: 'Reachability', model: 'model', effort: 'high', meta: { account_id: 'work' },
      capabilities: { images: true, files: true, efforts: levels, steer: true },
    });
    location.hash = '#/threads/rt_signoff';
  });
  const fit = async (visible?: number) => {
    await page.evaluate(h => (window as unknown as Harness).fit(h), visible);
    await expect(page.locator('html')).toHaveCSS('--app-h', (visible ?? page.viewportSize()!.height) + 'px');
  };
  const composer = page.getByTestId('runtime-composer');
  await expect(composer).toBeVisible({ timeout: 20_000 });
  const chip = page.getByTestId('runtime-model');
  await expect(chip).toHaveAccessibleName(/High.*Work/);
  const send = page.getByTestId('runtime-send');
  const draft = 'Save this draft through rotation';
  await composer.fill(draft);
  const step = (name: string, action = send) => recordTask(page, mode.name + ' ' + name, { completed: true }, action);
  await step('before keyboard');
  if (mode.name.includes('bars')) {
    await fit(height - 68);
    await step('expanded bars');
  }
  await fit(height - keyboard);
  await step('focused');
  await expect(page.locator('html')).toHaveCSS('--kb-h', keyboard + 'px');
  await fit();
  await page.setViewportSize({ width: height, height: width });
  await fit();
  await expect(composer).toHaveValue(draft);
  await step('rotated');
  await page.setViewportSize({ width, height });
  await fit();
  await chip.tap();
  const picker = page.getByTestId('model-picker');
  await picker.getByTestId('model-picker-search').tap();
  await fit(height - keyboard);
  const choices = picker.getByTestId('picker-effort').getByRole('button');
  await expect(choices).toHaveCount(8);
  for (const button of await choices.all()) {
    await button.scrollIntoViewIfNeeded();
    await step('effort ' + (await button.innerText()), button);
  }
  await picker.getByRole('button', { name: 'Persistent' }).tap();
  await fit();
  await page.keyboard.press('Escape');
  await expect(chip).toHaveAccessibleName(/Persistent/);
  await expect(composer).toHaveValue(draft);
  await composer.focus();
  await fit(height - keyboard);
  await step('reach Send after rotation');
  await send.tap();
  await expect(composer).toHaveValue('');
  await expect.poll(() => page.evaluate(() => (window as unknown as Harness).__mockRuntime.prompts.length)).toBe(1);
  await recordTask(page, mode.name + ' fixture received one prompt', { completed: true });
  await fit();
  await page.evaluate(() => (window as unknown as Harness).__mockRuntime.approval('rt_signoff', 'npm run test'));
  const approval = page.getByTestId('runtime-attention');
  await expect(approval.getByTestId('runtime-dock-accept')).toBeVisible();
  await composer.focus();
  await fit(height - keyboard);
  await step('approval decisions', approval.locator('button[data-testid^=runtime-dock-]'));
  await expectNoHorizontalOverflow(page);
});

test('page toolbar actions receive taps across modules', async ({ page }, info) => {
  test.skip(!['iphone-se', 'iphone-portrait', 'android-phone', 'ipad-portrait'].includes(info.project.name), 'touch layouts');
  await checkToolbars(page);
});
