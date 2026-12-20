import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, readFileSync, writeFileSync, mkdtempSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { zipSync, strToU8 } from 'fflate';
import { setupFileThread } from './threadFilesFixture';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

const viewer = (p: Page) => p.getByTestId('mockup-review');
const frame = (p: Page) => viewer(p).frameLocator('[data-testid="mockup-frame"]');
const action = (p: Page, name: string) => viewer(p).getByRole('button', { name, exact: true });
const uid = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
const shot = async (page: Page, tag: string) => {
  await expectNoHorizontalOverflow(page);
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) {
    mkdirSync(dir, { recursive: true });
    await page.screenshot({ path: join(dir, 'scratch-' + tag + '.png') });
  }
};

async function selectWorkspace(page: Page) {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base, 'Mockups ' + uid());
  await ctx.dispose();
  await page.addInitScript(id => {
    if (window !== window.top) return;
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, id);
}

async function boot(page: Page) {
  await selectWorkspace(page);
  await page.goto('/#/ide?scratches=1');
  await page.getByTestId('scratch-mockups').click();
  await expect(page.getByTestId('mockup-library')).toBeVisible();
}

async function store(page: Page) {
  const saved = page.waitForResponse(r => r.url().includes('/scratches/mockups/import?') && r.request().method() === 'POST');
  await page.getByRole('button', { name: 'Save and preview' }).click();
  const res = await saved;
  expect(res.ok(), await res.text()).toBe(true);
  const item = await res.json();
  await expect(viewer(page)).toBeVisible();
  return item;
}

function fixture() {
  return Buffer.from(zipSync({
    'Review/index.html': strToU8(`<!doctype html><html lang="en"><head>
      <link rel="stylesheet" href="styles/page.css"><script defer src="button.js"></script>
      </head><body><h1>Order review</h1>
      <img width="48" height="48" src="assets/Logo%20one.svg" alt="Logo">
      <a href="pages/Confirm%20order.html#details">Check order</a>
      <a href="https://blocked.invalid/">Website</a>
      <button id="apply">Apply</button><div id="result">Waiting</div>
      <script>document.body.dataset.unsafe = 'ran'</script>
      <img alt="Blocked" src="https://blocked.invalid/remote.png"></body></html>`),
    'Review/pages/Confirm order.html': strToU8(`<style>body{font:18px system-ui;margin:40px}h1{margin-top:1100px}
      @media(max-width:900px){button{margin-left:50%} h1{margin-top:760px}}</style>
      <a href="../index.html">Overview</a><h1 id="details">Payment details</h1><button>Review $25.00</button>`),
    'Review/styles/page.css': strToU8('@import "colors.css"; body { font: 18px system-ui; margin:36px; } a,button { display:block;margin-block:22px }'),
    'Review/styles/colors.css': strToU8('h1 { color: rgb(14, 98, 58); background-image: url("../assets/Logo%20one.svg") }'),
    'Review/assets/Logo one.svg': strToU8('<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><circle cx="24" cy="24" r="20" fill="green"/></svg>'),
    'Review/button.js': strToU8(`document.querySelector('#apply').onclick=()=>{
      let isolated=false;try{void parent.document.body}catch{isolated=true}
      document.querySelector('#result').textContent=isolated?'Saved privately':'Unsafe';
    }`),
    '__MACOSX/._page.htm': strToU8('ignored'),
  }));
}

