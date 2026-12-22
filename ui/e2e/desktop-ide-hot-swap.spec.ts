import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport } from './helpers';
import { bootPolyglotIde, daemonCall, openPolyglotFile, type PolyglotWorkspaceSeed } from './ide-polyglot-fixtures';

// Java HotSwap the person's way: Debug a Maven app from the gutter, pause in its
// loop, edit a method body in the editor, ⋯ → Apply code changes, and the next
// iteration prints the new text while the breakpoint keeps stopping.

const POM = `<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.acme</groupId><artifactId>hs</artifactId><version>1.0.0</version>
  <properties><maven.compiler.release>17</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
  <build><pluginManagement><plugins>
    <plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-resources-plugin</artifactId><version>3.3.1</version></plugin>
    <plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-dependency-plugin</artifactId><version>3.8.1</version></plugin>
  </plugins></pluginManagement></build>
</project>
`;
const APP = [
  'package com.acme.hs;',
  '',
  'public class App {',
  '    static String greet(int n) {',
  '        return "HELLO " + n;',
  '    }',
  '',
  '    public static void main(String[] args) {',
  '        for (int i = 1; i <= 3; i++) {',
  '            String line = greet(i);',
  '            System.out.println("GREETING " + line);',
  '        }',
  '    }',
  '}',
  '',
].join('\n');

const has = (bin: string): boolean => {
  try {
    execFileSync('/bin/sh', ['-c', `command -v ${bin}`], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
};

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) await page.screenshot({ path: join(dir, name) });
}

// The call as the editor shows it: with or without its parameter hint (`n:`).
const CALL = /String line = greet\((n:\s*)?i\);/;

async function clickBreakpoint(page: Page, line: number): Promise<void> {
  const num = page.locator('.cm-editor:visible .cm-lineNumbers .cm-gutterElement').filter({ hasText: new RegExp(`^${line}$`) }).first();
  await num.scrollIntoViewIfNeeded();
  const g = await page.locator('.cm-editor:visible .cm-ide-bp-gutter').first().boundingBox();
  const n = await num.boundingBox();
  expect(g && n).toBeTruthy();
  await page.mouse.click(g!.x + g!.width / 2, n!.y + n!.height / 2);
}

