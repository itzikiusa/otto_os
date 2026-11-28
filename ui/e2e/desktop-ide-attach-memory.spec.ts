import { test, expect, type Page } from '@playwright/test';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport } from './helpers';
import { bootPolyglotIde, daemonCall, type PolyglotWorkspaceSeed } from './ide-polyglot-fixtures';

// "Attach to process…" and the Memory / Disassembly views on a REAL native
// process and the real lldb-dap: pick the running program in the picker,
// attach, pause, read the selected frame's instructions and a local's bytes,
// then Stop detaches and the program keeps running.

const SPIN_CPP = [
  '#include <chrono>',
  '#include <thread>',
  'int main() {',
  '  volatile int i = 0x11223344;',
  '  for (;;) {',
  '    std::this_thread::sleep_for(std::chrono::milliseconds(50));',
  '  }',
  '}',
  '',
].join('\n');

let seed: PolyglotWorkspaceSeed;
let spin: ChildProcess;

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) await page.screenshot({ path: join(dir, name) });
}

const alive = (pid: number): boolean => { try { process.kill(pid, 0); return true; } catch { return false; } };
const hasLldbDap = (): boolean => {
  try {
    execFileSync('xcrun', ['--find', 'lldb-dap'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
};

test.describe('Desktop IDE — attach to a running process, memory and disassembly', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ viewport: { width: 1280, height: 800 } });
  // Xcode's clang++ and lldb-dap, which CI's Linux runners do not have.
  test.skip(!hasLldbDap(), 'needs Xcode (xcrun --find lldb-dap)');

  test.beforeAll(async () => {
    test.setTimeout(60_000);
    const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-attach-')));
    mkdirSync(join(root, 'native'), { recursive: true });
    writeFileSync(join(root, 'native', 'spin.cpp'), SPIN_CPP);
    execFileSync('clang++', ['-g', '-O0', 'spin.cpp', '-o', 'otto-attach-spin'], { cwd: join(root, 'native') });
    spin = spawn(join(root, 'native', 'otto-attach-spin'), [], { stdio: 'ignore' });
    const c = await apiCtx();
    try {
      const ws = await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: 'IDE attach E2E', root_path: root });
      const target = { kind: 'local' as const, workspace_id: ws.id, root, connection_id: null };
      seed = { base: c.base, token: c.token, workspaceId: ws.id, workspaceRoot: root, target };
    } finally {
      await c.ctx.dispose();
    }
  });

  test.afterAll(() => {
    spin?.kill('SIGKILL');
    if (seed?.workspaceRoot) rmSync(seed.workspaceRoot, { recursive: true, force: true });
  });

  for (const scheme of ['dark', 'light'] as const) {
    test(`attach by PID, pause, disassembly and memory, Stop detaches (${scheme})`, async ({ page }) => {
      test.setTimeout(120_000);
      const pid = spin.pid!;
      await bootPolyglotIde(page, seed, scheme);

      await page.getByTestId('ide-run-config-select').click();
      await page.getByTestId('ide-attach-open').click();
      const modal = page.getByTestId('ide-attach-modal');
      await expect(modal).toBeVisible();
      await modal.getByTestId('ide-attach-kind').selectOption('native');
      await modal.getByLabel('Filter processes').fill(String(pid));
      const row = modal.locator('button[role="option"]').filter({ hasText: 'otto-attach-spin' });
      await expect(row).toHaveCount(1);
      await row.click();
      await expect(row).toHaveAttribute('aria-selected', 'true');
      // No screenshot of the picker: it lists the real user's processes.
      await page.getByTestId('ide-attach-go').click();
      await expect(modal).toHaveCount(0);

      const status = page.getByTestId('ide-debug-status');
      await expect(status).toHaveAttribute('data-status', 'running', { timeout: 60_000 });
      await page.getByTestId('ide-debug-pause').click();
      await expect(status).toContainText('Paused', { timeout: 30_000 });
      // lldb-dap reports this Pause as an "exception" (signal SIGSTOP): it reads as a pause.
      await expect(status).not.toContainText('exception');
      // The program's own frame (the top one is inside the sleep).
      await page.getByRole('button', { name: /^main/ }).first().click();

      await page.getByTestId('ide-debug-more').click();
      await expect(page.getByRole('menuitemcheckbox', { name: /Disassembly view/ })).toBeVisible();
      await expect(page.getByRole('menuitemcheckbox', { name: /Memory view/ })).toBeVisible();
      await page.keyboard.press('Escape');
      // A local's "View memory" opens the Memory view at its address.
      const vars = page.getByTestId('ide-debug-variables-pane');
      await vars.getByText('i', { exact: true }).first().click({ button: 'right' });
      await page.getByRole('menuitem', { name: 'View memory' }).click();
      const mem = page.getByTestId('ide-memory-rows');
      // 0x11223344 is stored little-endian.
      await expect(mem.locator('tr').first()).toContainText('44 33 22 11', { timeout: 15_000 });
      // An expression's address reads the same bytes.
      await page.getByTestId('ide-memory-address').fill('&i');
      await page.getByTestId('ide-memory-address').press('Enter');
      await expect(mem.locator('tr').first()).toContainText('44 33 22 11', { timeout: 15_000 });
      await shot(page, `attach-memory-${scheme}.png`);

      const view = page.getByTestId('ide-debug-lowlevel');
      await view.getByRole('button', { name: 'Disassembly', exact: true }).click();
      const asm = page.getByTestId('ide-disasm-rows');
      await expect(asm.locator('tr[aria-current="true"]')).toHaveCount(1, { timeout: 15_000 });
      await expect(asm.locator('tr[aria-current="true"]')).toBeInViewport();
      await expect(asm.locator('tr.ll-src').first()).toContainText('spin.cpp:');
      await shot(page, `attach-disassembly-${scheme}.png`);

      await page.getByTestId('ide-lowlevel-close').click();
      await page.getByTestId('ide-debug-stop').click();
      await expect(status).toContainText('Terminated', { timeout: 30_000 });
      expect(alive(pid)).toBe(true);
    });
  }

  test('the picker fits a phone', async ({ page }) => {
    await bootPolyglotIde(page, seed);
    await page.getByTestId('ide-run-config-select').click();
    await page.getByTestId('ide-attach-open').click();
    await page.setViewportSize({ width: 390, height: 844 });
    const modal = page.getByTestId('ide-attach-modal');
    await expect(modal).toBeVisible();
    await expect(modal.locator('button[role="option"]').first()).toBeVisible({ timeout: 15_000 });
    await expectFullyInViewport(page, page.getByTestId('ide-attach-go'), 'Attach button');
  });
});