test('preview a ZIP, browse its files, follow a page and pin a comment from another browser', async ({ page, browser }) => {
  const leaks: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => { if (r.url().includes('blocked.invalid')) leaks.push(r.url()); });
  await boot(page);
  const name = 'Checkout ' + uid() + '.zip';
  await page.getByTestId('mockup-picker').setInputFiles({ name, mimeType: 'application/zip', buffer: fixture() });
  const item = await store(page);
  expect(item.path).toBe('Mockups/' + name);
  expect(item.pages).toEqual(['Review/index.html', 'Review/pages/Confirm order.html']);
  const content = frame(page);
  await expect(content.getByRole('heading')).toHaveText('Order review');
  await expect(content.getByRole('heading')).toHaveCSS('color', 'rgb(14, 98, 58)');
  await expect(content.getByRole('heading')).toHaveCSS('background-image', /data:image\/svg/);
  await expect.poll(() => content.getByAltText('Logo', { exact: true }).evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(48);
  await expect(content.locator('body')).not.toHaveAttribute('data-unsafe');
  await expect(viewer(page).getByTestId('mockup-frame')).toHaveAttribute('sandbox','allow-scripts');
  await content.getByRole('link', { name: 'Website' }).click();
  await expect(viewer(page)).toContainText('outside the mockup');
  await action(page, 'Dismiss').click();
  await shot(page, 'archive');
  await action(page,'Source').click();
  await expect(page.getByTestId('mockup-source')).toContainText('styles/page.css');
  await action(page,'Preview').click();
  await action(page, 'Scripts off').click();
  await page.getByRole('button', { name: 'Enable scripts', exact: true }).click();
  await expect(content.locator('body')).toHaveAttribute('data-unsafe', 'ran');
  await content.getByRole('button', { name: 'Apply' }).click();
  await expect(content.getByText('Saved privately')).toBeVisible();
  await action(page,'Full view').click();
  const bounds = await viewer(page).getByTestId('mockup-frame').boundingBox();
  expect(bounds!.width).toBeGreaterThanOrEqual(page.viewportSize()!.width - 2);
  expect(bounds!.height).toBeGreaterThanOrEqual(page.viewportSize()!.height - 2);
  await action(page,'Exit full view').click();
  await content.getByRole('link', { name: 'Check order' }).click();
  await expect(content.getByRole('heading')).toHaveText('Payment details');
  await expect(page).toHaveURL(/anchor=details/);
  await expect.poll(() => content.getByRole('heading').evaluate(el => el.getBoundingClientRect().top)).toBeLessThan(750);
  const from = page.url();
  const remote = await browser.newContext({ storageState: await page.context().storageState(), viewport:{ width: 1440, height: 880 } });
  try {
    const other = await remote.newPage();
    await other.goto(from);
    await expect(frame(other).getByRole('heading')).toHaveText('Payment details');
    await action(page, 'Comments').click();
    await action(other, 'Comments').click();
    await action(other, 'Pin on page').click();
    await frame(other).getByRole('button').click();
    await expect(other.getByTestId('mockup-comments')).toContainText('Review $25.00');
    await other.getByRole('textbox', { name: 'New comment' }).fill('Include the tax in the total.');
    await action(other, 'Add comment').click();
    await expect(other.getByRole('article')).toContainText('Include the tax in the total.');
    await shot(other, 'pin');
    await expect(page.getByTestId('mockup-comments')).toContainText('Include the tax in the total.', { timeout: 15000 });
    await action(page,'Resolve').click();
    await page.getByLabel('Show resolved').check();
    await action(page,'Reopen').click();
    await page.reload();
    await action(page,'Comments').click();
    await expect(page.getByTestId('mockup-comments')).toContainText('Include the tax in the total.');
    await page.getByRole('article').getByRole('button').first().click();
    await expect(frame(page).locator('[data-review-pin]')).toHaveCount(1);
    // Opening the comment panel moves the button below the layout breakpoint.
    // The pin should still refer to the button after resizing or going full screen.
    const pinOnButton = () => frame(page).getByRole('button').evaluate(el => {
      const target = el.getBoundingClientRect();
      const marker = el.ownerDocument.querySelector('[data-review-pin]')?.getBoundingClientRect();
      if (!marker) return false;
      const x = marker.left + marker.width / 2;
      const y = marker.top + marker.height / 2;
      return x >= target.left && x <= target.right && y >= target.top && y <= target.bottom;
    });
    await expect.poll(pinOnButton).toBe(true);
    await action(page,'Full view').click();
    await expect.poll(pinOnButton).toBe(true);
    await action(page,'Exit full view').click();
    await action(page,'Close comments').click();
  } finally { await remote.close(); }
  const nav = page.getByTestId('mockup-outline');
  await nav.getByRole('button', { name: /^Files / }).click();
  await nav.getByRole('button', { name:'Review', exact:true }).click();
  await nav.getByRole('button', { name:'styles', exact:true }).click();
  await nav.getByRole('button', { name:'colors.css' }).click();
  await expect(page.getByTestId('mockup-source')).toContainText('rgb(14, 98, 58)');
  await nav.getByRole('searchbox').fill('Logo');
  await nav.getByRole('button', { name: /Logo one/ }).click();
  await expect(viewer(page).getByRole('img', { name: 'Logo one.svg' })).toBeVisible();
  await action(page,'Close preview').click();
  const {ctx, base} = await apiCtx();
  const listing = await (await ctx.get(base + '/api/v1/scratches')).json();
  expect(readdirSync(join(listing.root,'Mockups')).filter(f => f === name)).toHaveLength(1);
  expect(listing.files.some((f: {path: string}) => f.path.includes('Review/index.html'))).toBe(false);
  await ctx.dispose();
  expect(leaks).toEqual([]);
  expect(errors).toEqual([]);
});

