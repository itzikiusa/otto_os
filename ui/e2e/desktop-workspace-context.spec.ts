import { test, expect, type Page } from '@playwright/test';
// Save lives in the PageHeader as a plain "Save" (its title only describes it)
// and stays disabled until the draft differs from what was loaded/saved.
const saveButton = (page: Page) => page.getByRole('button', { name: 'Save', exact: true });
const config = (goal: string, version = 0) => ({ skills: null, soul: null, extra_context_md: '', include_memory: true, include_repo_map: false, goal_md: goal, memory_md: '', decisions_md: '', references: [], artifacts: [], context_version: version });

test('workspace context previews all shared fields, sends version and preserves draft on conflict', async ({ page }) => {
  let stored = config('Initial goal', 3);
  let rejectSave = false;
  let saved: Record<string, unknown> | undefined;
  let preview: Record<string, unknown> | undefined;
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/context/preview')) { preview = route.request().postDataJSON(); return route.fulfill({ json: { providers: [] } }); }
    if (path.endsWith('/context') && route.request().method() === 'PUT') {
      saved = route.request().postDataJSON();
      if (rejectSave) return route.fulfill({ status: 409, json: { code: 'conflict', message: 'Workspace context changed; reload before saving.' } });
      stored = { ...stored, ...saved, context_version: stored.context_version + 1 };
      return route.fulfill({ json: stored });
    }
    if (path.endsWith('/two/context')) return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Offline' } });
    if (path.endsWith('/context')) return route.fulfill({ json: stored });
    return route.fulfill({ json: [] });
  });
  await page.goto('/e2e/fixtures/workspace-context.html');
  await expect(page.getByRole('heading', { name: 'Workspace context', exact: true })).toBeVisible();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Initial goal');
  await expect(page.getByText(/Saved revision 3/)).toBeVisible();
  await page.getByLabel('Shared instructions').fill('Keep changes local');
  await expect(page.getByText(/Saved revision 3.*Preview includes unsaved edits/)).toBeVisible();
  await page.getByLabel('Workspace memory', { exact: true }).fill('Use the office bastion');
  await page.getByLabel('References', { exact: true }).fill('docs/contracts/api.md\nhttps://example.test/design');
  await saveButton(page).click();
  await expect.poll(() => saved?.context_version).toBe(3);
  expect(saved?.references).toEqual(['docs/contracts/api.md', 'https://example.test/design']);
  expect(saved?.memory_md).toBe('Use the office bastion');
  await page.getByRole('button', { name: 'Preview context', exact: true }).click();
  await expect.poll(() => preview?.memory_md).toBe('Use the office bastion');
  rejectSave = true;
  await page.getByLabel('Goal', { exact: true }).fill('Unsaved goal');
  await saveButton(page).click();
  await expect(page.locator('[aria-live="assertive"]')).toContainText('changed');
  const failure = page.locator('.save-err');
  await expect(failure).toBeVisible();
  await expect(failure).toContainText('Workspace context changed');
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Unsaved goal');
  await page.getByRole('button', { name: 'Reload saved context' }).click();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Initial goal');
  await page.getByRole('button', { name: 'Workspace two' }).click();
  await expect(page.getByText('Workspace two · Saved revision unknown.')).toBeVisible();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveCount(0);
  await expect(page.getByText(/Saved revision 4/)).toHaveCount(0);
});

test('curated Threads context is opt-in per provider and remains reviewable before saving', async ({ page }) => {
  let stored: Record<string, unknown> = config('Confirm with the team');
  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    if (!new URL(req.url()).pathname.endsWith('/context')) return route.fulfill({ json: [] });
    if (req.method() === 'PUT') {
      const body = req.postDataJSON();
      stored = { ...stored, ...body, context_version: body.context_version + 1 };
    }
    return route.fulfill({ json: stored });
  });
  await page.goto('/e2e/fixtures/workspace-context.html');
  const gemini = page.getByRole('switch', { name: 'Share with Gemini' });
  const muse = page.getByRole('switch', { name: 'Share with Muse' });
  await expect(gemini).not.toBeChecked();
  await expect(muse).not.toBeChecked();
  await page.getByLabel('Decisions', { exact: true }).fill('Keep this private until Monday');
  const group = page.getByTestId('context-thread-sharing');
  await group.getByText('Review text to share').click();
  await expect(group).toContainText('Confirm with the team');
  await expect(group).toContainText('Keep this private until Monday');
  await gemini.click();
  await saveButton(page).click();
  await expect.poll(() => stored.thread_context_providers).toEqual(['gemini']);
  await page.reload();
  await expect(gemini).toBeChecked();
  await expect(muse).not.toBeChecked();
  await gemini.click();
  await muse.click();
  await saveButton(page).click();
  await expect.poll(() => stored.thread_context_providers).toEqual(['muse']);
  await expect(saveButton(page)).toBeDisabled();
  await muse.click();
  await saveButton(page).click();
  await expect.poll(() => stored.thread_context_providers).toEqual([]);
});

