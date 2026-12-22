import { test, expect } from '@playwright/test';
import { mkdtempSync, mkdirSync, realpathSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, seedShellSession } from './seed';
import { openPage, expectFullyInViewport } from './helpers';

test('shared folder picker navigates ancestors and history while retaining search', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  test.setTimeout(90_000);
  page.on('pageerror', error => console.error('PICKER PAGE ERROR', error));
  const fixture = realpathSync(mkdtempSync(join(homedir(), '.otto-folder-picker-test-')));
  const parent = join(fixture, 'Itzik Lavon');
  const leaf = join(parent, 'go_deposit');
  for (const name of ['go_deposit', 'another repo', '.hidden']) mkdirSync(join(parent, name), { recursive: true });
  const { ctx, base } = await apiCtx();
  try {
    const ws = await seedWorkspace(ctx, base);
    await seedShellSession(ctx, base, ws);
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, ws);
    await openPage(page, 'agents');
    await page.getByTitle('New session', { exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'New session', exact: true });
    await dialog.getByTestId('ns-options').click();
    await dialog.locator('#ns-cwd').fill(leaf);
    await dialog.getByRole('button', { name: 'Browse…' }).first().click();
    const picker = page.getByRole('dialog', { name: 'Choose working folder', exact: true });
    const back = picker.getByRole('button', { name: 'Back', exact: true });
    const forward = picker.getByRole('button', { name: 'Forward', exact: true });
    const up = picker.getByRole('button', { name: 'Up', exact: true });
    await expect(back).toBeDisabled();
    await expect(forward).toBeDisabled();
    await expect(up).toBeEnabled();
    await picker.locator('.crumb').getByRole('button', { name: 'Itzik Lavon', exact: true }).click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    await back.click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', leaf);
    await forward.click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    await picker.getByLabel('Filter folders').fill('ANOTHER');
    await expect(picker.locator('.row-wrap')).toHaveCount(1);
    await picker.locator('.row').filter({ hasText: 'another repo' }).click();
    await expect(picker.getByLabel('Filter folders')).toHaveValue('');
    await back.click();
    await picker.locator('.row').filter({ hasText: 'go_deposit' }).click();
    await expect(forward).toBeDisabled();
    await up.click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    await expect(picker.locator('.row-wrap')).toHaveCount(2);
    await picker.getByLabel('Show hidden').check();
    await expect(picker.locator('.row-wrap')).toHaveCount(3);
    // A failed browse must not create a history entry or allow choosing stale data.
    let rejectNextLeaf = true;
    await page.route('**/api/v1/fs/browse?*', async route => {
      if (new URL(route.request().url()).searchParams.get('path') === leaf && rejectNextLeaf) {
        await route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ code: 'unavailable', message: 'Folder temporarily unavailable' }) });
      } else await route.continue();
    });
    await picker.locator('.row').filter({ hasText: 'go_deposit' }).click();
    await expect(picker.getByRole('alert')).toContainText('Folder temporarily unavailable');
    await expect(picker.getByRole('button', { name: 'Use this folder', exact: true })).toBeDisabled();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    // A warming daemon can retry a transient GET. End the outage only when
    // this test is ready to exercise the person's explicit retry.
    rejectNextLeaf = false;
    await picker.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', leaf);
    await back.click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    await page.unroute('**/api/v1/fs/browse?*');
    const other = await page.context().newPage();
    await other.goto('/#/agents');
    await other.getByTitle('New session', { exact: true }).click();
    const otherDialog = other.getByRole('dialog', { name: 'New session', exact: true });
    await otherDialog.getByTestId('ns-options').click();
    await otherDialog.locator('#ns-cwd').fill(leaf);
    await otherDialog.getByRole('button', { name: 'Browse…' }).first().click();
    const otherPicker = other.getByRole('dialog', { name: 'Choose working folder', exact: true });
    await expect(otherPicker.locator('.crumb')).toHaveAttribute('data-path', leaf);
    await picker.getByRole('button', { name: 'Add favorite', exact: true }).click();
    await otherPicker.getByRole('button', { name: 'Up', exact: true }).click();
    await expect(otherPicker.getByRole('region', { name: 'Favorites', exact: true }).getByRole('button', { name: 'Itzik Lavon', exact: true })).toBeVisible();
    await other.close();
    await picker.getByRole('region', { name: 'Favorites', exact: true }).getByRole('button', { name: 'Itzik Lavon', exact: true }).click();
    await page.setViewportSize({ width: 390, height: 844 });
    await expectFullyInViewport(page, picker, 'folder picker with long path');
    await expectFullyInViewport(page, picker.locator('.crumb'), 'scrollable ancestor path');
    await page.screenshot({ path: info.outputPath('otto-folder-picker-mobile.png') });
    await picker.getByRole('button', { name: 'Use this folder', exact: true }).click();
    await expect(dialog.locator('#ns-cwd')).toHaveValue(parent);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.reload();
    await page.getByTitle('New session', { exact: true }).click();
    await dialog.getByTestId('ns-options').click();
    await dialog.getByRole('button', { name: 'Browse…' }).first().click();
    const favorites = picker.getByRole('region', { name: 'Favorites', exact: true });
    await favorites.getByRole('button', { name: 'Itzik Lavon', exact: true }).click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', parent);
    await picker.getByRole('region', { name: 'Recents', exact: true }).getByRole('button', { name: 'go_deposit', exact: true }).click();
    await expect(picker.locator('.crumb')).toHaveAttribute('data-path', leaf);
    await favorites.getByRole('button', { name: 'Itzik Lavon', exact: true }).click();
    await picker.getByRole('button', { name: 'Remove favorite', exact: true }).click();
    await expect(favorites.getByRole('button')).toHaveCount(0);
  } finally {
    await ctx.dispose();
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('large folder listing stays bounded and fully keyboard reachable', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  const {ctx,base}=await apiCtx();
  try {
    const ws=await seedWorkspace(ctx,base);
    await page.addInitScript(id=>{localStorage.setItem('otto_workspace',id);localStorage.setItem('otto_firstrun_dismissed','1');},ws);
    const root='/large-folder-fixture';
    const entries=Array.from({length:10000},(_,i)=>({name:`Folder${String(i).padStart(5,'0')}`,path:`${root}/Folder${String(i).padStart(5,'0')}`,is_dir:true,is_git_repo:false}));
    await page.route('**/api/v1/fs/browse?*',route=>route.fulfill({json:{path:root,parent:'/',is_git_repo:false,entries}}));
    await openPage(page,'agents');
    await page.getByTitle('New session', { exact: true }).click();
    const dialog=page.getByRole('dialog',{name: 'New session',exact:true});
    await dialog.getByTestId('ns-options').click();
    await dialog.locator('#ns-cwd').fill(root);
    await dialog.getByRole('button',{name:'Browse…'}).first().click();
    const picker=page.getByRole('dialog',{name:'Choose working folder',exact:true});
    const grid=picker.getByRole('grid');
    await expect(grid).toHaveAttribute('aria-rowcount','10000');
    expect(await picker.locator('.row-wrap').count()).toBeLessThan(80);
    await grid.focus();await grid.press('End');
    await expect(grid).toBeFocused();
    await expect(grid.getByText('Folder09999',{exact:true})).toBeVisible();
    await picker.locator('.picker-rows').evaluate(el=>{el.scrollTop=0;el.dispatchEvent(new Event('scroll'));});
    const active=await grid.getAttribute('aria-activedescendant');
    expect(active).toBeTruthy();
    await expect(page.locator(`[id="${active}"]`)).toHaveCount(1);
    expect(await picker.locator('.row-wrap').count()).toBeLessThan(80);
    await grid.press('Tab');await expect(picker.getByRole('button',{name:'Cancel',exact:true})).toBeFocused();
    await page.keyboard.press('Shift+Tab');await expect(grid).toBeFocused();
    await grid.press('ArrowRight');await grid.press('Enter');
    await expect(dialog.locator('#ns-cwd')).toHaveValue(`${root}/Folder09999`);
    await dialog.getByRole('button',{name:'Browse…'}).first().click();
    await picker.getByLabel('Filter folders').fill('Folder09876');
    await expect(picker.locator('.row-wrap')).toHaveCount(1);
    await grid.focus();await grid.press('ArrowRight');await grid.press('Enter');
    await expect(dialog.locator('#ns-cwd')).toHaveValue(`${root}/Folder09876`);
  } finally { await ctx.dispose(); }
});

