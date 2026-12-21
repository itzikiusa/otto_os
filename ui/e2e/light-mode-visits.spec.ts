import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('temporary module, workspace link and pending Open on Mac survive phone navigation', async ({ page }, info) => {
  test.skip(info.project.name !== 'iphone-portrait', 'phone drawer and narrow layout');
  test.setTimeout(90_000);
  await page.setViewportSize({ width: 360, height: 640 });
  const { ctx, base } = await apiCtx();
  const initial = await seedWorkspace(ctx, base, 'Light origin');
  const second = await seedWorkspace(ctx, base, 'Investigation');
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_phone_light', '1');
  }, second);
  await page.route('**/api/v1/phone/device/me', r => r.fulfill({ json: { device: { id: 'test-phone' } } }));
  await page.route('**/api/v1/phone/identity', r => r.fulfill({ json: { machine_id: 'mac-1', origin: new URL(page.url()).origin } }));
  let release!: () => void;
  const held = new Promise<void>(ready => { release = ready; });
  const sends: { body: Record<string, unknown>; machine?: string }[] = [];
  await page.route('**/api/v1/phone/open-on-mac', async route => {
    const req = route.request();
    const body = req.postDataJSON();
    sends.push({ body, machine: req.headers()['x-otto-expected-machine'] });
    await held;
    await route.fulfill({ json: { ...body, request_id: 'first' } });
  });
  const go = (path: string) => page.evaluate(value => { location.hash = '#/' + value; }, path);
  const selected = () => page.evaluate(() => localStorage.getItem('otto_workspace'));
  const light = () => page.evaluate(() => localStorage.getItem('otto_phone_light'));
  const reconnect = () => page.evaluate(() => {
    window.dispatchEvent(new Event('offline'));
    window.dispatchEvent(new Event('online'));
  });
  const toggle = async () => {
    await page.locator('.bottomnav').getByTestId('bottomnav-menu').click();
    await page.getByTestId('light-toggle').click();
  };
  await page.goto('/#/usage');
  await expect(page.locator('.shell')).toBeVisible();
  await go('ide/editor?file=src%2Fmain.ts&line=42&anchor=hunk-3');
  const open = page.getByRole('button', { name: 'Open on Mac', exact: true });
  await open.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, open, 'Open on Mac');
  await expectNoHorizontalOverflow(page);
  await open.click();
  const dialog = page.getByRole('dialog').filter({ hasText: 'Open on Mac?' });
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(sends).toHaveLength(0);
  await open.click();
  await dialog.getByRole('button', { name: 'Open on Mac' }).click();
  try {
    await expect.poll(() => sends.length).toBe(1);
    expect(sends[0]).toMatchObject({ machine: 'mac-1', body: { workspace_id: second, machine_id: 'mac-1',
      route: 'ide/editor', file_path: 'src/main.ts', line: 42, anchor: 'hunk-3', idempotency_key: expect.any(String) } });
    await reconnect();
    await go('kubernetes/pods/api-1');
    const link = page.getByRole('link', { name: /Full-mode link/ });
    await expect(link).toHaveAttribute('href', '#/kubernetes/pods/api-1?ws=' + second + '&mode=full');
    await page.getByRole('button', { name: /Visit once/ }).click();
    const back = page.getByRole('button', { name: 'Return to light version' });
    await expectFullyInViewport(page, back, 'return to light version');
    await reconnect();
    expect(await light()).toBe('1');
    await back.click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/usage');
    await go('kubernetes/pods/api-1?ws=' + initial + '&mode=full');
    await expect(back).toBeVisible();
    await expect.poll(selected).toBe(initial);
    await back.click();
    await expect.poll(selected).toBe(second);
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/usage');
    await go('kubernetes');
    await expect(link).toBeVisible();
    await toggle();
    await expect.poll(light).toBe('0');
    await toggle();
    await expect.poll(light).toBe('1');
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/threads');
    expect(await selected()).toBe(second);
    expect(sends).toHaveLength(1);
  } finally {
    release();
  }
});
