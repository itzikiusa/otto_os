import { expect, test, type Page } from '@playwright/test';
import { stringify as encodeYaml } from 'yaml';

// The actual shell, API store and editors run against an in-memory transport.
// Capture writes as well as UI state, especially where previewing must be inert.
test.use({ serviceWorkers: 'block', storageState: { cookies: [], origins: [] } });

const stamp = '2026-12-10T14:00:00Z';
const workspace = { id: 'qa', name: 'API lab', root_path: '/project', settings: {}, my_role: 'owner', created_at: stamp };
const user = { id: 'tester', username: 'tester', display_name: 'Tester', is_root: true };
const common = { workspace_id: workspace.id, created_at: stamp };
const environments = ['Development', 'Staging'].map((name, i) => ({
  ...common, id: 'env-' + i, name, is_active: !i, variables: { host: 'service' + i + '.invalid' }, secret_keys: [],
}));
const requests = ['Check status', 'List books'].map((name, i) => ({
  ...common, name, id: 'req-' + i, url: 'https://{{host}}/' + i, method: 'GET', query: [], headers: [],
  auth: { type: 'none' }, body: '', body_mode: 'none', position: i, updated_at: stamp, collection_id: null,
}));
const automation = {
  ...common, name: 'Check inventory', id: 'flow',
  steps: requests.map(r => ({ request_id: r.id, extract: [], assertions: [
    { kind: 'header', path: 'Content-Type', op: 'exists', value: '' },
    { kind: 'status', op: 'lt', value: '400' },
    { kind: 'json_path', path: '$.value', op: 'exists', value: '' },
  ] })),
};
const body = JSON.stringify({
  'a.b': { '007': { 'key[0]': [{ 'say"hi': 'literal' }] }, 7: 'wrong' },
  a: { b: 'nested' }, list: ['first', 'second'],
});

async function fixture(page: Page, side = 'collections') {
  const errors: string[] = [];
  const writes: string[] = [];
  const collections: unknown[] = [], saved: (typeof requests[number])[] = [];
  const runs: unknown[] = [], executions: unknown[] = [];
  page.on('pageerror', error => errors.push(error.stack ?? error.message));
  await page.addInitScript(({ side, scheme }) => {
    localStorage.setItem('otto_token', 'fixture');
    localStorage.setItem('otto_base', location.origin);
    localStorage.setItem('otto_workspace', 'qa');
    localStorage.setItem('otto_api_side', side);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_scheme', scheme);
  }, { side, scheme: process.env.OTTO_TASK_THEME ?? 'light' });
  await page.routeWebSocket('**/*', () => {});
  await page.route('**/api/v1/**', async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname.slice('/api/v1'.length);
    const json = (value: unknown) => route.fulfill({ json: value });
    if (path === '/machine/status') return json({ queued: [], memory_pressure: 'normal', background_live: 0, cores: 4 });
    if (path === '/meta') return json({ version: '0.8.0', api_version: 1, needs_onboarding: false, tools: [], providers: [], model_flags: {}, provider_models: {} });
    if (path === '/auth/me') return json({ user, real_user: user, impersonating: false });
    if (path === '/auth/capabilities') return json({ capabilities: { api: 'admin' } });
    if (path === '/workspaces') return json([workspace]);
    if (path === '/workspaces/scratch') return json({ ...workspace, id: 'scratch', name: 'Scratch' });
    if (!path.includes('/api-client/')) return json([]);
    const key = path.split('/api-client/')[1];
    if (req.method() === 'GET') {
      if (key === 'collections') return json(collections);
      if (key === 'environments') return json(environments);
      if (key === 'requests/summaries') return json([...requests, ...saved]);
      if (key.startsWith('requests/')) return json(requests.find(r => key === 'requests/' + r.id));
      if (key === 'automations') return json([automation]);
      return json([]);
    }
    writes.push(req.method() + ' ' + key);
    const data = req.postDataJSON();
    if (key === 'collections' || key === 'requests') {
      const list = key === 'collections' ? collections : saved;
      const item = { ...data, ...common, id: key + list.length, updated_at: stamp, position: list.length };
      list.push(item);
      return json(item);
    }
    if (key === 'execute') {
      executions.push(data);
      return json({ status: 422, status_text: 'Unprocessable Content', body, headers: [], body_base64: '',
        truncated: false, too_large: false, size_bytes: Buffer.byteLength(body), duration_ms: 2, content_type: 'application/json', trace: [] });
    }
    if (key === 'automations/flow/runs') {
      runs.push(data);
      return json({ ...common, id: 'run', automation_id: 'flow', environment_id: data.environment_id,
        status: 'failed', finished_at: stamp, stop_on_failure: true, dataset_rows: 0, result_rows: [0], result_ids: ['result'],
        report: { automation_id: 'flow', passed: false, steps: [{
          request_id: 'req-0', name: 'Check status', status: 422, duration_ms: 2, ok: false, error: 'Unexpected status',
          assertions: [
            { desc: 'Header present', passed: true },
            { desc: 'Unexpected status', passed: false },
            { desc: '$.value · Response truncated. Only 524288 bytes of text available.', passed: false, skipped: true },
          ],
        }] },
      });
    }
    return route.abort();
  });
  await page.goto('/#/api');
  await expect(page.locator('.api-page')).toHaveAttribute('aria-busy', 'false', { timeout: 20_000 });
  return { writes, errors, collections, saved, executions, runs };
}

