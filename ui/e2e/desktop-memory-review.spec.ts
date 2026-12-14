// Reviewable engineering memory (X7) and inspect / correct / forget (X8) in
// Settings ▸ Workspace context. Every memory route is answered by an in-test
// synthetic store (page.route), so no real memory is read or changed; the rest
// of the app runs on the isolated daemon.
import { expect, test, type Page, type Request } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { seedWorkspace } from './seed';
import { wfApi, type WfApi } from './workflowsFixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);
let api: WfApi | undefined;
test.afterEach(async () => { await api?.ctx.dispose(); api = undefined; });

type Mem = Record<string, unknown> & { id: string; title: string; body: string; active: boolean; state: string; workspace_id: string };
const mem = (ws: string, id: string, over: Partial<Mem>): Mem => ({
  id, workspace_id: ws, collection: 'default', record_type: 'item', scope: 'workspace', story_id: null, kind: 'decision', title: id, body: '',
  entities: [], tags: [], source_kind: 'manual', source_ref: null, refs: [], confidence: 0.8, salience: 0.5, content_hash: id, active: true,
  superseded_by: null, version: 1, created_by: 'root', created_at: '2026-12-01T10:00:00Z', updated_at: '2026-12-01T10:00:00Z',
  last_accessed_at: null, access_count: 0, expires_at: null, visibility: 'shared', state: 'accepted', provenance_json: null, forgotten_at: null, ...over,
});

/** A synthetic memory store behind page.route; records every memory request. */
async function mockMemory(page: Page, ws: string) {
  const store = new Map<string, Mem>([
    ['m-bastion', mem(ws, 'm-bastion', { title: 'Staging goes through the office bastion', body: 'Use the office bastion for staging databases.', access_count: 3, last_accessed_at: '2026-12-13T09:00:00Z', source_ref: 'Session “db fix”' })],
    ['m-mysql', mem(ws, 'm-mysql', { title: 'Use MySQL 8 features', body: 'MySQL 8 window functions are fine.', state: 'contradicted', kind: 'convention', provenance_json: '{"op":"import","sources":["AGENTS.md"]}', source_kind: 'import', refs: [{ kind: 'file', ref: '', url: null, label: 'old db guide' }] })],
    ['m-sugg', mem(ws, 'm-sugg', { title: 'Run the linter before commit', body: 'Run npm run check before committing.', state: 'suggested', source_kind: 'import', source_ref: 'CLAUDE.md' })],
  ]);
  const calls: { method: string; path: string; body: unknown }[] = [];
  const tokens = new Map<string, string>();
  const json = (route: Parameters<Parameters<Page['route']>[1]>[0], body: unknown, status = 200) => route.fulfill({ status, json: body });
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/(memories|memory)(\/|\?|$)/, async (route) => {
    const req: Request = route.request();
    const u = new URL(req.url());
    const path = u.pathname.replace(/^.*\/api\/v1/, '');
    const body = req.postData() ? req.postDataJSON() : null;
    calls.push({ method: req.method(), path, body });
    if (!path.startsWith('/workspaces/' + ws + '/')) return json(route, { code: 'not_found', message: 'Not found' }, 404);
    const live = () => [...store.values()].filter((m) => m.active);
    let m: RegExpMatchArray | null;
    if (req.method() === 'GET' && path.endsWith('/memories')) return json(route, live());
    if (req.method() === 'POST' && path.endsWith('/memory/search')) {
      const t = String((body as { text?: string }).text ?? '').toLowerCase();
      return json(route, live().filter((x) => (x.title + ' ' + x.body).toLowerCase().includes(t)).map((x) => ({ memory: x, score: 1, why: ['keyword'] })));
    }
    if (req.method() === 'POST' && path.endsWith('/memories')) {
      const id = 'm-new-' + store.size;
      const created = mem(ws, id, { ...(body as object), id, state: 'accepted' } as Partial<Mem>);
      store.set(id, created);
      return json(route, created);
    }
    if ((m = path.match(/\/memories\/([^/]+)$/)) && req.method() === 'PATCH') {
      const cur = store.get(m[1])!;
      const next = { ...cur, ...(body as object), version: (cur.version as number) + 1 } as Mem;
      store.set(m[1], next);
      return json(route, next);
    }
    if ((m = path.match(/\/memory\/([^/]+)\/state$/))) { const n = { ...store.get(m[1])!, state: (body as { state: string }).state }; store.set(m[1], n); return json(route, n); }
    if ((m = path.match(/\/memory\/([^/]+)\/forget$/))) {
      store.set(m[1], { ...store.get(m[1])!, active: false, forgotten_at: 1 });
      const token = 'undo-' + m[1]; tokens.set(token, m[1]);
      return json(route, { undo_token: token });
    }
    if ((m = path.match(/\/memory\/([^/]+)\/forget\/undo$/))) {
      if (tokens.get((body as { undo_token: string }).undo_token) !== m[1]) return json(route, { code: 'not_found', message: 'Not found' }, 404);
      const n = { ...store.get(m[1])!, active: true, forgotten_at: null }; store.set(m[1], n); return json(route, n);
    }
    return json(route, { code: 'not_found', message: 'Unmocked memory route' }, 404);
  });
  return { store, calls, writes: () => calls.filter((c) => c.method !== 'GET' && !c.path.endsWith('/memory/search')) };
}

