import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedGitRepo, seedWorkspace, tempDir } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { taskEvidence, taskTheme } from './task-evidence';
import { pickDiffOption } from './git-commit-card-fixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(60_000);

// These agents exist only in browser fixtures. Intercept *all* input writes,
// including unexpected ones, before navigating to either source.
async function recipients(page: Page, workspace: string) {
  const rows = ['draft-agent-alpha', 'draft-agent-bravo'].map((id, i) => ({
    workspace_id: workspace, kind: 'agent', provider: i ? 'claude' : 'codex', id,
    title: 'Release notes', status: 'idle', cwd: '/fixtures/notes', created_by: 'demo',
    provider_session_id: 'conversation-' + i, connection_id: null, created_at: '2026-10-01T12:00:00Z',
    last_active_at: '2026-10-01T12:00:00Z', archived: false, live: true, meta: {},
  }));
  const writes: unknown[] = [];
  const state = { stale: false, wait: Promise.resolve(), reads: 0 };
  await taskTheme(page);
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_bar_pref', 'hidden');
  }, workspace);
  await page.route('**/sessions/*/input', route => {
    writes.push([route.request().url().split('/').at(-2), route.request().postDataJSON()]);
    return route.fulfill({ json: {} });
  });
  await page.route(`**/workspaces/${workspace}/sessions*`, route => {
    if (new URL(route.request().url()).searchParams.get('archived') === 'true') return route.fulfill({ json: [] });
    return route.fulfill({ json: rows });
  });
  for (const row of rows) await page.route('**/sessions/' + row.id, async route => {
    state.reads++;
    await state.wait;
    await route.fulfill({ json: state.stale ? { ...row, provider_session_id: 'replacement' } : row });
  });
  const dialog = page.getByRole('dialog', { name: 'Prepare agent handoff' });
  const choose = async () => {
    await expect(dialog).toBeVisible();
    await dialog.getByRole('combobox', { name: /Target agent/ }).selectOption(rows[1].id);
  };
  return {
    state, writes, rows, dialog, choose,
    draft: dialog.getByRole('textbox', { name: 'Context to paste' }),
    paste: dialog.getByRole('button', { name: 'Paste into agent' }),
  };
}

test('selected lines stay editable and local until a verified paste without Enter', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base, 'Editorial');
  const name = 'Draft fixture';
  const id = await seedMockDbConnection(ctx, base, ws, name);
  await ctx.dispose();
  await mockDbRoutes(page, id);
  const { state, rows, writes, dialog, draft, choose, paste } = await recipients(page, ws);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT 1;\nSELECT 2;');
  await page.keyboard.press('Shift+Home');
  const open = page.locator('.qe-edit .send-to-agent-btn');
  await open.click();
  await choose();
  await expect(draft).toHaveValue(/SELECT 2;/);
  await expect(draft).not.toHaveValue(/SELECT 1;/);
  await expect(dialog).toContainText('Line 2');
  await taskEvidence(page, 'handoff-selection');
  await draft.fill('Discard this revision');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect(writes).toHaveLength(0);
  await expect(editor.locator('.cm-line')).toHaveText(['SELECT 1;', 'SELECT 2;']);
  await open.click();
  await expect(draft).toHaveValue(/SELECT 2;/);
  await choose();
  const edited = 'Check the second line.\nSELECT 2;';
  await draft.fill(edited);
  state.stale = true;
  await paste.click();
  await expect(dialog).toContainText('This agent has changed');
  await expect(draft).toHaveValue(edited);
  expect(writes).toHaveLength(0);
  await taskEvidence(page, 'handoff-stale-target');
  state.stale = false;
  await paste.click();
  await expect(dialog).toHaveCount(0);
  expect(writes).toEqual([[rows[1].id, { text: '\x1b[200~' + edited + '\x1b[201~', submit: false }]]);
});

