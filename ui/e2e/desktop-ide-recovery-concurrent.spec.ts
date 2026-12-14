import { expect, test, type Page } from '@playwright/test';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', storageState: { cookies: [], origins: [] }, viewport: { width: 1440, height: 900 } });

const sha = (text: string) => createHash('sha256').update(text).digest('hex');
const name = 'schedule.txt';
const original = 'Monday';
const localEdit = ' + review';
const externalEdit = ' + planning';

async function mockProject(page: Page, origin: string, root: string) {
  const file = join(root, name);
  const user = { id: 'editor', username: 'editor', display_name: 'Editor', is_root: true };
  const workspace = { id: '01ARZ3NDEKTSV4RRFFQ69G5FAV', name: 'Calendar', root_path: root, my_role: 'admin', settings: {} };
  const project = { id: 'calendar', name: 'Calendar', primary_root: root, folders: [root], pinned: true };
  const writes: unknown[] = [];
  const reads: string[] = [];
  await taskTheme(page);
  await page.addInitScript(({ wid, projectId }) => Object.assign(localStorage, {
    otto_base: location.origin, otto_token: 'fixture', otto_workspace: wid,
    otto_firstrun_dismissed: '1', otto_bar_pref: 'hidden', 'otto.ide.agentOpen': '0',
    'otto.ide.activeProjectId.v1': projectId,
    'otto.ide.preferences.v1': JSON.stringify({ autoSave: false, localHistoryEnabled: false }),
  }), { wid: workspace.id, projectId: project.id });
  await page.routeWebSocket(/.*/, () => {});
  await page.route('**/*', route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== origin) return route.abort();
    if (!url.pathname.startsWith('/api/v1/')) return route.continue();
    const path = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown) => route.fulfill({ json });
    if (path === '/meta') return send({ needs_onboarding: false, version: 'fixture', tools: [], providers: [] });
    if (path === '/auth/me') return send({ user, real_user: user });
    if (path === '/auth/capabilities') return send({ capabilities: {} });
    if (path === '/workspaces') return send([workspace]);
    if (path === '/ide/projects') return send({ projects: [project] });
    if (path === '/ide/fs/watch') return send({ watched: [] });
    if (path === '/ide/fs/tree') return send({ root, path: root, entries: [{ name, path: file, kind: 'file' }] });
    if (path === '/ide/fs/file') {
      const content = readFileSync(file, 'utf8');
      if (request.method() === 'GET' && url.searchParams.get('path') === file) {
        reads.push(content);
        return send({ path: file, content, sha256: sha(content), size: content.length, line_count: 1, truncated: false, read_only: false });
      }
      // Count attempts, including rejected or unconditional saves. Never use a request path for IO.
      if (request.method() === 'PUT') {
        const body = request.postDataJSON();
        writes.push(body);
        if (body.path === file && body.expected_sha256 === sha(content)) {
          writeFileSync(file, body.content);
          return send({ path: file, size: body.content.length, sha256: sha(body.content) });
        }
        return route.fulfill({ status: 409, json: { message: 'File changed' } });
      }
      return route.fulfill({ status: 404 });
    }
    if (path.endsWith('/thread-flows')) return send({ runs: [] });
    return send([]);
  });
  return { file, reads, writes };
}

test('interrupted IDE draft and concurrent disk edit survive an explicit merge and one guarded save', async ({ page, baseURL }) => {
  test.setTimeout(90_000);
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-ide-recovery-')));
  try {
    const { file, reads, writes } = await mockProject(page, new URL(baseURL!).origin, root);
    writeFileSync(file, original);
    const disk = () => readFileSync(file, 'utf8');
    const stored = () => page.evaluate(path => JSON.parse(localStorage.getItem('otto.ide.undoDraft:' + path) ?? 'null'), file);
    const editor = page.getByRole('textbox', { name: 'Code editor for ' + name });
    const banner = page.getByTestId('ide-crash-recovery-banner');
    const dirty = page.getByTestId('ide-tabs-strip').locator('.ide-dirty-dot');
    const route = '/#/ide?root=' + encodeURIComponent(root) + '&file=' + encodeURIComponent(file);
    const observations: object[] = [];
    const record = async (stage: string) => {
      const pending = await stored();
      observations.push({ stage, disk: disk(), editor: await editor.innerText(), draft: pending?.draftContent ?? null, puts: writes.length });
    };
    const draft = original + localEdit;
    const external = original + externalEdit;
    const merged = draft + externalEdit;
    await page.goto(route);
    await expect(editor).toHaveText(original, { timeout: 30_000 });
    await editor.press('End');
    await page.keyboard.insertText(localEdit);
    await expect(editor).toHaveText(draft);
    await expect(dirty).toBeVisible();
    await expect.poll(stored).toMatchObject({ savedContent: original, draftContent: draft });
    await record('staged');
    expect(disk()).toBe(original);
    expect(writes).toEqual([]);

    // Destroy the document after the IDE itself has staged the draft. A second writer
    // changes the backing file while no editor exists to see a filesystem notification.
    await page.goto('about:blank');
    writeFileSync(file, external);
    await page.goto(route);
    await expect(banner).toContainText(name);
    await expect(editor).toHaveText(external);
    const addition = (await editor.innerText()).slice(original.length);
    await record('reopened');
    // Save before choosing a side must leave both versions intact.
    await editor.press('Meta+s');
    await banner.getByTestId('ide-recovery-compare').press('Enter');
    const compare = page.getByTestId('ide-comparison-modal');
    await expectFullyInViewport(page, compare);
    await expect(compare).toContainText(draft);
    await expect(compare).toContainText(external);
    await taskEvidence(page, 'compare');
    await page.keyboard.press('Escape');
    await expect(compare).toHaveCount(0);
    await expect(banner).toBeVisible();
    expect(await stored()).toMatchObject({ savedContent: original, draftContent: draft });
    expect(disk()).toBe(external);
    expect(writes).toEqual([]);

    // The user restores and manually incorporates the other change seen in Compare.
    await banner.getByTestId('ide-recovery-restore').press('Enter');
    await expect(banner).toHaveCount(0);
    await expect(editor).toHaveText(draft);
    await expect(dirty).toBeVisible();
    await record('restored');
    await editor.press('End');
    await page.keyboard.insertText(addition);
    await expect(editor).toHaveText(merged);
    await expect.poll(stored).toMatchObject({ savedContent: external, draftContent: merged });
    await record('merged');
    await taskEvidence(page, 'merged-unsaved');
    expect(disk()).toBe(external);
    expect(writes).toEqual([]);

    await editor.press('Meta+s');
    await expect.poll(() => writes).toEqual([expect.objectContaining({ path: file, content: merged, expected_sha256: sha(external) })]);
    await expect(dirty).toHaveCount(0);
    await expect.poll(stored).toBeNull();
    expect(disk()).toBe(merged);
    await record('saved');
    reads.length = 0;
    await page.reload();
    await expect(editor).toHaveText(merged);
    expect(reads).toContain(merged);
    await expect(banner).toHaveCount(0);
    await expect(dirty).toHaveCount(0);
    await taskEvidence(page, 'saved-reopened');
    expect(await stored()).toBeNull();
    expect(disk()).toBe(merged);
    expect(writes).toHaveLength(1);
    await record('reloaded');
    await test.info().attach('recovery.json', { body: JSON.stringify(observations, null, 2), contentType: 'application/json' });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