test('a hundred pages stay in one scratch and can be searched from the keyboard', async ({ page }) => {
  await boot(page);
  const name = 'Designs ' + uid() + '.zip';
  const pages = Object.fromEntries(Array.from({ length: 100 }, (_, i) => [
    `layouts/Screen ${String(i + 1).padStart(3, '0')}.html`, strToU8(`<h1>Design ${i + 1}</h1>`),
  ]));
  const buffer = Buffer.from(zipSync({ ...pages, 'styles/type.css': strToU8('h1 { font-weight: 600 }') }));
  await page.getByTestId('mockup-picker').setInputFiles({ name, mimeType: 'application/zip', buffer });
  const item = await store(page);
  expect(item.pages).toHaveLength(100);
  const nav = page.getByTestId('mockup-outline');
  const search = nav.getByRole('searchbox');
  const rows = nav.getByRole('navigation').getByRole('button');
  await expect(rows).toHaveCount(100);
  await search.fill('099');
  await search.press('Enter');
  await expect(frame(page).getByRole('heading')).toHaveText('Design 99');
  await search.fill('01');
  await search.press('ArrowDown');
  await expect(rows.first()).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(rows.nth(1)).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('ArrowUp');
  await expect(search).toBeFocused();
  await search.fill('missing');
  await search.press('Enter');
  await expect(frame(page).getByRole('heading')).toHaveText('Design 99');
  await nav.getByRole('button', { name: 'Files 101' }).click();
  await search.fill('type.css');
  await search.press('Enter');
  await expect(page.getByTestId('mockup-source')).toContainText('font-weight: 600');
  const { ctx, base } = await apiCtx();
  const listing = await (await ctx.get(base + '/api/v1/scratches')).json();
  expect(listing.files.filter((f: {path: string}) => f.path === 'Mockups/' + name)).toHaveLength(1);
  expect(listing.files.some((f: {path: string}) => f.path.includes('layouts/Screen '))).toBe(false);
  await ctx.dispose();
});

test('a single HTML scratch has a visible Preview action and all twelve Flow layouts render', async ({ page }) => {
  await boot(page);
  const name = 'Otto Flow Factory ' + uid() + '.html';
  const buffer = readFileSync(join(process.cwd(), '../docs/design/thread-flow-factory.html'));
  await page.getByTestId('mockup-picker').setInputFiles({ name, mimeType: 'text/html', buffer });
  const item = await store(page);
  expect(item.pages).toEqual(['']);
  await expect(frame(page).getByRole('heading', {name:'Thread Flows'})).toBeVisible();
  await expect(frame(page).locator('nav a')).toHaveCount(12);
  for (const section of ['launch','graph','timeline','board','ledger','focus','queue','decisions','steer','evidence','report','today']) {
    await frame(page).locator('nav a[href="#' + section + '"]').click();
    await expect(frame(page).locator('section#' + section)).toBeVisible();
    if (section === 'graph') await shot(page, 'flow-graph');
  }
  await action(page,'Close preview').click();
  const tree = page.getByTestId('ide-project-tree');
  const folder = tree.getByRole('treeitem', { name: 'Mockups', exact: true });
  await expect(folder).toBeVisible();
  if (await folder.getAttribute('aria-expanded') !== 'true') await folder.click();
  const preview = tree.getByRole('button', {name:'Preview ' + name});
  await expect(preview).toBeVisible();
  await shot(page, 'tree');
  await preview.click();
  await expect(frame(page).getByRole('heading', {name:'Thread Flows'})).toBeVisible();
  await action(page,'Close preview').click();
  await tree.getByText(name, {exact:true}).click();
  await page.getByTestId('ide-preview-mode-preview').click();
  await expect(page.frameLocator('[data-testid="file-preview-html-frame"]').getByRole('heading', { name:'Thread Flows' })).toBeVisible();
  await page.getByTestId('scratch-full-preview').click();
  await expect(frame(page).locator('nav a')).toHaveCount(12);
  await action(page, 'Full view').click();
  await shot(page, 'flow-full');
  await page.keyboard.press('Escape');
  await expect(action(page,'Full view')).toBeVisible();
});