async function openReview(page: Page) {
  await page.evaluate(() => { location.hash = '#/settings/context-soul'; });
  await page.getByTestId('cs-memory-review').click();
  await expect(page.getByTestId('mr')).toBeVisible();
}

test('memory review: suggestion reject stores nothing, approve stores only the chosen scope; correct, forget, undo', async ({ page }) => {
  api = await wfApi('Memory review');
  await taskTheme(page);
  await page.addInitScript(w => {
    try {
      if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* sandboxed frame */ }
  }, api.ws);
  const mock = await mockMemory(page, api.ws);
  const outside: string[] = [];
  page.on('request', (r) => { const p = new URL(r.url()).pathname; if (r.method() !== 'GET' && /\/vault|\/files|\/context$/.test(p)) outside.push(r.method() + ' ' + p); });
  await page.goto('/#/settings/context-soul');
  await openReview(page);

  // Inspector: provenance, where applied, conflict, unavailable reference.
  const bastion = page.getByTestId('mr-item-m-bastion');
  await expect(bastion.getByTestId('mr-applied')).toContainText('Used 3 times');
  await expect(bastion).toContainText('Everyone in this workspace');
  const mysql = page.getByTestId('mr-item-m-mysql');
  await expect(mysql.getByTestId('mr-conflict')).toContainText('contradicted');
  await expect(mysql).toContainText('import of 1 memory');
  await expect(mysql).toContainText('old db guide — unavailable; correct or forget this memory');
  await expect(page.getByTestId('mr-suggested')).toContainText('Run the linter before commit');
  await taskEvidence(page, 'memory-inspector', true);

  // X7: a new suggestion — reject sends nothing.
  await page.getByTestId('mr-tab-suggest').click();
  await page.getByTestId('mr-s-kind').selectOption('preference');
  await page.getByTestId('mr-s-title').fill('Prefer squash merges');
  await page.getByTestId('mr-s-body').fill('Squash when merging feature branches.');
  await page.getByTestId('mr-s-why').fill('Keeps main readable');
  await page.getByTestId('mr-s-source').fill('Review of PR 42');
  const pv = page.getByTestId('mr-s-preview');
  await expect(pv).toContainText('“Memory review” only — other workspaces never see it');
  await expect(pv).toContainText('Readable by: Only you');
  await taskEvidence(page, 'memory-suggestion-preview', true);
  await page.getByTestId('mr-s-reject').click();
  await expect(page.getByTestId('mr-s-title')).toHaveValue('');
  expect(mock.writes()).toEqual([]);
  expect(mock.store.size).toBe(3);

  // Approve: exactly one POST with the chosen scope and visibility.
  await page.getByTestId('mr-s-kind').selectOption('preference');
  await page.getByTestId('mr-s-title').fill('Prefer squash merges');
  await page.getByTestId('mr-s-body').fill('Squash when merging feature branches.');
  await page.getByTestId('mr-s-source').fill('Review of PR 42');
  await page.getByTestId('mr-s-approve').click();
  await expect(page.getByTestId('mr-list')).toContainText('Prefer squash merges');
  const posts = mock.writes();
  expect(posts.map((c) => c.method + ' ' + c.path)).toEqual(['POST /workspaces/' + api.ws + '/memories']);
  expect(posts[0].body).toMatchObject({ scope: 'workspace', visibility: 'private', kind: 'preference', source_ref: 'Review of PR 42' });
  for (const [id, m] of mock.store) if (id !== 'm-new-3') expect(m.version).toBe(1);

  // Existing server suggestion: approve changes only its state.
  await page.getByTestId('mr-item-m-sugg').getByTestId('mr-accept').click();
  await expect(page.getByTestId('mr-suggested')).toHaveCount(0);
  expect(mock.store.get('m-sugg')!.state).toBe('accepted');

  // X8: correct.
  await bastion.getByTestId('mr-edit').click();
  await page.getByTestId('mr-edit-body').fill('Use the office bastion for staging and QA databases.');
  await page.getByTestId('mr-edit-save').click();
  await expect(bastion).toContainText('staging and QA databases');
  expect(mock.calls.at(-1)).toMatchObject({ method: 'PATCH', path: '/workspaces/' + api.ws + '/memories/m-bastion' });

  // X8: forget → a fresh search no longer finds it; undo restores it.
  await bastion.getByTestId('mr-forget').click();
  await expect(bastion.getByTestId('mr-forget-ask')).toContainText('documents it came from are not changed');
  await bastion.getByTestId('mr-forget-yes').click();
  await expect(page.getByTestId('mr-notice')).toHaveText('Forgot “Staging goes through the office bastion”. Source documents are unchanged.');
  await expect(page.getByTestId('mr-item-m-bastion')).toHaveCount(0);
  await taskEvidence(page, 'memory-forgotten', true);
  const before = mock.calls.length;
  await page.getByTestId('mr-search').fill('bastion');
  await page.getByTestId('mr-search').press('Enter');
  await expect(page.getByTestId('mr-list')).toContainText('Nothing matches.');
  expect(mock.calls.slice(before).map((c) => c.method + ' ' + c.path)).toEqual(['POST /workspaces/' + api.ws + '/memory/search']);
  await page.getByTestId('mr-undo').click();
  await expect(page.getByTestId('mr-undo')).toHaveCount(0);
  await expect(page.getByTestId('mr-notice')).toHaveText('Restored “Staging goes through the office bastion”.');
  await expect(page.getByTestId('mr-item-m-bastion')).toBeVisible();
  expect(outside).toEqual([]);
  await expect(page.locator('.toast')).toHaveCount(0);

  // Another workspace: the list is that workspace's (empty here), never this one's.
  const other = await seedWorkspace(api.ctx, api.base, 'Memory other');
  await page.keyboard.press('Escape');
  await page.evaluate(w => localStorage.setItem('otto_workspace', w), other);
  await page.reload();
  await page.getByTestId('cs-memory-review').click();
  await expect(page.getByTestId('mr')).toBeVisible();
  await expect(page.getByTestId('mr-item-m-bastion')).toHaveCount(0);
  expect(mock.calls.filter((c) => c.path.startsWith('/workspaces/' + other + '/')).every((c) => c.method === 'GET')).toBe(true);
});

