import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bootPolyglotIde, daemonCall, type PolyglotWorkspaceSeed } from './ide-polyglot-fixtures';
import { computer, shot, standIn } from './remote-work-fixture';
import { apiCtx } from './seed';

// The IDE's run menu → Run on another Mac…: it opens the form for this project
// and sends nothing by itself. The IDE is real, the other Mac a stand-in.
let seed: PolyglotWorkspaceSeed;
test.use({ serviceWorkers: 'block' });
test.beforeAll(async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-run-mac-')));
  writeFileSync(join(root, 'main.py'), 'print(1)\n');
  execFileSync('git', ['init', '-q'], { cwd: root });
  const c = await apiCtx();
  try {
    const ws = await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: 'IDE run on a Mac', root_path: root });
    seed = { base: c.base, token: c.token, workspaceId: ws.id, workspaceRoot: root, target: { kind: 'local', workspace_id: ws.id, root, connection_id: null } };
  } finally {
    await c.ctx.dispose();
  }
});
test.afterAll(() => {
  if (seed?.workspaceRoot) rmSync(seed.workspaceRoot, { recursive: true, force: true });
});

test('the IDE run menu opens the form for its project and sends nothing', async ({ page }) => {
  const w = await standIn(page);
  w.computers = [computer()];
  await bootPolyglotIde(page, seed, 'light');
  await page.getByTestId('ide-run-config-select').click();
  await page.getByTestId('ide-run-on-mac').click();
  const form = page.getByRole('dialog', { name: 'Run on another Mac' });
  await expect(form.getByLabel('Project folder')).toHaveValue(seed.workspaceRoot);
  await shot(page, 'ide-form');
  expect(w.calls.filter((c) => c.path === '/remote-work/runs')).toEqual([]);
});