test('selecting files or a folder saves just one ZIP, including when names collide', async ({ page }) => {
  await boot(page);
  const name = 'Layouts ' + uid();
  await page.getByTestId('mockup-picker').setInputFiles([
    { name: 'index.html', mimeType:'text/html', buffer: Buffer.from('<a href="Other%20page.html">Details</a>') },
    { name: 'Other page.html', mimeType:'text/html', buffer:Buffer.from('<h1>One file, two pages</h1>') },
  ]);
  await page.locator('#mockup-name').fill(name);
  await shot(page,'import');
  const one = await store(page);
  expect(one.path).toBe('Mockups/' + name + '.zip');
  await frame(page).getByRole('link', {name:'Details'}).click();
  await expect(frame(page).getByRole('heading')).toHaveText('One file, two pages');
  await action(page,'Browse mockups').click();
  const root = mkdtempSync(join(tmpdir(), 'otto-e2e-scratch-'));
  const dir = join(root,name);
  mkdirSync(join(dir, 'app'), { recursive: true });
  writeFileSync(join(dir, 'index.html'), '<a href="app/next.html">Continue</a>');
  writeFileSync(join(dir, 'app/next.html'), '<h1>Next</h1>');
  writeFileSync(join(dir, '.env'), 'not part of the design');
  await page.getByTestId('mockup-folder').setInputFiles(dir);
  await expect(page.locator('#mockup-name')).toHaveValue(name);
  const two = await store(page);
  expect(two.path).toBe('Mockups/' + name + ' (2).zip');
  expect(two.skipped).toBe(0);
  expect(two.pages).toHaveLength(2);
  await frame(page).getByRole('link', {name:'Continue'}).click();
  await expect(frame(page).getByRole('heading')).toHaveText('Next');
  await action(page,'Close preview').click();
  const tree = page.getByTestId('ide-project-tree');
  const folder = tree.getByRole('treeitem', { name: 'Mockups', exact:true });
  await expect(folder).toBeVisible();
  if (await folder.getAttribute('aria-expanded') !== 'true') await folder.click();
  await tree.getByText(name + '.zip', {exact:true}).click();
  await expect(frame(page).getByRole('link', {name:'Details'})).toBeVisible();
  await expect(page.getByTestId('mockup-outline').getByText('Other page.html')).toBeVisible();
});

test('invalid archives and missing pages have recoverable errors without loose files', async ({ page }) => {
  await boot(page);
  const name = 'Invalid-' + uid() + '.zip';
  await page.getByTestId('mockup-picker').setInputFiles({name, mimeType:'application/zip', buffer: Buffer.from('bad')});
  await page.getByRole('button', { name: 'Save and preview' }).click();
  await expect(page.getByTestId('mockup-library')).toContainText(/ZIP|archive/i);
  await page.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('mockup-library')).not.toContainText(name);
  await page.goto('/#/ide?scratches=mockups&mockup=Mockups%2F' + encodeURIComponent(name));
  await expect(page.getByRole('button', {name:'Retry'})).toBeVisible();
  await page.getByRole('button', {name:'Browse mockups'}).click();
  await expect(page.getByTestId('mockup-library')).toBeVisible();
});