test('narrowing an incomplete folder searches the daemon and keeps navigation history intact', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  const { ctx, base } = await apiCtx();
  try {
    const ws = await seedWorkspace(ctx, base);
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, ws);
    const root = '/filtered-folder-fixture';
    let fail = true;
    await page.route('**/api/v1/fs/browse?*', async route => {
      const params = new URL(route.request().url()).searchParams;
      if (params.get('path') !== root) return route.continue();
      const query = params.get('name_filter');
      if (query === 'late & rare' && fail) {
        fail = false;
        return route.fulfill({ status: 409, json: { message: 'Folder busy' } });
      }
      const names = query === 'late & rare' ? ['Late & Rare'] : query ? [] : ['First'];
      const entries = names.map(name => ({ name, path: `${root}/${name}`, is_dir: true, is_git_repo: false }));
      await route.fulfill({ json: { path: root, parent: '/', entries, is_git_repo: false, truncated: !query } });
    });
    await openPage(page, 'agents');
    await page.getByTitle('New session', { exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'New session', exact: true });
    await dialog.getByTestId('ns-options').click();
    await dialog.locator('#ns-cwd').fill(root);
    await dialog.getByRole('button', { name: 'Browse…' }).first().click();
    const picker = page.getByRole('dialog', { name: 'Choose working folder', exact: true });
    const input = picker.getByLabel('Filter folders');
    await expect(picker.getByText(/search the whole folder/)).toBeVisible();
    await input.fill('late & rare');
    await expect(picker.getByText(/Couldn’t open this folder/)).toBeVisible();
    await picker.getByRole('button', { name: 'Retry' }).click();
    await expect(picker.getByRole('button', { name: 'Late & Rare', exact: true })).toBeVisible();
    await expect(picker.getByRole('button', { name: 'Back', exact: true })).toBeDisabled();
    await input.fill('does not exist');
    await expect(picker.getByText('No matches.')).toBeVisible();
    await input.clear();
    await expect(picker.getByRole('button', { name: 'First', exact: true })).toBeVisible();
    await expect(picker.getByText('Late & Rare', { exact: true })).toHaveCount(0);
  } finally { await ctx.dispose(); }
});

