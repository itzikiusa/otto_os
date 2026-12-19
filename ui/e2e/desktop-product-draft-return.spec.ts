import { test, expect, type Page } from './productTest';
import { apiCtx, seedWorkspace } from './seed';

let workspace = '';
let here = '';
let there = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  // The switcher includes every workspace seeded by every Playwright worker.
  const key = `${process.pid}-${Date.now()}`;
  here = `Product drafts ${key}`;
  there = `Other drafts ${key}`;
  workspace = await seedWorkspace(ctx, base, here);
  await seedWorkspace(ctx, base, there);
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
  await page.setViewportSize({ width: 820, height: 844 });
});

function mode(page: Page, name: string) {
  return page.getByRole('tablist', { name: 'View' }).getByRole('tab', { name, exact: true });
}

test('Voice keeps the script and voice choice when visiting Designs', async ({ page }) => {
  let provider = 'macos-say';
  await page.route('**/product/tts/providers', r => r.fulfill({ json: [{
    id: provider, name: 'Local', kind: 'macos_say', enabled: true, ready: true,
    default_voice: 'Samantha', supported_formats: ['wav'],
  }] }));
  await page.route('**/product/tts/providers/*/voices', r => r.fulfill({
    json: ['Samantha', 'Daniel'].map(id => ({ id, name: id, locale: 'en' })),
  }));
  await page.goto('/#/design/tts');
  const script = page.getByTestId('tts-script-input');
  const title = page.getByLabel('Clip title');
  const voice = page.getByTestId('tts-voice-select');
  await voice.selectOption('Daniel');
  await title.fill('Local script');
  await page.locator('#tts-speed').press('ArrowRight');
  await script.fill('This is my unfinished narration.');
  await mode(page, 'Designs').click();
  await expect(script).toHaveCount(0);
  await mode(page, 'Voice').click();
  await expect(script).toHaveValue('This is my unfinished narration.');
  await expect(title).toHaveValue('Local script');
  await expect(page.locator('#tts-speed')).toHaveValue('1.05');
  await expect(voice).toHaveValue('Daniel');
  await mode(page, 'Designs').click();
  await expect(script).toHaveCount(0);
  provider = 'another-provider';
  await mode(page, 'Voice').click();
  await expect(script).toHaveValue('This is my unfinished narration.');
  await expect(page.getByTestId('tts-provider-select')).toHaveValue('');
  await expect(page.getByTestId('tts-generate-btn')).toBeDisabled();
});

test('a hidden case draft survives a visit to Stories', async ({ page }) => {
  await page.goto('/#/product/learnings');
  await page.getByRole('button', { name: 'Cases to avoid' }).click();
  await page.getByRole('button', { name: 'Add learning' }).click();
  const title = page.locator('#add-title');
  await title.fill('Keep this case');
  await page.getByRole('button', { name: 'Hide draft' }).click();
  await mode(page, 'Stories').click();
  await expect(page.locator('.learnings-view')).toHaveCount(0);
  await mode(page, 'Learnings').click();
  const resume = page.getByRole('button', { name: 'Resume case' });
  await expect(resume).toBeVisible();
  await resume.click();
  await expect(title).toHaveValue('Keep this case');
  await expect(page.locator('#add-kind')).toHaveValue('avoid');
  const switcher = page.getByRole('button', { name: /switch workspace$/ });
  await switcher.click();
  await expect(page.getByRole('menu', { name: 'Context menu' })).toBeVisible();
  const filter = page.getByRole('textbox', { name: 'Switch workspace…' });
  if (await filter.isVisible()) await filter.fill(there);
  await page.getByRole('menuitemcheckbox', { name: there }).click();
  await expect(switcher).toHaveAccessibleName(new RegExp(`^${there}\\s*,`));
  await expect(page.getByRole('button', { name: 'Add learning' })).toBeVisible();
  await expect(title).toHaveCount(0);
  await switcher.click();
  await expect(page.getByRole('menu', { name: 'Context menu' })).toBeVisible();
  if (await filter.isVisible()) await filter.fill(here);
  await page.getByRole('menuitemcheckbox', { name: here }).click();
  await expect(title).toHaveValue('Keep this case');
});

test('pending learning writes lock the submitted fields, including references and edits', async ({ page }) => {
  await page.goto('/#/product/learnings');
  await page.getByRole('button', { name: 'Add learning' }).click();
  const title = 'Slow write ' + workspace;
  const form = page.locator('.learnings-view .form-card');
  await form.getByLabel('Title').fill(title);
  for (const editing of [false, true]) {
    const target = editing ? page.locator('.edit-form') : form;
    let resume!: () => void;
    const hold = new Promise<void>(resolve => { resume = resolve; });
    const method = editing ? 'PATCH' : 'POST';
    await page.route('**/product/learnings**', async route => {
      if (route.request().method() === method) await hold;
      await route.continue();
    });
    if (editing) {
      await page.getByRole('button', { name: 'Edit ' + title }).click();
      await target.getByLabel('Body').fill('Updated');
    }
    const sent = page.waitForRequest(r => r.method() === method && r.url().includes('/product/learnings'));
    await target.getByRole('button', { name: editing ? 'Save' : 'Add', exact: true }).click();
    await sent;
    try {
      await expect(target.getByLabel('Title')).toBeDisabled();
      await expect(target.getByRole('button', { name: 'Add reference' })).toBeDisabled();
    } finally { resume(); }
    await expect(target).toHaveCount(0);
  }
  await expect(page.getByText('Updated', { exact: true })).toBeVisible();
});