test('diff preview cancels in flight and refuses a changed or revoked source', async ({ page }) => {
  const dir = tempDir('otto-handoff-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args]);
  git('init', '-q', '-b', 'main');
  git('-c', 'user.email=demo@otto.local', '-c', 'user.name=Demo', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'Base');
  writeFileSync(join(dir, 'notes.txt'), 'Release date pending\n');
  git('add', 'notes.txt');
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Editorial');
  const resp = await ctx.post(`${base}/api/v1/workspaces/${workspace}/repos`, { data: { path: dir, name: 'Preview demo' } });
  expect(resp.ok()).toBeTruthy();
  const { id } = await resp.json();
  await ctx.dispose();
  const { state, writes, dialog, draft, choose, paste } = await recipients(page, workspace);
  await page.goto(`/#/git/${id}/graph`);
  // History opens on the checked-out commit; the staged diff is one click away.
  await page.getByRole('button', { name: /uncommitted file/ }).click();
  // It is in the diff's ⋯.
  const open = { click: () => pickDiffOption(page, 'Prepare this diff for an agent') };
  await open.click();
  await choose();
  await expect(dialog).toContainText('Staged diff · notes.txt');
  await expect(draft).toHaveValue(/\+Release date pending/);
  await taskEvidence(page, 'handoff-diff');
  let release!: () => void;
  state.wait = new Promise(resolve => release = resolve);
  const before = state.reads;
  await paste.click();
  await expect.poll(() => state.reads).toBeGreaterThan(before);
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
  release();
  await open.click();
  await choose();
  let revoked = false;
  await page.route(`**/repos/${id}/diff?*`, async route => {
    if (revoked) return route.fulfill({ status: 403, json: { error: 'Unavailable' } });
    const actual = await route.fetch();
    const changed = await actual.json();
    changed.files[0].fingerprint = 'updated';
    await route.fulfill({ json: changed });
  });
  await paste.click();
  await expect(dialog).toContainText('The source changed');
  revoked = true;
  const next = page.waitForResponse(r => r.url().includes('/diff?') && r.status() === 403);
  await paste.click();
  await next;
  await expect(dialog).toContainText('The source changed');
  await expect(paste).toBeEnabled();
  await taskEvidence(page, 'handoff-stale-source', true);
  // The responsive Git layout may have torn down the original reader.
  await paste.click();
  await expect(dialog).toContainText('The source changed');
  expect(writes).toHaveLength(0);
});

test('the selected issue is checked again and a focus change cannot redirect its draft', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Editorial');
  const { repoId } = await seedGitRepo(ctx, base, workspace);
  await ctx.dispose();
  const issue = {
    key: 'BOOK-14', summary: 'Update the introduction', issue_type: 'Story', status: 'Open',
    description: 'Describe the main character.', url: 'https://editor.example.invalid/BOOK-14',
    project_key: 'BOOK', project_name: 'Book', parent_key: null, assignee: 'Omitted person',
  };
  const { dialog, draft, paste, writes, rows, state } = await recipients(page, workspace);
  await page.route('**/api/v1/issue/accounts', r => r.fulfill({ json: [{ id: 'books', label: 'Books', provider: 'jira' }] }));
  await page.route('**/api/v1/issue/my-work?*', r => r.fulfill({ json: [issue] }));
  let current = issue;
  let sourceWait = Promise.resolve();
  await page.route('**/api/v1/issue/books/BOOK-14', async r => {
    await sourceWait;
    return r.fulfill({ json: current });
  });
  // Use the split pane's real tab-sync event, available in both dev and
  // packaged assets. No imports from the Vite development server.
  await page.addInitScript(() => localStorage.setItem('otto_side_pane', JSON.stringify({ route: 'connections', share: 0.25 })));
  await page.goto(`/#/git/${repoId}/focus`);
  await page.getByTitle('Quick view BOOK-14').click();
  const open = page.getByRole('button', { name: 'Prepare this issue for an agent' });
  await expect(open).toBeVisible();
  const focus = (id: string) => page.evaluate(({ workspace, id }) => {
    const key = 'otto_panes_' + workspace;
    localStorage.setItem('otto_tabs_' + workspace, JSON.stringify([id]));
    localStorage.setItem(key, JSON.stringify({ panes: [id], axis: 'col' }));
    dispatchEvent(new StorageEvent('storage', { storageArea: localStorage, key, newValue: localStorage.getItem(key) }));
  }, { workspace, id });
  await focus(rows[0].id);
  await open.click();
  const picker = dialog.getByRole('combobox', { name: /Target agent/ });
  await expect(picker).toHaveValue(rows[0].id);
  await expect(draft).toHaveValue(/Describe the main character/);
  await expect(draft).not.toHaveValue(/Omitted person|example.invalid/);
  await focus(rows[1].id);
  await expect(picker).toHaveValue(rows[0].id);
  await taskEvidence(page, 'handoff-issue');
  const initialReads = state.reads;
  current = { ...issue, description: 'Revised scope' };
  await paste.click();
  await expect(dialog).toContainText('The source changed');
  expect(writes).toHaveLength(0);
  expect(state.reads).toBe(initialReads);
  current = issue;
  await draft.fill('Clarify BOOK-14');
  // A replacement can take over a session id while the source read is in
  // flight. Resolve the target only after the source has returned.
  let release!: () => void;
  sourceWait = new Promise(resolve => release = resolve);
  const pending = page.waitForRequest('**/api/v1/issue/books/BOOK-14');
  await paste.click();
  await pending;
  await expect(picker).toBeDisabled();
  state.stale = true;
  release();
  await expect(dialog).toContainText('This agent has changed');
  await expect(picker).toHaveValue(rows[0].id);
  await expect(draft).toHaveValue('Clarify BOOK-14');
  expect(state.reads).toBe(initialReads + 1);
  expect(writes).toHaveLength(0);
  await taskEvidence(page, 'handoff-target-after-source');
  state.stale = false;
  await paste.click();
  await expect(dialog).toHaveCount(0);
  expect(state.reads).toBe(initialReads + 2);
  expect(writes).toEqual([[rows[0].id, { text: '\x1b[200~Clarify BOOK-14\x1b[201~', submit: false }]]);
  // A success toast auto-dismisses and may already be gone after a slow
  // render. Delivery is asserted above on the intercepted write itself.
  if (process.env.OTTO_TASK_SCREENSHOTS) {
    await expect(page.locator('.toast', { hasText: 'Pasted into Release notes' })).toHaveCount(0, { timeout: 15_000 });
  }
  await page.setViewportSize({ width: 390, height: 844 });
  if (!await open.isVisible()) await page.getByTitle('Quick view BOOK-14').click();
  await open.click();
  await expect(picker).toHaveValue(rows[1].id);
  await draft.focus();
  await taskEvidence(page, 'handoff-issue-phone');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(page.locator('.fx-quick-summary')).toContainText(issue.summary);
  expect(writes).toHaveLength(1);
});
