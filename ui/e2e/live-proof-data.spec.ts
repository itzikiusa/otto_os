import { expect, test } from '@playwright/test';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import { createServer as createTcp, type AddressInfo } from 'node:net';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { openNewSessionSheet } from './helpers';
import { enableMcpFixtureCatalog } from './mcp-catalog-fixture';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { apiCtx, seedWorkspace, tempDir } from './seed';

// Connections, Database, API client, MCP, clipboard and snips: the audit rows
// the first proof run did not reach. The database is a ClickHouse of this
// file's own on a temp folder; the HTTP and MCP servers are local fakes.
// Not here, for want of a local stand-in: C4 (SFTP needs an SSH host), D1 and
// U1 (they need an agent's own session); see unit/liveConnections, liveDatabase.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
test.beforeEach(async () => {
  api = await liveApi();
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base, 'Live proof work');
  await ctx.dispose();
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });

const dead = (name: string, kind = 'mysql') => api.post(`/workspaces/${ws}/connections`, { name, kind, params: { host: '127.0.0.1', port: 9 } });

test('Connections: an SSH connection added while a network profile is being made', async ({ browser }) => {
  await dead('first bastion', 'ssh');
  const a = await openWindow(browser, 'agents', ws);
  const sheet = a.page.getByRole('dialog', { name: 'New session' });
  const open = async () => {
    await openNewSessionSheet(a.page);
    await sheet.getByText('Options', { exact: true }).click();
    await sheet.getByRole('button', { name: 'Manage network profiles' }).click({ timeout: 30_000 });
  };
  await open();
  const name = sheet.getByLabel('Network profile name');
  await name.fill('Half typed');
  const choices = sheet.getByLabel('SSH connection', { exact: true }).locator('option');
  await expect(choices.filter({ hasText: 'first bastion' })).toHaveCount(1, { timeout: 30_000 });
  await prove({
    row: 'B/C1', what: 'POST an SSH connection', a, reopen: open,
    change: () => dead('second bastion', 'ssh'),
    shows: async () => (await choices.filter({ hasText: 'second bastion' }).count()) > 0,
    reads: async () => (await choices.allInnerTexts()).join(', '),
  });
  await expect(name, 'the form keeps what was typed').toHaveValue('Half typed');
  await expect(name).toBeFocused();
});

test('Connections: one opened elsewhere moves up when sorted by last use', async ({ browser }) => {
  const older = await dead('opened first');
  const newer = await dead('opened second');
  await api.post(`/connections/${older.id}/opened`);
  await new Promise((r) => setTimeout(r, 1_100));
  await api.post(`/connections/${newer.id}/opened`);
  const third = await dead('never opened');
  const a = await openWindow(browser, 'connections', ws);
  const rows = a.page.locator('.conn-row');
  const recent = async () => {
    await a.page.getByTestId('conn-filter').click();
    await a.page.getByRole('menuitem', { name: 'Sort by', exact: true }).click();
    await a.page.getByRole('menuitemcheckbox', { name: 'Last used', exact: true }).click();
    await a.page.mouse.move(5, 5);
    await expect(rows.first()).toContainText('opened second', { timeout: 30_000 });
  };
  await recent();
  await expect(rows.filter({ hasText: 'Used ' })).toHaveCount(2);
  await prove({
    row: 'B/C2', what: 'POST /connections/{id}/opened, as another window does', a,
    change: () => api.post(`/connections/${third.id}/opened`),
    shows: async () => (await rows.first().innerText()).includes('never opened'),
    reads: async () => (await rows.allInnerTexts()).join(' | ').replace(/\s+/g, ' ').slice(0, 300),
  });
});