test('late load and save responses cannot overwrite a different workspace draft', async ({ page }) => {
  let releaseLoad!: () => void;
  const loadBlocked = new Promise<void>((resolve) => releaseLoad = resolve);
  let firstLoad = true;
  let releaseSave!: () => void;
  const saveBlocked = new Promise<void>((resolve) => releaseSave = resolve);
  let saveStarted = false;
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/context/preview')) return route.fulfill({ json: { providers: [] } });
    if (path.endsWith('/context')) {
      const one = path.includes('/one/');
      if (one && route.request().method() === 'PUT') { saveStarted = true; await saveBlocked; return route.fulfill({ json: config('Old workspace saved', 1) }); }
      if (one && firstLoad) { firstLoad = false; await loadBlocked; }
      return route.fulfill({ json: config(one ? 'Goal one' : 'Goal two') });
    }
    return route.fulfill({ json: [] });
  });
  await page.goto('/e2e/fixtures/workspace-context.html');
  await expect.poll(() => firstLoad).toBe(false);
  await page.getByRole('button', { name: 'Workspace two', exact: true }).click();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Goal two');
  const loaded = page.waitForResponse((r) => r.url().endsWith('/workspaces/one/context') && r.request().method() === 'GET');
  releaseLoad(); await loaded;
  await page.evaluate(() => new Promise(requestAnimationFrame));
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Goal two');
  await page.getByRole('button', { name: 'Workspace one', exact: true }).click();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Goal one');
  // A clean draft has nothing to save — edit first so Save is live.
  await expect(saveButton(page)).toBeDisabled();
  await page.getByLabel('Goal', { exact: true }).fill('Goal one edited');
  await saveButton(page).click();
  await expect.poll(() => saveStarted).toBe(true);
  await page.getByRole('button', { name: 'Workspace two', exact: true }).click();
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Goal two');
  await page.getByLabel('Goal', { exact: true }).fill('Workspace two draft');
  const savedResponse = page.waitForResponse((r) => r.url().endsWith('/workspaces/one/context') && r.request().method() === 'PUT');
  releaseSave(); await savedResponse;
  await page.evaluate(() => new Promise(requestAnimationFrame));
  await expect(page.getByLabel('Goal', { exact: true })).toHaveValue('Workspace two draft');
  await expect(saveButton(page)).toBeEnabled();
});

test('a delayed preview cannot be relabeled as a different provider or newer draft', async ({ page }) => {
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => release = resolve);
  let started = false;
  await page.route('**/api/v1/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/context/preview')) {
      started = true; await blocked;
      return route.fulfill({ json: { providers: [{ provider: 'claude', skipped: false, skills: [], soul: null, files: [], generated_instructions: 'OLD PREVIEW', instructions_file_name: 'CLAUDE.md', generated_hooks: null }] } });
    }
    if (path.endsWith('/context')) return route.fulfill({ json: config('Initial goal') });
    return route.fulfill({ json: [] });
  });
  await page.goto('/e2e/fixtures/workspace-context.html');
  await page.getByRole('button', { name: 'Preview context', exact: true }).click();
  await expect.poll(() => started).toBe(true);
  await page.getByRole('combobox', { name: 'Preview for', exact: true }).selectOption('codex');
  await page.getByLabel('Goal', { exact: true }).fill('New draft');
  const response = page.waitForResponse((r) => r.url().endsWith('/context/preview'));
  release(); await response;
  await page.evaluate(() => new Promise(requestAnimationFrame));
  await expect(page.getByRole('button', { name: 'Preview context', exact: true })).toBeEnabled();
  await expect(page.getByText('OLD PREVIEW', { exact: true })).toHaveCount(0);
});