test('memory review on a phone: consecutive actions show one in-dialog message, no toasts; Undo survives later edits', async ({ page }) => {
  api = await wfApi('Memory phone');
  await page.setViewportSize({ width: 390, height: 844 });
  await taskTheme(page);
  await page.addInitScript(w => {
    try {
      if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* sandboxed frame */ }
  }, api.ws);
  const mock = await mockMemory(page, api.ws);
  await page.goto('/#/settings/context-soul');
  await openReview(page);
  const notice = page.getByTestId('mr-notice');
  const bastion = page.getByTestId('mr-item-m-bastion');
  const mysql = page.getByTestId('mr-item-m-mysql');

  // Forget one, then keep working: Undo stays offered.
  await mysql.getByTestId('mr-forget').click();
  await mysql.getByTestId('mr-forget-yes').click();
  await expect(notice).toHaveText('Forgot “Use MySQL 8 features”. Source documents are unchanged.');
  for (const text of ['Use the office bastion for staging.', 'Use the office bastion for staging and QA.']) {
    await bastion.getByTestId('mr-edit').click();
    await page.getByTestId('mr-edit-body').fill(text);
    await page.getByTestId('mr-edit-save').click();
    await expect(bastion).toContainText(text);
    await expect(notice).toHaveText('Corrected “Staging goes through the office bastion”. Sessions use the new text from their next search.');
  }
  await page.getByTestId('mr-item-m-sugg').getByTestId('mr-accept').click();
  await expect(notice).toHaveText('Approved “Run the linter before commit”.');
  await expect(page.locator('.toast')).toHaveCount(0);
  await expect(page.getByTestId('mr-notice')).toHaveCount(1);
  const undo = page.getByTestId('mr-undo');
  await expect(undo).toBeVisible();
  await expect(undo).toHaveText('Undo forget of “Use MySQL 8 features”');
  await taskEvidence(page, 'memory-phone-consecutive');
  // The message and Undo sit in the dialog footer, inside the viewport.
  const box = await page.getByTestId('mr-status').boundingBox();
  expect(box && box.y + box.height <= 844).toBe(true);

  // An actionable error is still shown in the dialog (and no toast).
  await page.route(/\/memories\/m-bastion$/, (r) => (r.request().method() === 'PATCH' ? r.fulfill({ status: 409, json: { code: 'conflict', message: 'Another memory already says this.' } }) : r.fallback()));
  await bastion.getByTestId('mr-edit').click();
  await page.getByTestId('mr-edit-body').fill('Use the office bastion.');
  await page.getByTestId('mr-edit-save').click();
  await expect(page.getByTestId('mr-error')).toContainText('Another memory already says this.');
  await expect(page.locator('.toast')).toHaveCount(0);
  await page.unroute(/\/memories\/m-bastion$/);
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();

  await undo.click();
  await expect(notice).toHaveText('Restored “Use MySQL 8 features”.');
  await expect(page.getByTestId('mr-undo')).toHaveCount(0);
  await expect(mysql).toBeVisible();
  expect(mock.store.get('m-mysql')!.active).toBe(true);
});