test.describe('Desktop IDE — Java HotSwap (Apply code changes)', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ viewport: { width: 1280, height: 800 } });

  for (const scheme of ['dark', 'light'] as const) {
    test(`edit a method body while paused, apply, the next iteration runs it (${scheme})`, async ({ page }) => {
      test.skip(!has('java') || !has('javac') || !has('mvn'), 'needs java, javac and mvn');
      test.setTimeout(240_000);
      const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-hotswap-')));
      mkdirSync(join(root, 'src/main/java/com/acme/hs'), { recursive: true });
      writeFileSync(join(root, 'pom.xml'), POM);
      writeFileSync(join(root, 'src/main/java/com/acme/hs/App.java'), APP);
      const c = await apiCtx();
      let sid = '';
      try {
        const ws = await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: 'IDE HotSwap E2E', root_path: root });
        const target = { kind: 'local' as const, workspace_id: ws.id, root, connection_id: null };
        // A throwaway Maven repo when the run sets one (never the person's ~/.m2).
        const env_vars = ['MAVEN_REPO_LOCAL', 'MAVEN_OPTS']
          .filter((k) => process.env[k])
          .map((k) => ({ key: k, value: process.env[k]!, secret: false }));
        await daemonCall(c.ctx, c.base, c.token, 'PUT', '/ide/environments', { target, env_vars });
        const seed: PolyglotWorkspaceSeed = { base: c.base, token: c.token, workspaceId: ws.id, workspaceRoot: root, target };
        await bootPolyglotIde(page, seed, scheme);
        await openPolyglotFile(page, 'src', 'main', 'java', 'com', 'acme', 'hs', 'App.java');
        await expect(page.locator('.cm-editor:visible .cm-content').first()).toContainText(CALL);
        await clickBreakpoint(page, 10);

        const started = page.waitForResponse(
          (res) => res.request().method() === 'POST' && /\/api\/v1\/ide\/debug\/sessions(\?|$)/.test(res.url()),
          { timeout: 30_000 },
        );
        const runBtn = page.locator('.cm-editor:visible .cm-gutters .cm-ide-gutter-run-btn[data-gutter-kind="main"]').last();
        await expect(runBtn).toBeVisible({ timeout: 60_000 });
        await runBtn.click();
        await page.locator('.ctx-menu').getByRole('menuitem', { name: /^Debug/ }).first().click();
        const resp = await started;
        expect(resp.ok(), await resp.text()).toBe(true);
        sid = ((await resp.json()) as { session: { id: string } }).session.id;

        const panel = page.getByTestId('ide-debugger-panel');
        const output = async (): Promise<string> => {
          const s = await daemonCall<{ session: { output: Array<{ text: string }> } }>(c.ctx, c.base, c.token, 'GET', `/ide/debug/sessions/${sid}`);
          return s.session.output.map((o) => o.text).join('');
        };
        const paused = page.locator('.cm-ide-paused-line').first();
        await expect(paused).toContainText(CALL, { timeout: 180_000 });
        await panel.getByRole('button', { name: /^Resume program/ }).click();
        await expect.poll(output, { timeout: 30_000 }).toContain('GREETING HELLO 1');
        await expect(paused).toContainText(CALL, { timeout: 30_000 });

        // Paused at i = 2: change greet's body in the editor (not saved yet).
        await page.locator('.cm-editor:visible .cm-line', { hasText: 'return "HELLO "' }).getByText('HELLO').dblclick();
        await page.keyboard.type('HOWDY');
        await expect(page.locator('.cm-editor:visible .cm-content').first()).toContainText('return "HOWDY " + n;');

        await page.getByTestId('ide-debug-more').click();
        const apply = page.locator('.ctx-menu').getByRole('menuitem', { name: 'Apply code changes' });
        await expect(apply).toBeEnabled();
        await expectFullyInViewport(page, page.locator('.ctx-menu').first(), 'debugger ⋯ menu');
        await shot(page, `hotswap-menu-${scheme}.png`);
        await apply.click();
        const toast = page.locator('.toast.success', { hasText: 'Apply code changes' });
        await expect(toast).toContainText('Reloaded 1 class(es): com.acme.hs.App', { timeout: 120_000 });
        await shot(page, `hotswap-applied-${scheme}.png`);

        await panel.getByRole('button', { name: /^Resume program/ }).click();
        await expect.poll(output, { timeout: 30_000 }).toContain('GREETING HOWDY 2');
        // i = 3 still stops: the breakpoint was set again on the reloaded class.
        await expect(paused).toContainText(CALL, { timeout: 30_000 });
        await panel.getByRole('button', { name: /^Resume program/ }).click();
        await expect(panel).toContainText(/Terminated/i, { timeout: 60_000 });
        expect(await output()).toContain('GREETING HOWDY 3');
        await shot(page, `hotswap-done-${scheme}.png`);
      } finally {
        if (sid) await c.ctx.post(`${c.base}/api/v1/ide/debug/sessions/${sid}/command`, { data: { action: 'stop' } }).catch(() => {});
        await c.ctx.dispose();
        rmSync(root, { recursive: true, force: true });
      }
    });
  }

  // A rebuild that takes long (a slow Maven): the controls say so and wait, and Stop
  // ends the rebuild with the session.
  for (const scheme of ['dark', 'light'] as const) {
    test(`while Apply code changes rebuilds, only Stop works and it ends the build (${scheme})`, async ({ page }) => {
      test.skip(!has('java') || !has('javac') || !has('mvn'), 'needs java, javac and mvn');
      test.setTimeout(240_000);
      const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-hotswap-stop-')));
      mkdirSync(join(root, 'src/main/java/com/acme/hs'), { recursive: true });
      writeFileSync(join(root, 'pom.xml'), POM);
      writeFileSync(join(root, 'src/main/java/com/acme/hs/App.java'), APP);
      // Maven through the project's wrapper, which hangs once the file slow exists.
      writeFileSync(join(root, 'mvnw'), '#!/bin/sh\nd=$(dirname "$0")\nif [ -f "$d/slow" ]; then echo $$ > "$d/slow.pid"; sleep 300; fi\nexec mvn "$@"\n');
      chmodSync(join(root, 'mvnw'), 0o755);
      const c = await apiCtx();
      let sid = '';
      try {
        const ws = await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: 'IDE HotSwap Stop E2E', root_path: root });
        const target = { kind: 'local' as const, workspace_id: ws.id, root, connection_id: null };
        const env_vars = ['MAVEN_REPO_LOCAL', 'MAVEN_OPTS']
          .filter((k) => process.env[k])
          .map((k) => ({ key: k, value: process.env[k]!, secret: false }));
        await daemonCall(c.ctx, c.base, c.token, 'PUT', '/ide/environments', { target, env_vars });
        const seed: PolyglotWorkspaceSeed = { base: c.base, token: c.token, workspaceId: ws.id, workspaceRoot: root, target };
        await bootPolyglotIde(page, seed, scheme);
        await openPolyglotFile(page, 'src', 'main', 'java', 'com', 'acme', 'hs', 'App.java');
        await expect(page.locator('.cm-editor:visible .cm-content').first()).toContainText(CALL);
        await clickBreakpoint(page, 10);
        const started = page.waitForResponse(
          (res) => res.request().method() === 'POST' && /\/api\/v1\/ide\/debug\/sessions(\?|$)/.test(res.url()),
          { timeout: 30_000 },
        );
        const runBtn = page.locator('.cm-editor:visible .cm-gutters .cm-ide-gutter-run-btn[data-gutter-kind="main"]').last();
        await expect(runBtn).toBeVisible({ timeout: 60_000 });
        await runBtn.click();
        await page.locator('.ctx-menu').getByRole('menuitem', { name: /^Debug/ }).first().click();
        const resp = await started;
        expect(resp.ok(), await resp.text()).toBe(true);
        sid = ((await resp.json()) as { session: { id: string } }).session.id;
        await expect(page.locator('.cm-ide-paused-line').first()).toContainText(CALL, { timeout: 180_000 });

        writeFileSync(join(root, 'slow'), '');
        const swap = page.waitForResponse((res) => /\/command$/.test(res.url()) && (res.request().postData() ?? '').includes('hot_swap'), { timeout: 120_000 });
        await page.getByTestId('ide-debug-more').click();
        await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Apply code changes' }).click();
        const status = page.getByTestId('ide-debug-status');
        await expect(status).toContainText('Applying code changes');
        await expect(page.getByTestId('ide-debug-resume')).toBeDisabled();
        await expect(page.getByTestId('ide-debug-step-over')).toBeDisabled();
        await expect(page.getByTestId('ide-debug-step-into')).toBeDisabled();
        await expect(page.getByTestId('ide-debug-stop')).toBeEnabled();
        await expect.poll(() => existsSync(join(root, 'slow.pid')), { timeout: 60_000 }).toBe(true);
        const buildPid = Number(readFileSync(join(root, 'slow.pid'), 'utf8').trim());
        await page.getByTestId('ide-debug-bar').screenshot({ path: join(process.env.OTTO_E2E_SHOTS ?? tmpdir(), `hotswap-rebuilding-${scheme}.png`) });

        await page.getByTestId('ide-debug-stop').click();
        await expect(status).toContainText('Terminated', { timeout: 15_000 });
        const alive = (): boolean => { try { process.kill(buildPid, 0); return true; } catch { return false; } };
        await expect.poll(alive, { timeout: 10_000, message: 'the rebuild outlived Stop' }).toBe(false);
        // The cancelled Apply answers with an error; after a Stop it is not toasted. The badge
        // reads Applying code changes until that call has settled, so Terminated above means
        // its catch has already chosen whether to toast.
        await swap;
        await expect(page.getByText('Couldn’t apply code changes')).toHaveCount(0);
        await shot(page, `hotswap-stopped-${scheme}.png`);
      } finally {
        if (sid) await c.ctx.post(`${c.base}/api/v1/ide/debug/sessions/${sid}/command`, { data: { action: 'stop' } }).catch(() => {});
        await c.ctx.dispose();
        rmSync(root, { recursive: true, force: true });
      }
    });
  }
});