test('save a host project folder as one ZIP and reopen it as an inline IDE tab', async ({page}) => {
  const parent = mkdtempSync(join(tmpdir(), 'otto-e2e-mockups-'));
  const name = 'Host design ' + uid();
  const local = join(parent, name);
  mkdirSync(local);
  writeFileSync(join(local, 'index.html'), '<a href="detail.html">See details</a>');
  writeFileSync(join(local, 'detail.html'), '<h1>Copied on the host</h1>');
  writeFileSync(join(local, '.env'), 'hidden');
  await selectWorkspace(page);
  await page.goto('/#/ide?root=' + encodeURIComponent(parent));
  const tree = page.getByTestId('ide-project-tree');
  const root = tree.getByTestId('ide-tree-root-node').getByRole('treeitem');
  await expect(root).toContainText('otto-e2e-mockups-');
  if (await root.getAttribute('aria-expanded') !== 'true') await root.click();
  await tree.getByText(name, {exact:true}).click({ button:'right' });
  await page.getByRole('menuitem', { name:'Save folder as a mockup ZIP…' }).click();
  const saving = page.waitForResponse(r => r.url().endsWith('/scratches/mockups/copy'));
  await page.getByRole('button', { name:'Save one ZIP' }).click();
  const response = await saving;
  expect(response.ok(),response.request().postData() + ' ' + await response.text()).toBe(true);
  const saved = await response.json();
  expect(saved.path).toBe('Mockups/' + name + '.zip');
  expect(saved.assets).toEqual([]);
  expect(saved.pages).toEqual(['index.html','detail.html']);
  expect(readdirSync(local).sort()).toEqual(['.env','detail.html','index.html']);
  await frame(page).getByRole('link').click();
  await expect(frame(page).getByRole('heading')).toHaveText('Copied on the host');
  await action(page,'Close preview').click();
  const {ctx,base} = await apiCtx();
  const listing = await (await ctx.get(base + '/api/v1/scratches')).json();
  const file = join(listing.root,saved.path);
  await ctx.dispose();
  await page.goto('/#/ide?scratches=1&file=' + encodeURIComponent(file));
  const tab = page.getByTestId('mockup-tab');
  await expect(tab).toBeVisible();
  const inline = tab.frameLocator('iframe');
  await expect(inline.getByRole('link')).toBeVisible();
  await tab.getByRole('combobox').selectOption('detail.html');
  await expect(inline.getByRole('heading')).toHaveText('Copied on the host');
  await expect(page.getByTestId('ide-binary-badge')).toHaveCount(0);
  await shot(page,'inline');
  await tab.getByRole('button',{name:'Full preview'}).click();
  await expect(viewer(page).frameLocator('iframe').getByRole('heading')).toHaveText('Copied on the host');
  await action(page,'More actions').click();
  const waiting = page.waitForEvent('download');
  await page.getByRole('menuitem',{name:'Download original'}).click();
  const downloaded = await waiting;
  expect(downloaded.suggestedFilename()).toEqual(name + '.zip');
  expect(readFileSync(await downloaded.path()).equals(readFileSync(file))).toBe(true);
});

test('copy the HTML shown in Threads straight to Scratches and review it safely', async ({page}) => {
  const {ctx,base} = await apiCtx();
  const ws = await seedWorkspace(ctx,base,'Thread review ' + uid());
  await ctx.dispose();
  await page.setViewportSize({width:1540,height:900});
  await setupFileThread(page,ws,false);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().click();
  const files = page.getByTestId('inspector-files-tab');
  await expect(files.getByTestId('file-preview-html-frame').contentFrame().getByRole('heading', {name:'Layout review'})).toBeVisible();
  await files.getByRole('button', {name:'File actions'}).click();
  await page.getByRole('menuitem', {name:'Save mockup to Scratches'}).click();
  await expect(viewer(page)).toBeVisible();
  await expect(frame(page).getByRole('heading', { name:'Layout review' })).toBeVisible();
  await expect(action(page,'Scripts off')).toBeVisible();
  await expect(page).toHaveURL(/mockup=Mockups%2Fout/);
});
