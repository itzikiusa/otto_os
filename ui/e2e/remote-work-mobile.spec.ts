import { expect, test } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { computer, remoteRun, shot, standIn } from './remote-work-fixture';

// A paired phone follows runs on other Macs and may cancel them; it adds no
// computer, starts nothing, and turns nothing on.
test.use({ serviceWorkers: 'block' });

test('a phone follows and cancels a run, and has no way to start or approve anything', async ({ page }, info) => {
  const long = 'cargo test --workspace --all-features -- --include-ignored a_test_with_a_very_long_name_that_goes_on_and_on';
  const w = await standIn(page, {
    phone: true,
    computers: [computer({ name: 'The Mac Studio in the office on the second floor' })],
    runs: [remoteRun({ id: 'open', state: 'running', exit_code: null, finished_at: null, command: long })],
    outputs: { open: Array.from({ length: 200 }, (_, i) => `test number ${i} ... ok`).join('\n') },
  });
  w.host = { ...w.host, enabled: true, can_manage: false, addresses: ['https://macbook.local:7701'],
    pending: [{ id: 'q1', name: 'Laptop', peer_ip: '192.168.1.7', code: '042917', expires_at: new Date(Date.now() + 200_000).toISOString() }],
    clients: [{ id: 'k1', name: 'Mini', created_at: new Date().toISOString(), last_seen_at: new Date().toISOString(), last_ip: null, can_work: true, can_control: false }] };
  await page.goto('/#/settings/remote-computers');
  await expect(page.getByTestId('remote-computers-list').getByRole('listitem')).toBeVisible({ timeout: 20_000 });
  for (const name of [/Add computer/, /Run a command/, /approve/i, /^Refuse$/, /^Remove/]) await expect(page.getByRole('button', { name })).toHaveCount(0);
  await expect(page.getByTestId('remote-ask')).toContainText('at this Mac');
  await expect(page.getByRole('switch', { name: 'Let this Mac run work' })).toBeDisabled();
  // The sizes can be read there, and nothing can be deleted.
  const disk = page.getByTestId('remote-disk');
  await disk.getByRole('button', { name: 'Show', exact: true }).click();
  await expect(disk.getByRole('listitem')).toHaveCount(3);
  await expect(disk.getByRole('button', { name: /Delete/ })).toHaveCount(0);
  await shot(page, `${info.project.name}-disk`);
  await expectNoHorizontalOverflow(page);
  await page.getByTestId('remote-runs').scrollIntoViewIfNeeded();
  await shot(page, `${info.project.name}-settings`);
  await page.getByTestId('remote-ask').scrollIntoViewIfNeeded();
  await shot(page, `${info.project.name}-worker`);

  await page.getByRole('list', { name: 'Runs on other Macs' }).getByRole('button').click();
  const view = page.getByRole('dialog', { name: /^shop on/ });
  await expect(view.getByTestId('run-output')).toContainText('test number 199');
  await expectFullyInViewport(page, view);
  await expectNoHorizontalOverflow(page);
  await shot(page, `${info.project.name}-run`);
  await view.getByRole('button', { name: 'Cancel run…' }).click();
  await page.getByRole('dialog', { name: 'Cancel this run?' }).getByRole('button', { name: 'Cancel run' }).click();
  await expect(view.getByTestId('run-state')).toContainText('Canceling');
  expect(w.calls).toEqual([{ method: 'POST', path: '/remote-work/runs/open/cancel', body: { give_up: false } }]);
});

test('the forms fit a phone-sized window', async ({ page }, info) => {
  await standIn(page, { computers: [computer()] });
  await page.goto('/#/settings/remote-computers');
  await page.getByRole('button', { name: 'Run a command…' }).click({ timeout: 20_000 });
  const form = page.getByRole('dialog', { name: 'Run on another Mac' });
  await form.getByLabel('Project folder').fill('/work/shop');
  await expect(form.getByTestId('remote-preview')).toContainText('1,204 files');
  await expectFullyInViewport(page, form);
  await expect(form.getByRole('button', { name: 'Run on Studio' })).toBeInViewport();
  await expectNoHorizontalOverflow(page);
  await shot(page, `${info.project.name}-form`);
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Add computer…' }).click();
  const add = page.getByRole('dialog', { name: 'Add a computer that runs work' });
  await add.getByRole('textbox').first().fill('https://studio.local:7701');
  await add.getByRole('textbox').first().press('Enter');
  await expect(add).toContainText('042 917');
  await expectFullyInViewport(page, add);
  for (const name of ['They differ', 'The codes match']) await expect(add.getByRole('button', { name })).toBeInViewport({ ratio: 1 });
  await expectNoHorizontalOverflow(page);
  await shot(page, `${info.project.name}-code`);
  await page.goto('/#/settings/phone-access');
  await page.getByTestId('phone-tunnel').getByRole('button', { name: 'Set up…' }).click({ timeout: 20_000 });
  await expectFullyInViewport(page, page.getByRole('dialog', { name: 'Set up a Cloudflare tunnel' }));
  await expectNoHorizontalOverflow(page);
  await shot(page, `${info.project.name}-tunnel`);
});