test('closing a slow folder picker aborts its browse request', async ({page},info)=>{
  test.skip(info.project.name!=='desktop-browser','desktop browser only');
  const {ctx,base}=await apiCtx();
  let release!:()=>void;const held=new Promise<void>(resolve=>{release=resolve;});
  try {
    const ws=await seedWorkspace(ctx,base);
    await page.addInitScript(id=>{localStorage.setItem('otto_workspace',id);localStorage.setItem('otto_firstrun_dismissed','1');},ws);
    let requested=false,aborted=false;
    page.on('requestfailed',request=>{if(request.url().includes('/fs/browse'))aborted=true;});
    await page.route('**/api/v1/fs/browse?*',async route=>{
      requested=true;await held;
      try {await route.fulfill({json:{path:'/slow-fixture',parent:'/',is_git_repo:false,entries:[]}});} catch { /* expected if canceled */ }
    });
    await openPage(page,'agents');await page.getByTitle('New session', { exact: true }).click();
    const dialog=page.getByRole('dialog',{name: 'New session',exact:true});
    await dialog.getByTestId('ns-options').click();
    await dialog.locator('#ns-cwd').fill('/slow-fixture');await dialog.getByRole('button',{name:'Browse…'}).first().click();
    const picker=page.getByRole('dialog',{name:'Choose working folder',exact:true});
    await expect.poll(()=>requested).toBe(true);await picker.getByRole('button',{name:'Cancel',exact:true}).click();
    await expect(picker).toHaveCount(0);await expect.poll(()=>aborted).toBe(true);
    await expect(dialog.locator('#ns-cwd')).toHaveValue('/slow-fixture');
  } finally {release();await ctx.dispose();}
});
