import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { basename, join } from 'node:path';
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { apiCtx, tempDir } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { editing, prepare } from './agent-edit-fixture';

async function shots(page: Page, width: number) {
  await page.setViewportSize({ width, height: 850 });
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await expect(modal).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await expect.poll(() => modal.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  if (!process.env.OTTO_E2E_SHOTS) return;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/checkpoint-${width}-${scheme}.png`, animations: 'disabled' });
  }
}

test('checkpoint restores only approved lines and preserves later work and other agents', async ({ page }, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'Desktop only');
  const { ctx, base } = await apiCtx();
  const api = base + '/api/v1';
  const dir = realpathSync(tempDir('otto-checkpoints-'));
  execFileSync('git', ['-C', dir, 'init', '-q', '-b', 'main']);
  mkdirSync(join(dir, 'src'));
  const path = join(dir, 'src/version.ts');
  const other = join(dir, 'src/build.ts');
  const original = 'title\nbefore\nconst label = 2\nafter\nlater user edit\nbefore\nconst label = 9\nafter\n';
  writeFileSync(path, original);
  writeFileSync(other, 'const label = 3\n');
  const read = () => readFileSync(path, 'utf8');
  const ws = await ctx.post(api + '/workspaces', { data: { name: 'Approved changes', root_path: dir } });
  expect(ws.ok(), await ws.text()).toBeTruthy();
  const workspace = (await ws.json()).id;
  const repo = await ctx.post(`${api}/workspaces/${workspace}/repos`, { data: { path: dir, name: basename(dir) } });
  expect(repo.ok(), await repo.text()).toBeTruthy();
  const first = await editing(ctx, api, workspace, dir, 'Release notes', 'const label = 2', { checkpoint: true });
  const second = await editing(ctx, api, workspace, dir, 'Build check', 'const label = 3', { file: 'src/build.ts' });
  const third = await editing(ctx, api, workspace, dir, 'Same file', 'const label = 9', { line: 6 });
  await prepare(workspace, page, [first, second, third]);
  await page.setViewportSize({ width: 1440, height: 850 });
  await page.goto('/#/agents/' + first);
  await expect(page.getByText('Finished Release notes', { exact: true })).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('agents-row-' + second).click({ modifiers: ['ControlOrMeta'] });
  await expect(page.getByText('Finished Build check', { exact: true })).toBeVisible();
  await page.getByTestId('agents-row-' + third).click({ modifiers: ['ControlOrMeta'] });
  await expect(page.getByText('Finished Same file', { exact: true })).toBeVisible();
  const writes: string[] = [];
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (['POST', 'PUT', 'PATCH', 'DELETE'].includes(req.method()) && /\/(?:git|workflow-runs|workflows|jira|channels|ide|messages|input|prompt|worktrees)(?:\/|$)/.test(path)) {
      writes.push(req.method() + ' ' + path);
    }
  });
  // Only the external workflow reference is synthetic. All file reads,
  // backups, saves and conflicts use the isolated daemon and repository.
  const cursors: (string | null)[] = [];
  let reset = true;
  await page.route('**/workflow-runs/test-run/checkpoints*', route => {
    const cursor = new URL(route.request().url()).searchParams.get('cursor');
    cursors.push(cursor);
    return route.fulfill({ json: {
      items: cursor === 'later/step+1' ? [{ thread_id: first, node_id: 'package', iteration: 2 }] :
        [{ thread_id: second, node_id: 'unrelated', iteration: 1 }],
      generation: cursor && reset ? 2 : 1, checkpoint_rev: 1, next_cursor: cursor ? null : 'later/step+1',
    } });
  });
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await modal.getByRole('button', { name: 'File checkpoints…' }).click();
  const select = modal.getByRole('combobox', { name: 'Recorded edit' });
  await expect(select.locator('option')).toHaveCount(3);
  const value = await select.locator('option').filter({ hasText: 'Release notes' }).getAttribute('value');
  await select.selectOption(value!);
  const changes = modal.getByRole('combobox', { name: 'Change' });
  await expect(changes.locator('option')).toHaveCount(2);
  // A reset between pages must not associate a different run generation
  // with this local edit, or prevent independently previewing the file.
  await modal.getByRole('button', { name: 'Preview restore' }).click();
  await expect(modal.getByText('Current lines 2–4')).toBeVisible();
  expect(cursors.splice(0)).toEqual([null, 'later/step+1']);
  await expect(modal).not.toContainText('Related workflow step');
  reset = false;
  await changes.selectOption('1');
  await expect(modal).toContainText('Another edit was recorded that may overlap');
  await expect(modal.getByRole('button', { name: 'Preview restore' })).toHaveCount(0);
  await changes.selectOption('0');
  await modal.getByRole('button', { name: 'Preview restore' }).click();
  await expect(modal.getByText('Current lines 2–4')).toBeVisible();
  await expect(modal.locator('pre').last()).toHaveText('before\nconst label = 1\nafter');
  await expect(modal).toContainText('Related workflow step · test-run · package · iteration 2');
  await expect(modal).not.toContainText('unrelated');
  expect(cursors).toEqual([null, 'later/step+1']);
  await shots(page, 1440);
  await shots(page, 390);
  await page.setViewportSize({ width: 1440, height: 850 });
  const restore = modal.getByRole('button', { name: 'Restore selected edit…' });
  await restore.click();
  const confirm = page.getByRole('dialog', { name: 'Restore selected edit?' });
  await expect(confirm).toBeVisible();
  await expect.poll(() => confirm.evaluate(el => el.contains(document.activeElement))).toBeTruthy();
  await confirm.getByRole('button', { name: 'Cancel' }).click({ timeout: 3000 });
  expect(read()).toBe(original);
  expect(writes).toEqual([]);
  await restore.click();
  let later = original + 'just written\n';
  writeFileSync(path, later);
  await confirm.getByRole('button', { name: 'Restore lines' }).click();
  await expect(modal).toContainText('file changed after preview');
  expect(read()).toBe(later);
  expect(writes).toEqual([]);
  const retry = modal.getByRole('button', { name: 'Retry' });
  await page.evaluate(p => localStorage.setItem('otto.ide.undoDraft:' + p, JSON.stringify({ savedContent: 'file', draftContent: 'pending' })), path);
  await retry.click();
  await expect(modal).toContainText('unsaved IDE changes');
  await page.evaluate(p => localStorage.removeItem('otto.ide.undoDraft:' + p), path);
  await retry.click();
  await expect(restore).toBeVisible();
  // A history response with an unrelated hash cannot count as a recovery
  // copy. There must be no attempt to replace the file after such a reply.
  await page.route('**/ide/history/snapshot', route => route.fulfill({
    json: { entry: { id: 'other-revision', path, sha256: '0'.repeat(64) } },
  }), { times: 1 });
  await restore.click();
  await confirm.getByRole('button', { name: 'Restore lines' }).click();
  await expect(modal).toContainText('verify the Local History copy');
  expect(read()).toBe(later);
  expect(writes.splice(0)).toEqual(['POST /api/v1/ide/history/snapshot']);
  await retry.click();
  await expect(restore).toBeVisible();
  // Change the file after the confirmation recheck and backup, at the
  // real conditional PUT. The daemon must reject the stale hash.
  const collision = later + 'other editor\n';
  await page.route('**/api/v1/ide/fs/file', route => {
    const req = route.request();
    expect(req.method()).toBe('PUT');
    expect(req.postDataJSON().expected_sha256).toBe(createHash('sha256').update(later).digest('hex'));
    writeFileSync(path, collision);
    return route.continue();
  }, { times: 1 });
  await restore.click();
  const conflict = page.waitForResponse(r => r.request().method() === 'PUT' && r.url().endsWith('/ide/fs/file'));
  await confirm.getByRole('button', { name: 'Restore lines' }).click();
  expect((await conflict).status()).toBe(409);
  await expect(modal).toContainText('file changed after preview');
  expect(read()).toBe(collision);
  expect(writes.splice(0)).toEqual(['POST /api/v1/ide/history/snapshot', 'PUT /api/v1/ide/fs/file']);
  later = collision;
  await retry.click();
  await restore.click();
  await confirm.getByRole('button', { name: 'Restore lines' }).click();
  await expect(modal.getByText('Restored lines 2–4')).toBeVisible();
  expect(read()).toBe(later.replace('label = 2', 'label = 1'));
  expect(readFileSync(other, 'utf8')).toBe('const label = 3\n');
  expect(writes).toEqual(['POST /api/v1/ide/history/snapshot', 'PUT /api/v1/ide/fs/file', 'POST /api/v1/ide/history/snapshot']);
  const result = await ctx.get(api + '/ide/history/list?' + new URLSearchParams({ root: dir, path }));
  const entries = (await result.json()).entries as { id: string; label: string; sha256: string }[];
  for (const [stage, content] of [['Before', later], ['After', read()]]) {
    const ref = entries.find(e => e.label.startsWith(stage + ' restore') && e.label.includes(first));
    expect(ref?.label).toContain('test-run · package · iteration 2');
    expect(ref?.sha256).toBe(createHash('sha256').update(content).digest('hex'));
    await expect(modal).toContainText(ref!.id);
  }
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async (text: string) => { sessionStorage.setItem('reference', text); },
    } });
    document.hasFocus = () => true;
  });
  await modal.getByRole('button', { name: 'Copy reference' }).click();
  const note = await page.evaluate(() => sessionStorage.getItem('reference'));
  expect(note).toContain(first);
  expect(note).toContain('src/version.ts');
  expect(note).not.toContain('const label');
  await modal.getByRole('button', { name: 'New thread draft…' }).click();
  await expect(page.getByTestId('new-thread-project')).toContainText(basename(dir));
  expect(read()).toBe(later.replace('label = 2', 'label = 1'));
  await ctx.dispose();
});
