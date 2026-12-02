import { test, expect } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { apiCtx, seedWorkspace, seedVaultDir } from './seed';
import type { StateArchive } from '../src/lib/api/types';

test('data archives include feature records and Vault files with reviewed additive restore', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  const post = async (path: string, data: unknown) => {
    const response = await ctx.post(`${base}/api/v1${path}`, { data });
    expect(response.ok(), await response.text()).toBeTruthy();
    return response.json();
  };
  try {
    const workflow = await post(`/workspaces/${ws}/workflows`, { name: 'Archive workflow', graph: { nodes: [{ id: 'start', kind: 'manual_trigger', name: 'Start', params: {} }], edges: [] } });
    const task = await post(`/workspaces/${ws}/scheduled-tasks`, { name: 'Archive task', prompt: 'Saved task text', schedule: { cadence: 'interval', every_min: 60 }, destination: { type: 'none' }, enabled: false });
    const connection = await post(`/workspaces/${ws}/connections`, { name: 'Archive database', kind: 'redis', params: { host: 'archive.invalid' }, secret: 'fixture-archive-password-4938' });
    await seedVaultDir(ctx, base, ws);
    await page.goto('/#/settings/backup');
    const card = page.getByRole('region', { name: 'Otto data backup', exact: true });
    const downloadPromise = page.waitForEvent('download');
    await card.getByRole('button', { name: 'Download data archive', exact: true }).click();
    const downloaded = await downloadPromise;
    const path = await downloaded.path();
    expect(path).toBeTruthy();
    const text = readFileSync(path!, 'utf8');
    const archive = JSON.parse(text) as StateArchive;
    // Match the server's encoded size limit; pretty printing can make a valid archive too large to import.
    expect(text).toBe(JSON.stringify(archive));
    expect(archive.archive_format).toBe(2);
    expect(archive.records.workflows?.some(row => row.id === workflow.id)).toBeTruthy();
    expect(archive.records.scheduled_tasks?.some(row => row.id === task.id)).toBeTruthy();
    expect(archive.records.connections?.some(row => row.id === connection.id)).toBeTruthy();
    expect(text).not.toContain('fixture-archive-password-4938');
    expect(archive.files.some(file => file.path.endsWith('auth-api.md'))).toBeTruthy();
    await card.locator('input[type=file]').setInputFiles(path!);
    await card.getByLabel('When an item already exists').selectOption('abort');
    await card.getByRole('button', { name: 'Preview restore', exact: true }).click();
    await expect(card.getByText('This archive cannot be restored with the selected policy.', { exact: false })).toBeVisible({ timeout: 30_000 });
    await expect(card.getByRole('button', { name: 'Restore new items', exact: true })).toBeDisabled();
    await card.getByLabel('When an item already exists').selectOption('skip_existing');
    // Parallel Playwright workers share the throwaway daemon, so another spec can
    // legitimately mutate state between preview and apply and trigger the
    // optimistic-concurrency guard ("Restore target changed after preview;
    // preview again"). Follow the UI's own "Preview it again to retry" path.
    const reviewed = card.getByLabel('I reviewed the contents, conflicts, and reconnect requirements.');
    const restored = card.getByText(/^Restored \d+ records and \d+ files/);
    const conflict = card.getByText('Restore target changed after preview', { exact: false });
    for (let attempt = 0; attempt < 5; attempt++) {
      await card.getByRole('button', { name: 'Preview restore', exact: true }).click();
      await expect(reviewed).toBeEnabled({ timeout: 30_000 });
      await reviewed.check();
      await card.getByRole('button', { name: 'Restore new items', exact: true }).click();
      // Full-daemon archive restore fsyncs every staged file on disk; under
      // parallel E2E load on CI runners this can take >10s even when files skip.
      const outcome = await Promise.race([
        restored.waitFor({ state: 'visible', timeout: 45_000 }).then(() => 'restored' as const),
        conflict.waitFor({ state: 'visible', timeout: 45_000 }).then(() => 'conflict' as const),
      ]);
      if (outcome === 'restored') break;
    }
    await expect(restored).toBeVisible({ timeout: 5_000 });
    expect((await ctx.get(`${base}/api/v1/workflows/${workflow.id}`)).ok()).toBeTruthy();
    const connections = await (await ctx.get(`${base}/api/v1/workspaces/${ws}/connections`)).json();
    expect(connections.find((row: { id: string }) => row.id === connection.id).secret_ref).toBe(connection.secret_ref);
    // Archive contents must be checked again after tampering; no restore button should remain enabled.
    archive.files[0].content_base64 = Buffer.from('tampered').toString('base64');
    // A file, not a buffer: on a daemon holding much data the archive passes Playwright's 50 MB buffer cap.
    const tampered = info.outputPath('tampered.json');
    writeFileSync(tampered, JSON.stringify(archive));
    await card.locator('input[type=file]').setInputFiles(tampered);
    await card.getByRole('button', { name: 'Preview restore', exact: true }).click();
    const error = 'Archive asset hash/size validation failed';
    await expect(card.getByText(error, { exact: false })).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId('announcer-assertive')).toContainText(error);
    await expect(card.getByRole('button', { name: 'Restore new items', exact: true })).toHaveCount(0);
  } finally { await ctx.dispose(); }
});