async function toolbar(page: Page, name: string) {
  const button = page.getByRole('button', { name, exact: true });
  if (await button.isVisible()) return button.click();
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name }).click();
}

async function capture(page: Page, state: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy();
  const dir = process.env.OTTO_API_EVIDENCE;
  if (dir) await page.screenshot({ path: dir + '/qa_api-' + state + '-' + test.info().project.name + '-' + (process.env.OTTO_TASK_THEME ?? 'light') + '.png', animations: 'disabled' });
}

test('OT-22.28 resolves literal keys and rejects unsupported selectors without resending', async ({ page }) => {
  const f = await fixture(page);
  await toolbar(page, 'New request');
  await page.getByLabel('Request URL', { exact: true }).fill('https://fixture.invalid/problem');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const filter = page.getByRole('textbox', { name: 'Search response text or JSONPath' });
  const result = page.locator('.resp-editor .cm-content');
  for (const [path, expected] of [
    ['$.a.b', 'nested'], ['$.list[1]', 'second'], ['$["a.b"]["007"]["key[0]"][0]["say\\"hi"]', 'literal'],
  ]) {
    await filter.fill(path);
    await expect(result).toHaveText(JSON.stringify(expected));
  }
  await result.scrollIntoViewIfNeeded();
  await capture(page, '28-literal');
  await filter.fill('$.list[*]');
  await expect(filter).toHaveAttribute('aria-invalid', 'true');
  await expect(result).toContainText('Invalid JSONPath at character');
  await expect(result).not.toContainText('literal');
  await expect.poll(() => page.locator('.resp-editor .cm-scroller').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBeTruthy();
  await result.scrollIntoViewIfNeeded();
  await capture(page, '28-invalid');
  await filter.fill('$.missing' + '.deep'.repeat(1024) + '[*]');
  await expect(result).toContainText('character 5131');
  await expect.poll(() => page.locator('.resp-editor .cm-scroller').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBeTruthy();
  await filter.fill('$.list[0]');
  await expect(filter).toHaveAttribute('aria-invalid', 'false');
  await expect(result).toHaveText('"first"');
  expect(f.writes).toEqual(['POST execute']);
  expect(f.executions).toMatchObject([{ environment_id: 'env-0' }]);
  expect(f.errors).toEqual([]);
});

test('OT-22.29 and OT-22.10 show volume and require an explicit choice to run with zero rows', async ({ page }) => {
  const f = await fixture(page, 'automations');
  await page.getByTestId('api-automation-row').filter({ hasText: automation.name }).click();
  await page.getByText('Run once per data row (advanced)').click();
  const run = page.getByRole('button', { name: 'Run', exact: true });
  const volume = page.locator('.auto-intro p').filter({ hasText: 'steps ×' });
  const rows = page.getByLabel('Dataset rows');
  await page.locator('.run-opts select').selectOption('env-1');
  await page.getByRole('checkbox', { name: 'Stop at the first failed step' }).check();
  await expect(volume).toContainText('2 requests · 2 steps × 1 run · Staging');
  await expect(run).toBeEnabled();
  await rows.fill('[]');
  await expect(run).toBeDisabled();
  await expect(volume).toContainText('0 requests · 2 steps × 0 rows · Staging');
  await expect(page.getByText('Empty batch. No requests will be sent.', { exact: true })).toBeVisible();
  await rows.press('Meta+Enter');
  await capture(page, '29-empty');
  expect(f.writes).toEqual([]);

  const upload = (text: string) => page.getByLabel('Preview a CSV or JSON dataset').setInputFiles({
    name: 'inventory.csv', mimeType: 'text/csv', buffer: Buffer.from(text),
  });
  await upload('code,code\n007,hello');
  await expect(page.getByText(/^Duplicate CSV headers/)).toBeVisible();
  await expect(run).toBeDisabled();
  await upload('code,city,count\n' + '007,"Paris, France",42\n'.repeat(501));
  await expect(volume).toContainText(/1,?002 requests · 2 steps × 501 rows/);
  await expect(run).toBeDisabled();
  await expect(page.locator('details pre')).toContainText('"code": "007"');
  await expect(page.locator('details pre')).toContainText('"city": "Paris, France"');
  await expect(page.locator('details pre')).toContainText('"count": 42');
  await expect(page.getByText('inventory.csv', { exact: true })).toBeVisible();
  await capture(page, '10-limit');
  await page.getByRole('combobox', { name: 'Format' }).selectOption('json');
  await rows.fill('[]');
  await page.getByRole('button', { name: 'Switch to a single run' }).click();
  await expect(rows).toBeFocused();
  await expect(rows).toHaveValue('');
  await expect(volume).toContainText('2 requests · 2 steps × 1 run · Staging');
  await expect(run).toBeEnabled();
  await capture(page, '29-single');
  expect(f.writes).toEqual([]);
  await run.click();
  await expect(page.locator('.report-banner')).toContainText('Run failed');
  expect(f.writes).toEqual(['POST automations/flow/runs']);
  expect(f.runs).toEqual([{ environment_id: 'env-1', stop_on_failure: true }]);
  expect(f.errors).toEqual([]);
});

const schema = {
  openapi: '3.0.3', info: { title: 'Books', version: '1' }, servers: [{ url: 'https://catalog.invalid/v1/' }],
  paths: {
    '/inventory': { get: { summary: 'Inventory', responses: { 200: { description: 'OK' } } } },
    '/books': { post: { summary: 'Add a book', requestBody: {
      content: { 'application/json': { schema: { $ref: '#/components/schemas/Book' } } },
    }, responses: { 201: { description: 'Created' } } } },
  },
  components: { schemas: { Book: { type: 'object', properties: { title: { type: 'string', example: 'Emma' } } } } },
};

test('OT-22.33 OpenAPI previews and saves equivalent JSON, YAML and YML only after review', async ({ page }) => {
  const f = await fixture(page);
  const dialog = page.getByRole('dialog');
  const input = dialog.locator('input[type=file]');
  const preview = dialog.getByRole('region', { name: 'Import preview' });
  const commit = dialog.getByRole('button', { name: 'Import collection' });
  const choose = (ext: string, text: string) => input.setInputFiles({
    name: 'books.' + ext, mimeType: ext === 'json' ? 'application/json' : 'application/yaml', buffer: Buffer.from(text),
  });
  const yaml = encodeYaml(schema);
  for (const [index, ext] of (['yaml', 'json', 'yml'] as const).entries()) {
    await toolbar(page, 'Import…');
    await dialog.getByRole('tab', { name: 'File' }).click();
    const source = ext === 'json' ? JSON.stringify(schema) : yaml;
    await choose(ext, source);
    await expect(preview).toContainText('2 requests');
    await expect(preview).toContainText('GET https://catalog.invalid/v1/inventory');
    await preview.getByLabel('Review imported request').selectOption({ index: 1 });
    await expect(preview).toContainText('POST https://catalog.invalid/v1/books');
    await expect(preview).toContainText('"title": "Emma"');
    if (ext === 'yaml') await capture(page, '33-preview');
    const malformed = {
      json: ['{"openapi":"3.0.3",\n"paths": ]}', /Invalid JSON at (?:line 2|position \d+)/],
      yaml: ['openapi: 3.0.3\npaths: [', /Invalid YAML at line 2, column \d+/],
      yml: [yaml.replace('schemas/Book', 'schemas/Missing'), /Missing reference at paths\.\/books\.post\.requestBody\.schema\.\$ref/],
    } as const;
    const [invalid, message] = malformed[ext];
    await choose(ext, invalid);
    await expect(dialog).toContainText(message);
    await expect(commit).toHaveCount(0);
    await expect(preview).toHaveCount(0);
    if (ext === 'yaml') await capture(page, '33-error');
    await choose(ext, source);
    await expect(preview).toContainText('2 requests');
    expect(f.writes).toHaveLength(index * 3);
    await commit.click();
    await expect(dialog).toHaveCount(0);
    expect(f.collections).toHaveLength(index + 1);
    const pair = f.saved.slice(index * 2);
    expect(pair).toHaveLength(2);
    expect(pair).toEqual(expect.arrayContaining([
      expect.objectContaining({ method: 'GET', url: 'https://catalog.invalid/v1/inventory' }),
      expect.objectContaining({ method: 'POST', url: 'https://catalog.invalid/v1/books', body_mode: 'json' }),
    ]));
    expect(JSON.parse(pair.find(r => r.method === 'POST')!.body)).toEqual({ title: 'Emma' });
  }
  expect(f.executions).toHaveLength(0);
  expect(f.errors).toEqual([]);
});

test('OT-22.11/24/25 identifies skipped checks and opens the failed request without resending', async ({ page }) => {
  const f = await fixture(page, 'automations');
  await page.getByTestId('api-automation-row').filter({ hasText: automation.name }).click();
  await page.locator('.run-opts select').selectOption('env-1');
  await page.getByRole('checkbox', { name: 'Stop at the first failed step' }).check();
  await expect(page.getByText(/512 KiB/).first()).toBeVisible();
  expect(f.writes).toEqual([]);
  await page.getByRole('button', { name: 'Run', exact: true }).click();
  const report = page.getByRole('region', { name: 'Last run' });
  await expect(report).toContainText('Run failed');
  await expect(report).toContainText('1 passed · 1 failed · 1 skipped');
  await expect(report.locator('.r-assert').last()).toContainText('Skipped');
  await expect(report.locator('.r-assert').last()).toContainText('524288 bytes');
  await report.scrollIntoViewIfNeeded();
  await capture(page, '11-report');
  await report.getByRole('link', { name: 'Open request · Check status' }).click();
  await expect(page.getByLabel('Request URL', { exact: true })).toHaveValue(requests[0].url);
  expect(f.writes).toEqual(['POST automations/flow/runs']);
  expect(f.runs).toEqual([{ environment_id: 'env-1', stop_on_failure: true }]);
  expect(f.errors).toEqual([]);
});

test('OT-22.01/08/20/21 checks pinned fields across sends and previews selected redactions', async ({ page }) => {
  const f = await fixture(page);
  const sent: string[] = [];
  await page.route('**/api-client/environments/env-1/activate', route => route.fulfill({ json: {} }));
  await page.route('**/api-client/execute', async route => {
    const id = route.request().postDataJSON().environment_id;
    sent.push(id);
    const ok = id === 'env-0';
    const body = JSON.stringify(ok ? { id: 17, name: 'fixture', items: [], time: 10 } : { id: 'changed', time: 12 });
    await route.fulfill({ json: {
      status: ok ? 200 : 500, status_text: ok ? 'OK' : 'Error', body, headers: [], body_base64: '',
      truncated: sent.length === 4, too_large: false, size_bytes: Buffer.byteLength(body),
      duration_ms: ok ? 8 : 19, content_type: 'application/json',
      trace: [{ label: 'Waiting (TTFB)', ms: ok ? 5 : 16, detail: 'wait', level: 'timing' }],
    } });
  });
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const pick = (key: string) => page.getByRole('checkbox', { name: 'Select $.' + key, exact: true }).check();
  await toolbar(page, 'New request');
  await page.getByLabel('Request URL', { exact: true }).fill('https://fixture.invalid/problem');
  await button('Send').click();
  await button('Pin').click();
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await button('More response actions').click();
  await page.getByRole('menuitem', { name: /Copy redacted/ }).click();
  await pick('name');
  const preview = page.getByRole('dialog').locator('pre');
  await expect(preview).toContainText('[REDACTED]');
  await expect(preview).not.toContainText('fixture');
  await expect(preview).toContainText('17');
  await capture(page, '20-redacted');
  // Exercise the copy button without writing to the host clipboard.
  await page.evaluate(() => {
    Object.defineProperty(document, 'hasFocus', { value: () => true });
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async (text: string) => { document.body.dataset.copied = text; },
    } });
    document.execCommand = () => false;
  });
  await button('Copy redacted body').click();
  const copied = await page.locator('body').getAttribute('data-copied');
  expect(JSON.parse(copied ?? 'null')).toEqual({ id: 17, name: '[REDACTED]', items: [], time: 10 });
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await button('More response actions').click();
  await page.getByRole('menuitem', { name: /Response contract/ }).click();
  for (const key of ['id', 'name', 'items', 'time']) await pick(key);
  await page.getByRole('combobox', { name: 'Check $.items' }).selectOption('optional');
  await page.getByRole('combobox', { name: 'Check $.time' }).selectOption('ignore');
  await button('Check response').click();
  await expect(page.locator('.fields strong')).toHaveText('Passed');
  await page.keyboard.press('Escape');
  await button('Environment: Development').click();
  await page.getByRole('menuitem', { name: /Staging/ }).click();
  await expect(button('Environment: Staging')).toBeVisible();
  await button('Send').click();
  await expect(page.locator('.viewer .schip')).toContainText('500');
  await button('Send').click();
  await expect.poll(() => sent.length).toBe(3);
  await button('Diff').click();
  await expect(button('Last success')).toHaveAttribute('aria-pressed', 'true');
  await page.locator('.timings summary').click();
  await expect(page.locator('.timings')).toContainText('+11 ms');
  await page.locator('.timings').scrollIntoViewIfNeeded();
  await capture(page, '21-diff');
  await button('Contract…').click();
  await button('Check response').click();
  const fields = page.locator('.fields');
  await expect(fields.locator('strong')).toHaveText('Failed');
  for (const [path, outcome] of [['id', 'got string'], ['name', 'got missing'], ['items', 'Skipped'], ['time', 'Ignored']]) {
    await expect(fields.locator('.rule').filter({ hasText: '$.' + path })).toContainText(outcome);
  }
  await capture(page, '01-contract');
  await page.keyboard.press('Escape');
  await button('Send').click();
  await expect(page.locator('.viewer')).toContainText('Comparing truncated text');
  await button('More response actions').click();
  await page.getByRole('menuitem', { name: /Response contract/ }).click();
  await button('Check response').click();
  await expect(fields.locator('strong')).toHaveText('Inconclusive');
  await fields.locator('strong').scrollIntoViewIfNeeded();
  await capture(page, '01-inconclusive');
  await button('Add to Scripts').click();
  const script = page.locator('.cm-content').filter({ hasText: 'Response field types' });
  await expect(script).toHaveCount(1);
  await expect(script).toContainText('$.name');
  await expect(script).toContainText('$.items');
  await expect(script).not.toContainText('$.time');
  await expect(script).not.toContainText('fixture');
  expect(sent).toEqual(['env-0', 'env-1', 'env-1', 'env-1']);
  expect(f.errors).toEqual([]);
});