test('API client: a cookie set by a send elsewhere, and the storage gauge', async ({ browser }) => {
  let n = 0;
  const server: Server = createServer((_req, res) => {
    n += 1;
    res.setHeader('Set-Cookie', `live${n}=v${n}; Path=/`);
    res.end('x'.repeat(60_000));
  });
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`;
  try {
    await api.patch(`/workspaces/${ws}`, { settings_patch: { api_client: { allow_local: true } } });
    const send = async () => {
      const r = await api.post(`/workspaces/${ws}/api-client/execute`, { method: 'GET', url, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' } });
      expect(r.status, JSON.stringify(r).slice(0, 300)).toBe(200);
    };
    await api.post(`/workspaces/${ws}/api-client/requests`, { name: 'Orders', method: 'GET', url: 'https://example.com/' });
    await send();
    const a = await openWindow(browser, 'api', ws, { otto_api_side: 'history' });
    const size = a.page.getByTitle('History retention');
    await expect(size).toContainText(/\d+(\.\d+)? [KM]i?B/, { timeout: 30_000 });
    const was = await text(size);
    await prove({
      row: 'B/A5', what: 'ten sends with 60 KB answers over REST', a, watchMs: 45_000,
      change: async () => { for (let i = 0; i < 10; i++) await send(); },
      shows: async () => (await text(size)) !== was,
      reads: () => text(size),
    });
    await a.page.getByRole('button', { name: 'More request actions' }).click();
    await a.page.getByRole('menuitem', { name: /Cookie jar/ }).click();
    const jar = a.page.getByRole('dialog', { name: 'Cookie jar' });
    await expect(jar.getByRole('cell', { name: `live${n}`, exact: true })).toBeVisible({ timeout: 15_000 });
    await prove({
      row: 'B/A4', what: 'a send over REST whose answer sets a cookie', a,
      change: send,
      shows: async () => (await jar.getByRole('cell', { name: `live${n}`, exact: true }).count()) > 0 && n > 11,
      reads: () => text(jar.locator('tbody')),
    });
  } finally {
    server.close();
  }
});

test('MCP: an external server\'s tools and health, and the per-tool stats', async ({ browser }) => {
  const dir = tempDir('otto-e2e-live-mcp-');
  const script = join(dir, 'server.mjs');
  const extra = join(dir, 'more-tools.json');
  // The daemon keeps the process: its tools are read from a file at each list.
  writeFileSync(extra, '[]');
  writeFileSync(script, `import { readFileSync } from 'node:fs';\n${readFileSync(join(process.cwd(), 'e2e', 'fixtures', 'mock-mcp-server.mjs'), 'utf8').replace(/^#!.*\n/, '').replace('tools: TOOLS', `tools: [...TOOLS, ...JSON.parse(readFileSync(${JSON.stringify(extra)}, 'utf8'))]`)}`);
  const path = `/workspaces/${ws}/mcp/servers`;
  const server = await api.post(path, { name: 'live mock', transport: 'stdio', command: 'node', args: [script], enabled: true, default_tool_access: 'allow' });
  await api.post(`/mcp/servers/${server.id}/discover`);
  await api.post(`/mcp/servers/${server.id}/health`);

  const a = await openWindow(browser, 'mcp/servers', ws);
  const row = a.page.getByTestId('mcp-server-row').filter({ hasText: 'live mock' });
  const open = a.page.getByTestId('mcp-server-page').filter({ hasText: 'live mock' });
  await row.locator('button').first().click({ timeout: 30_000 });
  await expect(open).toContainText(/healthy/i, { timeout: 30_000 });
  await expect(open).not.toContainText(/unhealthy/i);
  await expect(row).not.toContainText(/unhealthy/i);
  const tools = a.page.getByTestId('mcp-server-tools');
  const expand = async () => {
    if (!(await open.isVisible())) await row.locator('button').first().click();
    await expect(tools).toBeVisible({ timeout: 30_000 });
  };
  await expand();
  const sw = (name: string) => tools.getByRole('switch', { name: `Enable ${name}`, exact: true });
  await expect(sw('list_items')).toBeChecked({ timeout: 30_000 });
  const tool = (await api.get(`/mcp/servers/${server.id}/tools`)).find((t: any) => t.name === 'list_items');
  await prove({
    row: 'B/M3, tool switched off', what: 'PATCH the tool over REST', a, reopen: expand,
    change: () => api.patch(`/mcp/tools/${tool.id}`, { enabled: false }),
    shows: async () => !(await sw('list_items').isChecked()),
    reads: async () => `list_items on: ${await sw('list_items').isChecked()}`,
  });
  await prove({
    row: 'B/M3, discover', what: 'the server gained a tool, POST .../discover', a, reopen: expand,
    change: async () => {
      writeFileSync(extra, JSON.stringify([{ name: 'fresh_tool', description: 'new', inputSchema: { type: 'object', properties: {} } }]));
      await api.post(`/mcp/servers/${server.id}/discover`);
    },
    shows: async () => (await sw('fresh_tool').count()) > 0,
    reads: () => text(tools),
  });
  await prove({
    row: 'B/M2', what: 'the server broke, POST .../health', a,
    change: async () => { writeFileSync(script, 'process.exit(1);\n'); await api.post(`/mcp/servers/${server.id}/health`).catch(() => undefined); },
    shows: async () => /unhealthy/i.test(await row.innerText()),
    reads: () => text(row),
  });
  await a.close();

  // The totals count calls that ran, so Otto's own tools are allowed here.
  const { ctx, base } = await apiCtx();
  await enableMcpFixtureCatalog(ctx, base);
  await ctx.dispose();
  const call = () => api.post('/mcp/otto-tools/invoke', { tool: 'otto.list_workflows', arguments: { workspace_id: ws } });
  await call();
  const s = await openWindow(browser, 'mcp/audit', ws);
  await s.page.getByTestId('mcp-audit-bytool').click({ timeout: 30_000 });
  const calls = s.page.getByTestId('mcp-stats').locator('.srow').filter({ hasText: 'list_workflows' }).locator('.num').first();
  await expect(calls).toBeVisible({ timeout: 30_000 });
  const count = await text(calls);
  await prove({
    row: 'B/M6', what: 'otto.list_workflows called over REST', a: s,
    change: call,
    shows: async () => (await calls.count()) > 0 && (await text(calls)) !== count,
    reads: () => text(calls),
  });
  await s.close();

  const flow = await api.post(`/workspaces/${ws}/workflows`, { name: 'Live flow' });
  const h = await openWindow(browser, 'mcp/home', ws);
  const denials = h.page.getByTestId('mcp-sum-denials');
  await expect(denials).toBeVisible({ timeout: 30_000 });
  const none = await text(denials);
  await prove({
    row: 'B/M5, denied', what: 'POST /mcp/approvals/{id}/decide {approved:false}', a: h,
    change: async () => {
      const asked = await api.post('/mcp/otto-tools/invoke', { tool: 'otto.run_workflow', arguments: { workflow_id: flow.id } });
      expect(asked.approval_id, JSON.stringify(asked).slice(0, 300)).toBeTruthy();
      await api.post(`/mcp/approvals/${asked.approval_id}/decide`, { approved: false });
    },
    // The sentence is away while a request waits; back, it counts the denial.
    shows: async () => (await denials.count()) > 0 && (await text(denials)) !== none,
    reads: () => text(denials),
  });
});

test('Snip: annotated and deleted in another window', async ({ browser }) => {
  // Two plain images of one size; the second stands for the annotated copy.
  const png = (hex: string) => {
    const file = join(tempDir('otto-e2e-live-snip-'), 'p.png');
    execFileSync('python3', ['-c', 'import struct,sys,zlib;c=bytes.fromhex(sys.argv[2]);w,h=320,200;r=(b"\\0"+c*w)*h;k=lambda t,d:struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d));open(sys.argv[1],"wb").write(b"\\x89PNG\\r\\n\\x1a\\n"+k(b"IHDR",struct.pack(">IIBBBBB",w,h,8,2,0,0,0))+k(b"IDAT",zlib.compress(r))+k(b"IEND",b""))', file, hex]);
    return readFileSync(file).toString('base64');
  };
  const { id } = await api.post('/snips', { data_b64: png('cccccc'), filename: 'live.png' });
  const a = await openWindow(browser, `snip/${id}`, ws, {}, '.snip-editor');
  const canvas = a.page.locator('.snip-canvas');
  await expect(canvas).toBeVisible({ timeout: 30_000 });
  const pixel = () => canvas.evaluate((c) => Array.from((c as HTMLCanvasElement).getContext('2d')!.getImageData(20, 20, 1, 1).data).slice(0, 3).join(','));
  await expect.poll(pixel).toBe('204,204,204');
  await prove({
    row: 'B/S1, annotated', what: 'POST /snips/{id}/annotated, A has no annotations', a,
    change: () => api.post(`/snips/${id}/annotated`, { data_b64: png('3366cc') }),
    shows: async () => (await pixel()) === '51,102,204',
    reads: pixel,
    proof: async () => { await a.page.reload(); await expect.poll(pixel, { timeout: 30_000 }).toBe('51,102,204'); },
  });
  const box = (await canvas.boundingBox())!;
  const saved = a.page.waitForResponse((r) => r.request().method() === 'POST' && r.url().includes(`/snips/${id}/annotated`), { timeout: 30_000 });
  await a.page.mouse.move(box.x + 60, box.y + 60);
  await a.page.mouse.down();
  await a.page.mouse.move(box.x + 140, box.y + 120, { steps: 4 });
  await a.page.mouse.up();
  await saved;
  const notice = a.page.getByTestId('snip-elsewhere');
  await expect(notice, 'its own save is not news').toHaveCount(0);
  await prove({
    row: 'B/S1, annotated on both sides', what: 'POST /snips/{id}/annotated, A has a box of its own', a,
    change: () => api.post(`/snips/${id}/annotated`, { data_b64: png('cc3333') }),
    shows: async () => (await notice.count()) > 0,
    reads: () => text(notice),
    proof: async () => undefined,
  });
  await expect(a.page.locator('.snip-editor'), 'the box is kept').toHaveAttribute('data-count', '1');
  await prove({
    row: 'B/S1, deleted', what: 'DELETE /snips/{id}', a,
    change: () => api.del(`/snips/${id}`),
    shows: async () => /Deleted in another window|no longer exists/.test(await a.page.locator('.snip-editor').innerText()),
    reads: async () => `${await text(notice)} ${await text(a.page.locator('.snip-missing'))}`,
    proof: async () => { await a.page.reload(); await expect(a.page.locator('.snip-missing')).toBeVisible({ timeout: 30_000 }); },
  });
});

test.describe('Database', () => {
  let clickhouse: ChildProcess | null = null;
  let port = 0;
  let missing = false;

  const freePort = () => new Promise<number>((resolve) => {
    const s = createTcp();
    s.listen(0, '127.0.0.1', () => { const p = (s.address() as AddressInfo).port; s.close(() => resolve(p)); });
  });

  test.beforeAll(async ({}, info) => {
    if (info.project.name !== 'live-proof') return;
    try { execFileSync('clickhouse', ['--version'], { stdio: 'ignore' }); } catch { missing = true; return; }
    port = await freePort();
    const dir = tempDir('otto-e2e-live-ch-');
    const config = join(dir, 'config.xml');
    writeFileSync(config, `<clickhouse><logger><level>error</level><console>1</console></logger><listen_host>127.0.0.1</listen_host><http_port>${port}</http_port>
      <disable_internal_dns_cache>1</disable_internal_dns_cache><path>${dir}/data/</path><tmp_path>${dir}/tmp/</tmp_path><mark_cache_size>16777216</mark_cache_size>
      <users><default><password/><networks><ip>127.0.0.1</ip></networks><profile>default</profile><quota>default</quota></default></users>
      <profiles><default/></profiles><quotas><default/></quotas></clickhouse>`);
    clickhouse = spawn('clickhouse', ['server', `--config-file=${config}`], { cwd: dir, stdio: 'ignore' });
    await expect.poll(() => fetch(`http://127.0.0.1:${port}/ping`).then((r) => r.ok, () => false), { timeout: 60_000 }).toBe(true);
  });
  test.afterAll(async () => {
    if (!clickhouse || clickhouse.exitCode !== null) return;
    const gone = new Promise((r) => clickhouse!.once('exit', r));
    clickhouse.kill('SIGTERM');
    const t = setTimeout(() => clickhouse!.kill('SIGKILL'), 10_000);
    await gone;
    clearTimeout(t);
  });

  let conn = '';
  test.beforeEach(async () => {
    test.skip(missing, 'needs the clickhouse binary');
    conn = (await api.post(`/workspaces/${ws}/connections`, { name: 'live ch', kind: 'clickhouse', params: { host: '127.0.0.1', port, user: 'default', db: 'default' }, environment: 'dev', read_only: false })).id;
  });
  const query = (statement: string) => api.post(`/connections/${conn}/db/query`, { statement, confirm_write: true });
  const side = (w: Win, name: string) => w.page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name, exact: true }).click();
  const openDb = async (browser: Parameters<typeof openWindow>[0]): Promise<Win> => {
    const w = await openWindow(browser, `database/${conn}`, ws);
    await expect(w.page.locator('.schema-tree')).toBeVisible({ timeout: 30_000 });
    return w;
  };

  test('history of this connection and of all, with the socket up and down', async ({ browser }) => {
    await query('SELECT 1 AS first_marker');
    const a = await openDb(browser);
    await side(a, 'History');
    const rows = (marker: string) => a.page.locator('.hist-row, .ha-row').filter({ hasText: marker });
    await expect(rows('first_marker')).toHaveCount(1, { timeout: 30_000 });
    const case_ = (row: string, marker: string, what: string, change: () => Promise<unknown>, reopen: () => Promise<unknown>) => prove({
      row, what, a, change, reopen,
      shows: async () => (await rows(marker).count()) > 0,
      reads: async () => (await a.page.locator('.hist-row, .ha-row').allInnerTexts()).join(' | ').slice(0, 300),
    });
    await case_('B/D2', 'second_marker', 'a query over REST', () => query('SELECT 2 AS second_marker'), () => side(a, 'History'));
    await case_('B/D2, resync', 'third_marker', 'a query while the event socket was cut, then reconnected', () => a.whileCut(() => query('SELECT 3 AS third_marker'), async () => (await rows('third_marker').count()) > 0), () => side(a, 'History'));
    const all = async () => {
      await a.page.getByRole('button', { name: /^Whose history/ }).click();
      await a.page.getByRole('menuitem', { name: 'All connections' }).or(a.page.getByRole('menuitemcheckbox', { name: 'All connections' })).or(a.page.getByRole('menuitemradio', { name: 'All connections' })).first().click();
      await expect(a.page.getByTestId('db-history-all-row').first()).toBeVisible({ timeout: 30_000 });
    };
    await all();
    await case_('B/D3', 'fourth_marker', 'a query over REST', () => query('SELECT 4 AS fourth_marker'), all);
  });

  test('the schema tree follows CREATE and DROP', async ({ browser }) => {
    const table = `live_${Date.now().toString(36)}`;
    await query(`CREATE TABLE default.${table}_a (id Int32) ENGINE = MergeTree ORDER BY id`);
    const a = await openDb(browser);
    const node = (name: string) => a.page.locator('.schema-tree [role="treeitem"]').filter({ hasText: name });
    const expand = async () => {
      for (const label of ['default', 'Tables']) {
        const n = a.page.locator('.schema-tree [role="treeitem"]').filter({ hasText: new RegExp(`^\\s*${label}`) }).first();
        if ((await node(table).count()) > 0) return;
        if ((await n.count()) > 0 && (await n.getAttribute('aria-expanded')) === 'false') await n.locator('.caret').click();
        await a.page.waitForTimeout(500); // ui-guards: allow — the branch loads
      }
      await expect(node(table).first()).toBeVisible({ timeout: 30_000 });
    };
    await expect(a.page.locator('.schema-tree [role="treeitem"]').first()).toBeVisible({ timeout: 30_000 });
    await expand();
    await prove({
      row: 'B/D4, CREATE', what: 'CREATE TABLE over REST', a, reopen: expand,
      change: () => query(`CREATE TABLE default.${table}_b (id Int32) ENGINE = MergeTree ORDER BY id`),
      shows: async () => (await node(`${table}_b`).count()) > 0,
      reads: () => text(a.page.locator('.schema-tree')),
    });
    await prove({
      row: 'B/D4, DROP', what: 'DROP TABLE over REST', a, reopen: async () => { await expect(a.page.locator('.schema-tree [role="treeitem"]').first()).toBeVisible({ timeout: 30_000 }); },
      change: () => query(`DROP TABLE default.${table}_a SYNC`),
      shows: async () => (await node(`${table}_a`).count()) === 0,
      reads: () => text(a.page.locator('.schema-tree')),
    });
  });

  test('Clipboard: a copy in one window is offered in the other, and neither loses its own', async ({ browser }) => {
    const a = await openDb(browser);
    // Same browser, second window: the ring lives in the browser, not in Otto.
    const b = await a.page.context().newPage();
    await b.goto(`/#/database/${conn}`);
    const copy = async (page: Win['page'], words: string) => {
      const code = page.locator('.qe-edit .cm-content');
      await expect(code).toBeVisible({ timeout: 30_000 });
      await code.click();
      await page.keyboard.press('ControlOrMeta+A');
      await code.pressSequentially(words);
      await page.keyboard.press('Escape');
      await page.keyboard.press('ControlOrMeta+A');
      await page.keyboard.press('ControlOrMeta+C');
    };
    const offered = async (page: Win['page'], words: string) => {
      await page.locator('.qe-edit .cm-content').click();
      await page.keyboard.press('Alt+Meta+v');
      const seen = await page.getByRole('menuitem').filter({ hasText: words }).waitFor({ timeout: 1_500 }).then(() => true, () => false);
      await page.keyboard.press('Escape');
      return seen;
    };
    await copy(a.page, 'copied_in_a');
    await expect.poll(() => offered(a.page, 'copied_in_a'), { timeout: 15_000 }).toBe(true);
    await expect.poll(() => offered(b, 'copied_in_a'), { timeout: 15_000 }).toBe(true);
    await a.page.bringToFront();
    await prove({
      row: 'B/K1', what: 'a copy in a second window of the same browser', a,
      change: async () => { await copy(b, 'copied_in_b'); await a.page.bringToFront(); },
      shows: () => offered(a.page, 'copied_in_b'),
    });
    await copy(a.page, 'copied_last');
    await a.page.waitForTimeout(500); // ui-guards: allow — the ring is written
    await a.page.reload();
    await expect(a.page.locator('.qe-edit .cm-content')).toBeVisible({ timeout: 30_000 });
    for (const words of ['copied_in_a', 'copied_in_b', 'copied_last']) await expect.poll(() => offered(a.page, words), { message: words, timeout: 10_000 }).toBe(true);
  });
});
