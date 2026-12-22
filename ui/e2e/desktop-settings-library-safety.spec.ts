import { expect, test, type Page } from '@playwright/test';
import { holdResponse } from './controlled-transport';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';

test.use({ serviceWorkers: 'block' });

async function library(page: Page, files = ['SKILL.md']) {
  const writes: string[] = [];
  const entries: Record<string, Record<string, string>> = {
    skills: { shared: 'Original instructions' },
    souls: { shared: 'Reviewer voice' },
  };
  await page.route('**/library/**', route => {
    const request = route.request();
    const [tab, name, sub] = new URL(request.url()).pathname.split('/library/')[1].split('/');
    if (tab === 'default-soul') return route.fulfill({ json: { name: 'shared' } });
    if (!entries[tab]) return route.fallback();
    const entry = (key: string) => ({ name: key, description: '', body: entries[tab][key] });
    if (!name) return route.fulfill({ json: Object.keys(entries[tab]).map(entry) });
    if (sub === 'files') return route.fulfill({ json: files.map(path => ({ path, size: 24, binary: false })) });
    if (request.method() !== 'GET') writes.push(`${request.method()} ${tab}/${name}`);
    if (request.method() === 'PUT') entries[tab][name] = request.postDataJSON().body;
    if (request.method() === 'DELETE') delete entries[tab][name];
    return route.fulfill({ json: entry(name) });
  });
  return { entries, writes };
}
const libraryUrl = '/#/settings/context-library';
const editor = (page: Page) => page.locator('#lib-panel .editor-box .cm-content');
const save = (page: Page) => page.getByRole('button', { name: 'Save', exact: true });

test('late skill text cannot replace a soul with the same name, even when the default fails', async ({ page }) => {
  await library(page);
  const skill = await holdResponse(page, { path: '**/library/skills/shared', scope: 'skill body' });
  const defaults = await holdResponse(page, { path: '**/library/default-soul', scope: 'global default' });
  await page.goto(libraryUrl);
  await Promise.all([skill.pending, defaults.pending]);
  // A 4xx is final: the client repeats a 503 by itself just after boot.
  await defaults.fail(424, 'Unavailable');
  await page.locator('#lib-tab-souls').click();
  await expect(editor(page)).toContainText('Reviewer voice');
  await expect(page.locator('#lib-default-soul')).toHaveCount(0);
  const delivered = page.waitForResponse('**/library/skills/shared');
  await skill.release();
  await (await delivered).finished();
  await page.locator('.default-soul').getByRole('button', { name: 'Retry' }).click();
  await expect(page.locator('#lib-default-soul')).toHaveValue('shared');
  await expect(editor(page)).toContainText('Reviewer voice');
});

test('an unreadable body, a case-only rename and a package rename cannot retire a skill', async ({ page }) => {
  const { writes } = await library(page, ['SKILL.md', 'notes.md']);
  const skill = await holdResponse(page, { path: '**/library/skills/shared', scope: 'skill body' });
  await page.goto(libraryUrl);
  await skill.pending;
  const name = page.locator('#lib-name');
  await expect(name).toBeDisabled();
  await skill.fail(424, 'Unavailable');
  const retry = page.locator('.editor-box').getByRole('button', { name: 'Retry' });
  await expect(retry).toBeVisible();
  await expect(name).toBeDisabled();
  await expect(save(page)).toBeDisabled();
  await retry.click();
  await expect(editor(page)).toContainText('Original instructions');
  await name.fill('SHARED');
  await save(page).click();
  await expect(page.locator('#lib-name-hint')).toContainText('already in use');
  await name.fill('another');
  await save(page).click();
  await expect(page.locator('#lib-name-hint')).toContainText('supporting files');
  await expect(name).toHaveValue('another');
  await expect(editor(page)).toContainText('Original instructions');
  expect(writes).toEqual([]);
});

test('a pending rename stays on its original tab and never deletes the same-name soul', async ({ page }) => {
  const { entries, writes } = await library(page);
  const rename = await holdResponse(page, { path: '**/library/skills/another', method: 'PUT', scope: 'rename' });
  await page.goto(libraryUrl);
  await expect(editor(page)).toContainText('Original instructions');
  await page.locator('#lib-name').fill('another');
  await save(page).click();
  await rename.pending;
  await expect(page.locator('#lib-tab-souls')).toBeDisabled();
  await expect(page.locator('#lib-name')).toBeDisabled();
  await rename.release();
  await expect(page.locator('#lib-tab-souls')).toBeEnabled();
  await expect(editor(page)).toContainText('Original instructions');
  expect(writes).toEqual(['PUT skills/another', 'DELETE skills/shared']);
  expect(entries.souls.shared).toBe('Reviewer voice');
  expect(entries.skills).toEqual({ another: 'Original instructions' });
});

