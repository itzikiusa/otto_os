import { expect, test } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

const workspace = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
const project = 'sample-project';
const root = '/synthetic/orchard';
const file = root + '/go.mod';
const content = 'module example.invalid/orchard\n\ngo 1.23\n\nrequire example.invalid/sample v1.0.0\n';
const diff = 'diff current/go.sum tidy/go.sum\n--- current/go.sum\n+++ tidy/go.sum\n@@ -0,0 +1,1 @@\n+example.invalid/sample v1.0.0 h1:sample-checksum\n';
const failure = 'go: example.invalid/sample: loading module metadata failed';

test('Go Mod Tidy preview retries a failed check and displays the diff without reloading the editor', async ({ page, baseURL }) => {
  const actions: { method: string; action: string; path: string }[] = [];
  const blocked: string[] = [], errors: string[] = [];
  let reads = 0, inspections = 0;
  let release!: () => void;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  const ports = [new URL(baseURL!).port, process.env.OTTO_E2E_PORT ?? '7799'];
  await taskTheme(page);
  await page.addInitScript(({ workspace, project }) => Object.assign(localStorage, {
    otto_workspace: workspace, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1',
    otto_git_auto_fetch: JSON.stringify({ enabled: false }),
    'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': project,
  }), { workspace, project });
  page.on('pageerror', error => errors.push(error.name));
  await page.context().routeWebSocket('**/*', socket => { void socket.close(); });
  // No real project, toolchain, dependency, file writes or process launches.
  await page.context().route('**/*', async route => {
    const req = route.request(), url = new URL(req.url());
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });
    if (!['127.0.0.1', 'localhost'].includes(url.hostname) || !ports.includes(url.port)) {
      blocked.push('outside fixture');
      return route.abort();
    }
    const method = req.method();
    const read = ['GET', 'HEAD', 'OPTIONS'].includes(method);
    if (!url.pathname.startsWith('/api/v1/')) return read ? route.fallback() : route.abort();
    const path = url.pathname.slice('/api/v1'.length);
    if (path === '/ide/deps/inspect') {
      inspections++;
      return send({ items: [] });
    }
    if (path === '/ide/deps/action' && method === 'POST') {
      const body = req.postDataJSON();
      actions.push({ method, action: body.action, path: body.path });
      if (body.action !== 'tidy_preview' || body.path !== file || body.target?.kind !== 'local') {
        blocked.push(body.action);
        return route.abort();
      }
      if (actions.length === 1) {
        await waiting;
        return send({ ok: false, output: failure });
      }
      return send({ ok: true, output: diff });
    }
    if (path.startsWith('/ide/deps/') || path.startsWith('/ide/run') || path.includes('/jobs/') || (!read && path === '/ide/fs/file')) {
      blocked.push(method + ' ' + path);
      return route.abort();
    }
    if (path === '/workspaces') return send([{ id: workspace, name: 'Sample', root_path: root, settings: {}, archived: false, my_role: 'admin' }]);
    if (path === '/ide/projects') return send({ projects: [{ id: project, name: 'Orchard', primary_root: root, folders: [root], pinned: true }] });
    if (path === '/ide/fs/tree') return send({ root, path: root, entries: [{ name: 'go.mod', path: file, kind: 'file', size: content.length }] });
    if (path === '/ide/fs/file') {
      reads++;
      return send({ path: file, content, sha256: '0'.repeat(64), size: content.length, line_count: 6, truncated: false, read_only: false });
    }
    if (path === '/ide/fs/watch') return send({ watched: [] });
    if (path.endsWith('/repos/detect') || path.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (path.endsWith('/thread-flows')) return send({ runs: [] });
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(path) || !read) return send([]);
    return route.fallback();
  });
  await page.goto('/#/ide');
  const editor = page.getByRole('textbox', { name: 'Code editor for go.mod' });
  await expect(editor).toContainText('require example.invalid/sample v1.0.0');
  await expect.poll(() => inspections).toBeGreaterThan(0);
  const before = reads;
  expect(before).toBeGreaterThan(0);
  await editor.evaluate(el => { el.dataset.previewWitness = 'original'; });
  const tree = page.getByTestId('ide-project-tree');
  await tree.getByRole('treeitem', { name: /orchard/ }).first().press('ArrowRight');
  const entry = tree.getByRole('treeitem', { name: /go\.mod/ });
  await expect(entry).toBeVisible();
  await entry.click({ button: 'right' });
  const menu = page.locator('.ctx-menu');
  await expect(menu.getByRole('menuitem', { name: 'Go Mod Tidy', exact: true })).toBeVisible();
  const preview = menu.getByRole('menuitem', { name: 'Preview Go Mod Tidy…' });
  await preview.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, preview);
  expect(actions).toHaveLength(0);
  const modal = page.getByRole('dialog', { name: 'Go Mod Tidy preview' });
  const output = modal.locator('pre[dir="ltr"]');
  try {
    await preview.click();
    await expect(modal).toContainText('Checking module files…');
    await expect(modal).toContainText(file);
    await expect(modal).toContainText('may download dependencies');
    await expect.poll(() => actions.length).toBe(1);
  } finally {
    release();
  }
  await expect(output).toHaveText(failure);
  const retry = modal.getByRole('button', { name: /Retry/ });
  await expect(retry).toBeEnabled();
  await taskEvidence(page, 'go-tidy-error');
  await retry.click();
  await expect(modal.getByRole('status')).toHaveText('Tidy would change go.sum.');
  await expect(output).toHaveText(diff);
  expect(await output.textContent()).toBe(diff);
  await expect(retry).toHaveCount(0);
  await expectFullyInViewport(page, modal);
  await taskEvidence(page, 'go-tidy-diff');
  await expect(editor).toHaveAttribute('data-preview-witness', 'original');
  expect(reads).toBe(before);
  // Resizing remounts the explorer. Keep the dialog and the original result.
  for (const width of [390, 320, 1440]) {
    await page.setViewportSize({ width, height: width === 1440 ? 900 : 760 });
    await expect(output).toHaveText(diff);
    await expectFullyInViewport(page, modal);
    await expect.poll(() => output.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    if (width === 320) await taskEvidence(page, 'go-tidy-narrow');
  }
  await page.keyboard.press('Escape');
  await expect(modal).toBeHidden();
  await expect(editor).toContainText('require example.invalid/sample v1.0.0');
  expect(reads).toBe(before);
  expect(actions).toEqual(Array(2).fill({ method: 'POST', action: 'tidy_preview', path: file }));
  expect(blocked).toEqual([]);
  expect(errors).toEqual([]);
});
