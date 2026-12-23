import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace, seedVaultDir } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';

// The full card of a typed OKF note (closed until asked; these tests start with
// it kept open): the metadata header, expected-sections checklist and
// link/backlink chips with hover previews, then the Live context cards; a plain
// note keeps the bare markdown; the note's ⋯ hides the card and that survives a
// reload.

let workspaceId = '';
let vaultId = 0;

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  vaultId = (await seedVaultDir(ctx, base, workspaceId)).vaultId;
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(
    ({ wsId, vId }) => {
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem(`otto_vault_last:${wsId}`, String(vId));
      localStorage.setItem('otto_rail_expanded', '0');
      if (localStorage.getItem('otto.vault.structuredView') === null) localStorage.setItem('otto.vault.structuredView', 'on');
    },
    { wsId: workspaceId, vId: vaultId },
  );
});

async function openNote(page: import('@playwright/test').Page, folder: string, name: string): Promise<void> {
  const tree = page.locator('.tree');
  await expect(tree.getByText(folder, { exact: true })).toBeVisible({ timeout: 15_000 });
  const leaf = tree.getByText(name, { exact: true });
  if (!(await leaf.isVisible())) await tree.getByText(folder, { exact: true }).click();
  await leaf.click();
}

test('typed note renders structured panels with previews and live context', async ({ page }) => {
  await openPage(page, 'vault');
  await openNote(page, 'services', 'auth-api');

  const panel = page.getByTestId('vault-structured');
  await expect(panel).toBeVisible();
  await expect(panel.locator('.kind')).toHaveText('Service');
  await expect(panel.getByRole('button', { name: '#security' })).toBeVisible();
  await expect(panel.getByText(/expected sections/)).toBeVisible();

  // The resolved link previews the runbook. The unresolved link offers to create a note.
  const outgoing = panel.getByTestId('vault-structured-outgoing');
  const deployChip = outgoing.getByRole('button', { name: 'the deploy runbook' });
  await expect(deployChip).toBeVisible();
  const missing = outgoing.getByRole('button', { name: 'Missing Note' });
  await expect(missing).toHaveAttribute('title', /missing note — click to create/);
  await missing.click();
  const createNote = page.getByRole('dialog', { name: 'Create note' });
  await expect(createNote).toContainText('Missing Note.md');
  await createNote.getByRole('button', { name: 'Cancel', exact: true }).click();
  // Backlinks: Orders API and the deploy runbook link here.
  const backlinks = panel.getByTestId('vault-structured-backlinks');
  await expect(backlinks.getByRole('button', { name: 'Orders API' })).toBeVisible();
  await expect(backlinks.getByRole('button', { name: 'Deploy Runbook' })).toBeVisible();

  // Hover preview: loads the target's description, stays inside the viewport.
  await deployChip.hover();
  const tip = page.getByTestId('vault-link-preview');
  await expect(tip).toContainText('How we ship.');
  await expectFullyInViewport(page, tip);
  await page.mouse.move(0, 0);
  await expect(tip).toHaveCount(0);

  // Inline wikilinks in the body get the same preview.
  await page.locator('.read a.internal-link', { hasText: 'the deploy runbook' }).hover();
  await expect(page.getByTestId('vault-link-preview')).toContainText('How we ship.');
  await expectFullyInViewport(page, tip);

  // Live context resolves to a designed state (no matches in an empty daemon).
  // (It loads once scrolled into view.)
  const live = page.getByTestId('vault-live-context');
  await live.scrollIntoViewIfNeeded();
  await expect(live).toContainText(/Nothing in Otto matches|Open|Couldn’t read/);
  await expectNoHorizontalOverflow(page);

  // Chip navigates.
  await deployChip.click();
  await expect(page.getByTestId('vault-structured').locator('.kind')).toHaveText('Runbook');
});

test('plain notes stay plain; the toggle hides panels and persists', async ({ page }) => {
  await openPage(page, 'vault');
  await openNote(page, 'runbooks', 'data-model'); // type: Reference → not structured
  await expect(page.locator('.read').getByRole('heading', { name: 'Stores' })).toBeVisible();
  await expect(page.getByTestId('vault-structured')).toHaveCount(0);

  await openNote(page, 'services', 'orders-api');
  await expect(page.getByTestId('vault-structured')).toBeVisible();
  await page.getByRole('button', { name: 'More note actions' }).click();
  await page.getByRole('menuitem', { name: 'Hide structured panels' }).click();
  await expect(page.getByTestId('vault-structured')).toHaveCount(0);
  await page.reload();
  await openNote(page, 'services', 'orders-api');
  await expect(page.locator('.read')).toContainText('charging the customer card');
  await expect(page.getByTestId('vault-structured')).toHaveCount(0);
  await page.getByRole('button', { name: 'More note actions' }).click();
  await page.getByRole('menuitem', { name: 'Show structured panels' }).click();
  await expect(page.getByTestId('vault-structured')).toBeVisible();
});

// F3 (perf): the Live context panel caches its cross-module reads per key
// (directories/overviews 60 s, repo status 15 s, whole-panel result 15 s),
// never asks the forge for open PRs unless the user clicks "Count open PRs",
// and re-mounting (note flips, Edit → Read) inside the window costs nothing.
test('live context: flipping typed notes reuses cached reads and never lists PRs', async ({ page }) => {
  const hits = { prs: 0, status: 0, overview: 0, connections: 0, dashboards: 0 };
  page.on('request', (r) => {
    const u = r.url();
    if (/\/repos\/[^/]+\/prs\b/.test(u)) hits.prs++;
    else if (/\/repos\/[^/]+\/status\b/.test(u)) hits.status++;
    else if (u.includes('/k8s/monitor/overview')) hits.overview++;
    else if (/\/workspaces\/[^/]+\/connections\b/.test(u)) hits.connections++;
    else if (u.includes('/db/dashboards')) hits.dashboards++;
  });
  await openPage(page, 'vault');
  const live = page.getByTestId('vault-live-context');
  for (let i = 0; i < 5; i++) {
    await openNote(page, 'services', 'auth-api');
    await live.scrollIntoViewIfNeeded();
    await expect(live).toContainText(/Nothing in Otto matches|Open|Couldn’t read/);
    await openNote(page, 'services', 'orders-api');
    await live.scrollIntoViewIfNeeded();
    await expect(live).toContainText(/Nothing in Otto matches|Open|Couldn’t read/);
  }
  expect(hits.prs, 'open PRs are opt-in').toBe(0);
  expect(hits.status, 'repo status is cached').toBeLessThanOrEqual(3);
  expect(hits.overview, 'k8s overview fetched at most once').toBeLessThanOrEqual(1);
  expect(hits.connections, 'connections fetched at most once').toBeLessThanOrEqual(1);
  expect(hits.dashboards, 'dashboards fetched at most once').toBeLessThanOrEqual(1);
});