test('a partial rename shows both copies and reopens the newly saved entry', async ({ page }) => {
  const { entries, writes } = await library(page);
  const remove = await holdResponse(page, { path: '**/library/skills/shared', method: 'DELETE', scope: 'old entry' });
  await page.goto(libraryUrl);
  await expect(editor(page)).toContainText('Original instructions');
  await page.locator('#lib-name').fill('another');
  await save(page).click();
  await remove.pending;
  await remove.fail(503, 'Unavailable');
  await expect(page.getByText('Saved “another” but couldn’t remove “shared”')).toBeVisible();
  await expect(page.getByTestId('context-library-list')).toContainText('shared');
  await expect(page.getByTestId('context-library-list')).toContainText('another');
  await expect(page.locator('#lib-name')).toHaveValue('another');
  await expect(save(page)).toBeDisabled();
  expect(entries.skills.another).toBe(entries.skills.shared);
  expect(writes).toEqual(['PUT skills/another']);
});

test('the phone library exposes the editor and Save when the keyboard reduces the viewport', async ({ page }, info) => {
  await page.addInitScript(() => localStorage.setItem('otto_scheme', 'light'));
  await page.setViewportSize({ width: 375, height: 780 });
  await library(page);
  await page.goto(libraryUrl);
  await page.getByTestId('context-library-list').getByRole('button', { name: 'shared' }).click();
  await expect(editor(page)).toContainText('Original instructions');
  const name = page.locator('#lib-name');
  await name.fill('testing');
  await page.setViewportSize({ width: 375, height: 414 });
  await name.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, name, 'editing the name');
  await expectFullyInViewport(page, save(page), 'Save during editing');
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('library-light.png') });
});

test('schedule save blocks duplicate changes and a late refresh cannot undo it', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base, 'Safety tests');
  await ctx.dispose();
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_scheme', 'dark');
  }, id);
  const path = `**/workspaces/${id}/self-improvement`;
  const original = {
    workspace_id: id, enabled: true, cadence_minutes: 120, lookback_hours: 24,
    skill_allowlist: ['review'], providers: ['claude', 'codex'], autonomy: 'propose',
    live_evolve: false, last_run_at: null, next_run_at: null,
  };
  let writes = 0;
  await page.route(path, route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: original });
    writes++;
    return route.fulfill({ json: { ...original, ...route.request().postDataJSON() } });
  });
  await page.goto('/#/settings/self-improvement');
  const allow = page.locator('#si-allow');
  await expect(allow).toHaveValue('review');
  await allow.fill('review, triage');
  // Commas are still accepted; a saved list reads one skill per line.
  const read = await holdResponse(page, { path, scope: 'background refresh' });
  const write = await holdResponse(page, { path, scope: 'schedule', method: 'PUT' });
  await page.evaluate(async () => {
    const path = '/src/lib/events.svelte.ts';
    const { improvementBus } = await import(/* @vite-ignore */ path);
    improvementBus.apply();
  });
  await read.pending;
  await save(page).click();
  await write.pending;
  await expect(allow).toBeDisabled();
  await expect(page.locator('#si-cadence')).toBeDisabled();
  await write.release();
  await expect(allow).toBeEnabled();
  await expect(save(page)).toBeDisabled();
  const delivered = page.waitForResponse(path);
  await read.release();
  await (await delivered).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(allow).toHaveValue('review\ntriage');
  expect(writes).toBe(1);
  await page.setViewportSize({ width: 375, height: 780 });
  await expect(allow).toHaveValue('review\ntriage');
  const provider = page.getByRole('button', { name: 'Claude Code', exact: true });
  await provider.click();
  await provider.click();
  await expect(page.getByText(/first one you selected \(Codex\)/)).toBeVisible();
  await expect(save(page)).toBeEnabled();
  await allow.fill('review, triage, support');
  await expect(save(page)).toBeEnabled();
  const autonomy = page.locator('#si-autonomy');
  await autonomy.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, autonomy, 'Autonomy choices');
  const run = page.getByRole('button', { name: 'Run now', exact: true });
  await expect(run).toBeHidden();
  await expectFullyInViewport(page, save(page), 'Schedule save');
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('schedule-dark.png') });
  await page.setViewportSize({ width: 1440, height: 900 });
  await expectFullyInViewport(page, run, 'Desktop run after phone layout');
  await expectFullyInViewport(page, save(page), 'Desktop Save');
  await page.setViewportSize({ width: 320, height: 568 });
  await expect(run).toBeHidden();
  await expectFullyInViewport(page, save(page), 'Small phone Save');
  await expect(allow).toHaveValue('review, triage, support');
});
