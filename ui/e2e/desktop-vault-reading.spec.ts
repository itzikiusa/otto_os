import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace, seedVaultDir } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';

// The Vault as a reading page: Notes | Graph | Docs agent and one find field in
// the header; a note with one facts line under its title, the notes that link
// to it at its end and its outline in the margin; Details closed until asked.
// Against the isolated daemon and a real on-disk bundle.

let workspaceId = '';
let vaultId = 0;

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  // Enough notes that link to auth-api for "Show N more" and the filter.
  const seeded = await seedVaultDir(ctx, base, workspaceId, { notes: 12 });
  vaultId = seeded.vaultId;
  // A note that says everything the facts line can hold, and more tags than fit.
  writeFileSync(
    join(seeded.dir, 'services', 'billing-api.md'),
    '---\ntype: Service\ntitle: Billing API\nstatus: active\nowner: Payments\ntags: [billing, invoices, ledger, refunds, settlement, reconciliation]\ntimestamp: 2026-07-10T10:00:00Z\n---\n\n# Overview\n\nSends invoices.\n',
  );
  expect((await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/vault/vaults/${vaultId}/rescan`, { data: {} })).ok()).toBeTruthy();
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(
    ({ wsId, vId }) => {
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem(`otto_vault_last:${wsId}`, String(vId));
      localStorage.setItem('otto_rail_expanded', '0');
    },
    { wsId: workspaceId, vId: vaultId },
  );
  await page.setViewportSize({ width: 1440, height: 900 });
});

async function openNote(page: Page, folder: string, name: string): Promise<void> {
  const tree = page.locator('.tree');
  // A phone comes back to the note that was open: its list is one Back away.
  await expect(tree.or(page.getByTestId('phone-back')).filter({ visible: true }).first()).toBeVisible({ timeout: 15_000 });
  if (await page.getByTestId('phone-back').isVisible()) await page.getByTestId('phone-back').click();
  await expect(tree.getByText(folder, { exact: true })).toBeVisible({ timeout: 15_000 });
  const leaf = tree.getByText(name, { exact: true });
  if (!(await leaf.isVisible())) await tree.getByText(folder, { exact: true }).click();
  await leaf.click();
}

for (const scheme of ['light', 'dark'] as const) {
  test(`a note reads as a page: facts, outline, links and backlinks, Details closed (${scheme})`, async ({ page }, info) => {
    await page.addInitScript((s) => localStorage.setItem('otto_scheme', s), scheme);
    await openPage(page, 'vault');
    await openNote(page, 'services', 'auth-api');

    // One dim line instead of the card.
    const facts = page.getByTestId('vault-note-facts');
    await expect(facts).toContainText('Service');
    await expect(facts).toContainText('Unverified');
    await expect(facts).toContainText('Updated Jul 10');
    await expect(facts.getByRole('button', { name: '#security', exact: true })).toBeVisible();
    await expect(page.getByTestId('vault-structured')).toHaveCount(0);
    await expect(page.getByTestId('vault-details')).toHaveCount(0);

    // The note's own title, once, though its text starts with "Overview".
    await expect(page.locator('.read h1', { hasText: 'Auth API' })).toHaveCount(1);
    await expect(page.locator('.read h1').first()).toHaveText(/^\s*Auth API\s*$/);

    // The margin: the headings, and where the note leads.
    const margin = page.getByTestId('vault-note-margin');
    await expect(margin.getByRole('region', { name: 'On this page' }).getByRole('button')).toHaveText([/Overview/, /Claims/]);
    await expect(margin.getByRole('region', { name: 'Links to' })).toContainText('Missing Note');
    await expect(margin.getByRole('button', { name: 'Refine with Otto', exact: true })).toBeVisible();

    // The end of the note: who links here, with the sentence that does.
    const linked = page.getByTestId('vault-note-backlinks');
    await linked.scrollIntoViewIfNeeded();
    await expect(linked).toContainText(/Linked from \d+ notes/);
    await expect(linked.getByRole('button', { name: 'Orders API' })).toBeVisible();
    await expect(linked).toContainText('before charging the customer card');
    // The notes this one links to lead the list.
    await expect(linked.locator('.from-title')).toHaveText([/Orders API/, /Deploy Runbook/, /Note 0/]);
    await expect(linked.getByRole('searchbox', { name: 'Filter the notes that link here' })).toBeVisible();
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: info.outputPath(`vault-reading-${scheme}.png`) });

    // The kind opens the full card for this note, and closes it again.
    await facts.getByRole('button', { name: 'Service', exact: true }).click();
    await expect(page.getByTestId('vault-structured')).toBeVisible();
    await facts.getByRole('button', { name: 'Service', exact: true }).click();
    await expect(page.getByTestId('vault-structured')).toHaveCount(0);

    await linked.getByRole('button', { name: 'Orders API' }).click();
    await expect(page.locator('.read')).toContainText('charging the customer card');
  });
}

test('the facts stay on one line: the least important leave it and stay in the full card', async ({ page }, info) => {
  await openPage(page, 'vault');
  await openNote(page, 'services', 'billing-api');
  const facts = page.getByTestId('vault-note-facts');
  const lineHeight = async () => (await facts.boundingBox())!.height;
  const updated = facts.getByText(/^Updated /);
  await expect(facts.getByText('Active', { exact: true })).toBeVisible();
  await expect(facts.getByText('Owned by Payments', { exact: true })).toBeVisible();
  // Six tags are too many; the last one goes first.
  await expect(facts.getByText('#reconciliation', { exact: true })).toBeHidden();
  expect(await lineHeight()).toBeLessThan(30);

  // A phone has two lines: the kind with the tags that fit, then the facts.
  await page.setViewportSize({ width: 390, height: 844 });
  await openPage(page, 'vault');
  await openNote(page, 'services', 'billing-api');
  await expect(facts.getByRole('button', { name: 'Service', exact: true })).toBeVisible();
  await expect(facts.getByText('Active', { exact: true })).toBeVisible();
  await expect(facts.getByText('Owned by Payments', { exact: true })).toBeVisible();
  await expect(facts.getByText('#billing', { exact: true })).toBeVisible();
  await expect(facts.getByText('#reconciliation', { exact: true })).toBeHidden();
  await expect(updated).toBeHidden();
  expect(await lineHeight()).toBeLessThan(45);
  // The lines keep the text's own gap; the targets are 44px and lie over the
  // space above the first line and below the second.
  const kind = facts.getByRole('button', { name: 'Service', exact: true });
  const tag = facts.getByRole('button', { name: '#billing', exact: true });
  const missing = facts.getByRole('button', { name: /sections? missing$/ });
  for (const target of [kind, tag, missing]) expect((await target.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  const hits = (target: Locator, edge: 'top' | 'bottom') => target.evaluate((el, e) => {
    const r = el.getBoundingClientRect();
    return [r.top + 2, r.bottom - 2].map((y) => document.elementFromPoint(r.left + r.width / 2, y) === el)[e === 'top' ? 0 : 1];
  }, edge);
  for (const target of [kind, tag, missing]) expect([await hits(target, 'top'), await hits(target, 'bottom')]).toEqual([true, true]);
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('vault-reading-phone.png') });

  // What left the line is in the card.
  await facts.getByRole('button', { name: 'Service', exact: true }).click();
  const card = page.getByTestId('vault-structured');
  await expect(card).toContainText('Payments');
  await expect(card).toContainText('Unverified');
  await expect(card).toContainText('Jul 10');
  await expect(card.getByRole('button', { name: '#reconciliation', exact: true })).toBeVisible();

  // Room again: the facts come back.
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(facts.getByRole('button', { name: /sections? missing$/ })).toBeVisible();
  expect(await lineHeight()).toBeLessThan(30);
});

test('the find field finds titles and text, and keeps results as a list', async ({ page }) => {
  await openPage(page, 'vault');
  await openNote(page, 'services', 'auth-api');
  await page.getByTestId('page-header').getByRole('button', { name: 'Find a note or search text' }).click();
  const dialog = page.getByRole('dialog', { name: 'Find a note or search text' });
  const field = dialog.getByRole('combobox', { name: 'Find a note or search text' });
  await expect(field).toBeFocused();

  // A word of the title finds the note; words of its text find it too.
  await field.fill('orders');
  await expect(dialog.getByRole('option', { name: /Orders API/ }).first()).toBeVisible();
  await field.fill('charging');
  const hit = dialog.locator('.text-hit', { hasText: 'Orders API' });
  await expect(hit.locator('mark')).toHaveText('charging');
  await expectFullyInViewport(page, dialog);

  // Kept as a list, the results stay beside the notes, with their own view tab.
  await dialog.getByRole('button', { name: 'Keep as a list', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  const views = page.getByTestId('vault-left-modes');
  await expect(views.getByRole('tab', { name: 'Search', exact: true })).toHaveAttribute('aria-selected', 'true');
  await page.locator('.hit', { hasText: 'Orders API' }).first().click();
  await expect(page.locator('.read')).toContainText('charging the customer card');

  // The last search is offered again.
  await page.getByTestId('page-header').getByRole('button', { name: 'Find a note or search text' }).click();
  await dialog.getByRole('group', { name: 'Recent searches' }).getByRole('button', { name: 'charging' }).click();
  await expect(field).toHaveValue('charging');
  await dialog.locator('.text-hit', { hasText: 'Orders API' }).click();
  await expect(dialog).toHaveCount(0);
});

test('the header switches pages, the note row switches Read, Edit and Split, and Details is remembered', async ({ page }) => {
  await openPage(page, 'vault');
  await openNote(page, 'services', 'auth-api');
  const pages = page.getByTestId('vault-pages');
  await expect(pages.getByRole('tab', { name: 'Notes', exact: true })).toHaveAttribute('aria-selected', 'true');
  await pages.getByRole('tab', { name: 'Graph', exact: true }).click();
  await expect(page.locator('.read')).toHaveCount(0);
  await pages.getByRole('tab', { name: 'Docs agent', exact: true }).click();
  await expect(pages.getByRole('tab', { name: 'Docs agent', exact: true })).toHaveAttribute('aria-selected', 'true');
  await pages.getByRole('tab', { name: 'Notes', exact: true }).click();
  await expect(page.locator('.read')).toContainText('Tokens live 15 minutes.');

  const mode = page.getByTestId('vault-view-mode');
  await expect(mode.getByRole('button', { name: 'Read', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await mode.getByRole('button', { name: 'Split', exact: true }).click();
  await expect(page.locator('.cm-content')).toBeVisible();
  await expect(page.locator('.read')).toContainText('Tokens live 15 minutes.');
  await mode.getByRole('button', { name: 'Edit', exact: true }).click();
  await expect(page.locator('.read')).toHaveCount(0);
  await mode.getByRole('button', { name: 'Read', exact: true }).click();
  await expect(page.locator('.cm-content')).toBeHidden();

  await page.getByRole('button', { name: 'More note actions' }).click();
  await page.getByRole('menuitemcheckbox', { name: /^Note details/ }).click();
  await expect(page.getByTestId('vault-details')).toBeVisible();
  await page.reload();
  await expect(page.getByTestId('vault-details')).toBeVisible({ timeout: 15_000 });
});

test('on a phone the list is the page, and an open note has the screen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPage(page, 'vault');
  await openNote(page, 'services', 'auth-api');
  await expect(page.getByTestId('vault-note-facts')).toBeVisible();
  await expect(page.getByTestId('vault-pages')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
  await page.getByTestId('phone-back').click();
  await expect(page.getByTestId('vault-pages')).toBeVisible();
  await expect(page.locator('.tree')).toBeVisible();
  await expectNoHorizontalOverflow(page);
});
