import { expect, test, type Page } from '@playwright/test';
import { expectNoHorizontalOverflow, setDbView } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// ─────────────────────────────────────────────────────────────────────────────
// Database Explorer — JSON staged edit under repeated interruption, explicit
// concurrent-client conflict (409 Conflict + optimistic WHERE guard 0-row
// mismatch), and retry without duplicate writes.
//
// 100% mocked `/api/v1/**` responses + stubbed WebSockets: zero live databases,
// zero daemon calls, zero real writes.
// ─────────────────────────────────────────────────────────────────────────────

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);

const WORKSPACE_ID = 'ws_db_edit_interruption';
const CONN_ID = 'conn_db_edit_interruption';
const CONN_NAME = 'Order events (mock)';
const SELECT_SQL = 'SELECT id, notes FROM shop.orders';

const INITIAL_JSON = '{"event":"Created","owner":"ops","version":1}';
const EDITED_COMPACT_JSON = '{"event":"Approved","owner":"ops","version":2}';
const EDITED_FORMATTED_JSON = [
  '{',
  '  "event": "Approved",',
  '  "owner": "ops",',
  '  "version": 2',
  '}',
].join('\n');
const OTHER_CLIENT_JSON = '{"event":"ExternalUpdate","owner":"billing","version":9}';

const toBase64 = (s: string) => Buffer.from(s, 'utf8').toString('base64');

const ROOT_USER = {
  id: 'usr_e2e_root',
  username: 'root',
  display_name: 'Root',
  is_root: true,
  disabled: false,
  created_at: '2026-01-01T00:00:00Z',
};

const ORDERS_OBJECT_DETAIL = {
  name: 'orders',
  kind: 'table',
  columns: [
    { name: 'id', data_type: 'bigint', nullable: false, key: 'PRI', default: null, extra: 'auto_increment' },
    { name: 'notes', data_type: 'blob', nullable: true, key: null, default: null, extra: null },
  ],
  primary_key: ['id'],
  indexes: [{ name: 'PRIMARY', columns: ['id'], unique: true, method: 'BTREE' }],
  foreign_keys: [],
  ddl: 'CREATE TABLE `orders` (`id` BIGINT PRIMARY KEY, `notes` BLOB);',
  row_count: 2,
};

interface WriteDecision {
  status?: number;
  body: Record<string, unknown>;
  /** Optional gate that holds the write response in flight until released. */
  hold?: Promise<void>;
  /** Optional hook run right before fulfilling the write response. */
  onCommit?: (stmt: string) => void;
}

interface MockHarness {
  writes: string[];
  unexpectedMutations: string[];
  pageErrors: string[];
  selectCount: () => number;
  setServerRow0: (jsonText: string) => void;
  getServerRow0: () => string;
  queueWrite: (handler: (stmt: string, currentRow0B64: string) => WriteDecision) => void;
}

async function setupMockedDatabase(page: Page): Promise<MockHarness> {
  const writes: string[] = [];
  const unexpectedMutations: string[] = [];
  const pageErrors: string[] = [];
  let selects = 0;
  let serverRow0B64 = toBase64(INITIAL_JSON);
  const row1B64 = toBase64('{"event":"Archived","owner":"audit","version":1}');
  const writeQueue: Array<(stmt: string, currentRow0B64: string) => WriteDecision> = [];

  page.on('pageerror', (err) => pageErrors.push(err.message));

  await taskTheme(page);
  await page.setViewportSize({ width: 1350, height: 840 });
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_base', location.origin);
    localStorage.setItem('otto_token', 'mock-e2e-token');
  }, WORKSPACE_ID);

  await page.routeWebSocket(/\/(?:ws|api)\//, () => {});

  const allowedReadPosts = new Set([
    `/connections/${CONN_ID}/db/schema/children`,
    `/connections/${CONN_ID}/db/object`,
    `/connections/${CONN_ID}/db/test`,
    `/connections/${CONN_ID}/db/completion`,
    `/connections/${CONN_ID}/db/completion/refresh`,
    `/connections/${CONN_ID}/db/search-objects`,
    `/connections/${CONN_ID}/db/schema-graph`,
    `/connections/${CONN_ID}/db/cancel`,
    `/connections/${CONN_ID}/db/close`,
  ]);

  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const method = req.method().toUpperCase();
    const send = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

    let postBody: Record<string, unknown> = {};
    if (method !== 'GET' && method !== 'HEAD') {
      try {
        postBody = (req.postDataJSON() ?? {}) as Record<string, unknown>;
      } catch {
        postBody = {};
      }
    }

    // Core shell + auth + workspace endpoints (100% mocked, zero daemon calls)
    if (apiPath === '/meta') {
      return send({
        version: '0.1.0-mock',
        api_version: 1,
        needs_onboarding: false,
        network_listener: false,
        tools: [],
        providers: [],
        default_provider: null,
        model_flags: {},
        provider_models: {},
      });
    }
    if (apiPath === '/auth/me') {
      return send({ user: ROOT_USER, real_user: ROOT_USER, impersonating: false });
    }
    if (apiPath === '/auth/capabilities') {
      return send({
        capabilities: {
          connections: 'admin',
          database: 'admin',
          workspaces: 'admin',
          home: 'admin',
        },
      });
    }
    if (apiPath === '/workspaces') {
      return send([
        {
          id: WORKSPACE_ID,
          name: 'Synthetic Orders WS',
          root_path: '/synthetic/orders',
          settings: {},
          archived: false,
          created_at: '2026-01-01T00:00:00Z',
        },
      ]);
    }

    // Resource access decisions (legacy mode -> root admin can view + edit)
    const accessSingle = /^\/access\/([^/]+)\/([^/]+)\/capabilities$/.exec(apiPath);
    if (accessSingle && method === 'GET') {
      return send({
        kind: accessSingle[1],
        resource_id: decodeURIComponent(accessSingle[2]),
        child: url.searchParams.get('child') ?? undefined,
        mode: 'legacy',
        operations: {},
      });
    }
    const accessChildBatch = /^\/access\/([^/]+)\/([^/]+)\/capabilities\/batch$/.exec(apiPath);
    if (accessChildBatch && method === 'POST') {
      const children = Array.isArray(postBody.children) ? (postBody.children as string[]) : [];
      return send(
        children.map((child) => ({
          kind: accessChildBatch[1],
          resource_id: decodeURIComponent(accessChildBatch[2]),
          child,
          mode: 'legacy',
          operations: {},
        })),
      );
    }
    const accessManyBatch = /^\/access\/([^/]+)\/capabilities\/batch$/.exec(apiPath);
    if (accessManyBatch && method === 'POST') {
      const ids = Array.isArray(postBody.ids) ? (postBody.ids as string[]) : [];
      return send(
        ids.map((id) => ({
          kind: accessManyBatch[1],
          resource_id: id,
          mode: 'legacy',
          operations: {},
        })),
      );
    }

    // Connection list + sections
    if (apiPath === `/workspaces/${WORKSPACE_ID}/connections` && method === 'GET') {
      return send([
        {
          id: CONN_ID,
          workspace_id: WORKSPACE_ID,
          name: CONN_NAME,
          kind: 'mysql',
          params: { host: '127.0.0.1', port: 9, user: 'mock', db: 'shop' },
          secret_ref: null,
          first_command: null,
          section_id: null,
          environment: 'dev',
          read_only: false,
          created_by: ROOT_USER.id,
          created_at: '2026-01-01T00:00:00Z',
        },
      ]);
    }
    if (apiPath === `/workspaces/${WORKSPACE_ID}/connection-sections` && method === 'GET') {
      return send([]);
    }

    // Mocked DB Explorer engine routes
    const dbPrefix = `/connections/${CONN_ID}/db/`;
    if (apiPath.startsWith(dbPrefix)) {
      const op = apiPath.slice(dbPrefix.length);
      if (op === 'capabilities') {
        return send({
          engine: 'mysql',
          sql: true,
          joins: true,
          transactions: false,
          multi_statement: true,
          cancel: true,
          explain: true,
          default_port: 3306,
          schema_levels: ['database', 'table', 'column'],
          query_language: 'sql',
        });
      }
      if (op === 'schema') {
        return send([{ id: 'db:shop', label: 'shop', kind: 'database', has_children: true }]);
      }
      if (op === 'schema/children') {
        const path = String(postBody.path ?? '');
        if (path === 'db:shop') {
          return send([{ id: 'db:shop/folder:tables', label: 'Tables', kind: 'folder', detail: '1', has_children: true }]);
        }
        if (path === 'db:shop/folder:tables') {
          return send([{ id: 'db:shop/table:orders', label: 'orders', kind: 'table', detail: '2', has_children: true }]);
        }
        if (path === 'db:shop/table:orders') {
          return send([
            { id: 'db:shop/table:orders/column:id', label: 'id', kind: 'column', detail: 'bigint', has_children: false },
            { id: 'db:shop/table:orders/column:notes', label: 'notes', kind: 'column', detail: 'blob', has_children: false },
          ]);
        }
        return send([]);
      }
      if (op === 'object') {
        if (postBody.path === 'db:shop/table:orders') return send(ORDERS_OBJECT_DETAIL);
        return send({ message: 'not found' }, 404);
      }
      if (op === 'test') {
        return send({ ok: true, latency_ms: 2, message: 'ok', server_version: '8.0.36-mock' });
      }
      if (op === 'completion') return send({ items: [] });
      if (op === 'completion/refresh' || op === 'close') return send({});
      if (op === 'cancel') return send({ status: 'not_running' });
      if (op === 'search-objects') return send({ hits: [], truncated: false, scanned: 1, supported: true });
      if (op === 'schema-graph') return send({ schema: 'shop', tables: [], edges: [], relationships: true, truncated: false });
      if (op === 'history' || op === 'saved-queries' || op === 'dashboards' || op === 'widgets') return send([]);

      if (op === 'query' && method === 'POST') {
        const stmt = String(postBody.statement ?? '').trim();
        if (/^SELECT\b/i.test(stmt)) {
          selects += 1;
          return send({
            columns: [
              { name: 'id', type_hint: 'BIGINT' },
              { name: 'notes', type_hint: 'BLOB', binary: true },
            ],
            rows: [
              [1, serverRow0B64],
              [2, row1B64],
            ],
            stats: { duration_ms: 2, row_count: 2 },
            truncated: false,
          });
        }

        // Write statement (UPDATE / DELETE / INSERT / etc.)
        writes.push(stmt);
        const handler = writeQueue.shift();
        if (!handler) {
          unexpectedMutations.push(`UNQUEUED WRITE: ${stmt}`);
          return send({ message: 'Unexpected write statement in test mock' }, 500);
        }
        const decision = handler(stmt, serverRow0B64);
        if (decision.hold) await decision.hold;
        decision.onCommit?.(stmt);
        return send(decision.body, decision.status ?? 200);
      }
    }

    // Track any unexpected non-GET mutation outside read-only DB/access POSTs
    if (method !== 'GET' && method !== 'HEAD' && !allowedReadPosts.has(apiPath)) {
      unexpectedMutations.push(`${method} ${apiPath}`);
      return send({ error: 'unexpected mutation' }, 500);
    }

    if (apiPath === '/machine/status') {
      return send({
        load1: 1.2,
        cores: 8,
        load_per_core: 0.15,
        memory_pressure: 'normal',
        swap_used_bytes: 0,
        ram_bytes: 32 * 1024 ** 3,
        admission_enabled: true,
        max_load_per_core: 1.5,
        max_wait_secs: 300,
        background_live: 0,
        background_max_live: 6,
        pressure_floor: 3,
        agents_live: 0,
        busy: false,
        busy_reason: null,
        admission: null,
        queued: [],
        disk_free_bytes: 120 * 1024 ** 3,
        low_disk_gb: 10,
        low_disk: false,
      });
    }

    // Default read-only shell/home/background GETs return harmless empty payloads
    if (apiPath.includes('/home') || apiPath.includes('/summary')) {
      return send({});
    }
    return send([]);
  });

  return {
    writes,
    unexpectedMutations,
    pageErrors,
    selectCount: () => selects,
    setServerRow0: (jsonText: string) => {
      serverRow0B64 = toBase64(jsonText);
    },
    getServerRow0: () => Buffer.from(serverRow0B64, 'base64').toString('utf8'),
    queueWrite: (handler) => {
      writeQueue.push(handler);
    },
  };
}

async function openOrdersGrid(page: Page) {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 35_000 });
  const connRow = page.locator(`.conn-list [data-connection-id="${CONN_ID}"] .tr-title`, { hasText: CONN_NAME });
  await expect(connRow).toBeVisible({ timeout: 15_000 });
  await connRow.dblclick();

  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible({ timeout: 15_000 });
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(SELECT_SQL);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();

  const cell0 = page.locator('.grid td[data-r="0"][data-c="1"]').first();
  await expect(cell0).toBeVisible({ timeout: 15_000 });
  await expect(cell0).toContainText('Created');
  // Editability probe resolved (PK `id` present -> row-select checkboxes appear).
  await expect(page.locator('.grid tbody input.sel-box').first()).toBeVisible({ timeout: 15_000 });

  const viewer = page.getByRole('dialog').filter({ has: page.locator('.cell-viewer') });
  const pendingBar = page.getByTestId('pending-edits-bar');
  const reviewDialog = page.getByRole('dialog').filter({ has: page.locator('.review-modal') });
  const reviewSql = reviewDialog.locator('.review-sql');
  return { cell0, viewer, pendingBar, reviewDialog, reviewSql };
}

async function editFormatAndStageRow0(
  page: Page,
  cell0: ReturnType<Page['locator']>,
  viewer: ReturnType<Page['locator']>,
  pendingBar: ReturnType<Page['locator']>,
) {
  await cell0.dblclick();
  await expect(viewer).toBeVisible();
  await viewer.getByRole('button', { name: 'Edit', exact: true }).click();

  const draft = viewer.getByRole('textbox', { name: 'Cell value' });
  await expect(draft).toBeVisible();
  await draft.fill(EDITED_COMPACT_JSON);

  const formatBtn = viewer.getByRole('button', { name: 'Format JSON', exact: true });
  await expect(formatBtn).toBeVisible();
  await formatBtn.click();
  await expect(draft).toHaveValue(EDITED_FORMATTED_JSON);

  await viewer.getByRole('button', { name: 'Stage change', exact: true }).click();
  await expect(viewer).toBeHidden();
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');
  await expect(cell0).toContainText('Approved');
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

test('JSON staged edit survives repeated interruptions, surfaces 409 Conflict, and retries once without duplicate writes', async ({ page }) => {
  const mock = await setupMockedDatabase(page);
  const { cell0, viewer, pendingBar, reviewDialog, reviewSql } = await openOrdersGrid(page);

  // 1. Open JSON cell, edit, Format JSON, Stage change.
  await editFormatAndStageRow0(page, cell0, viewer, pendingBar);
  expect(mock.writes).toHaveLength(0);
  await taskEvidence(page, 'db-edit-staged');

  // 2. Repeated interruptions while the staged edit is pending:
  //    (a) Open a second query tab and switch back to Query 1.
  await page.getByRole('button', { name: 'New query tab' }).click();
  await expect(pendingBar).toHaveCount(0);
  const tab1 = page.locator('.qe-tabs [role="tab"]').first();
  await tab1.click();
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');
  await expect(cell0).toContainText('Approved');

  //    (b) Switch workbench view to Structure (unmounts ResultsGrid) and back to Query.
  await setDbView(page, 'Structure');
  await expect(page.locator('.qe-edit')).toHaveCount(0);
  await setDbView(page, 'Query');
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');
  await expect(cell0).toContainText('Approved');

  //    (c) Navigate away to Home (#/home) and return to Database (#/database).
  await page.evaluate(() => {
    window.location.hash = '#/home';
  });
  await expect(page).toHaveURL(/#\/home/);
  await expect(pendingBar).toHaveCount(0);
  await page.evaluate(() => {
    window.location.hash = '#/database';
  });
  await expect(page).toHaveURL(/#\/database/);
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');
  await expect(cell0).toContainText('Approved');

  //    (d) Open Review & apply, inspect generated SQL, then Cancel; open/close CellViewer.
  await pendingBar.getByRole('button', { name: 'Review & apply', exact: true }).click();
  await expect(reviewDialog).toBeVisible();
  const expectedUpdateSql =
    `UPDATE \`shop\`.\`orders\` SET \`notes\` = FROM_BASE64('${toBase64(EDITED_FORMATTED_JSON)}') ` +
    `WHERE \`id\` = 1 AND \`notes\` = FROM_BASE64('${toBase64(INITIAL_JSON)}');`;
  await expect(reviewSql).toHaveValue(expectedUpdateSql);
  await reviewDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(reviewDialog).toBeHidden();
  await expect(pendingBar).toContainText('1 pending change on 1 row');

  await cell0.dblclick();
  await expect(viewer).toBeVisible();
  await expect(viewer).toContainText('Pending change');
  await expect(viewer.locator('pre')).toContainText('"event": "Approved"');
  await page.keyboard.press('Escape');
  await expect(viewer).toBeHidden();

  // Zero writes must have fired across all interruptions.
  expect(mock.writes, 'no writes during repeated interruptions').toHaveLength(0);
  await expectNoHorizontalOverflow(page);

  // 3. Explicit 409 Conflict from another client on Review & apply.
  mock.queueWrite(() => ({
    status: 409,
    body: {
      code: 'conflict',
      message: 'conflict: Row id=1 was updated by another client',
    },
  }));

  await pendingBar.getByRole('button', { name: 'Review & apply', exact: true }).click();
  await expect(reviewDialog).toBeVisible();
  const runBtn = reviewDialog.getByRole('button', { name: 'Run', exact: true });
  await runBtn.click();

  // Conflict error alert is clearly displayed; modal stays open for retry; write count = 1.
  const conflictToast = page.locator('.toast.error[role="alert"]').filter({ hasText: 'Row id=1 was updated by another client' });
  await expect(conflictToast).toBeVisible();
  await expect(conflictToast).toContainText('Couldn’t run the statement');
  await expect(reviewDialog).toBeVisible();
  await expect(reviewSql).toHaveValue(expectedUpdateSql);
  await expect(runBtn).toBeEnabled();
  expect(mock.writes, 'exactly 1 write attempt for the 409 conflict').toHaveLength(1);
  await taskEvidence(page, 'db-edit-409-conflict');

  // Verify the staged edit was NOT silently dropped or duplicated behind the modal.
  await reviewDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(reviewDialog).toBeHidden();
  // Dismiss the bottom-right conflict toast so it cannot occlude the pending-bar action button.
  if (await conflictToast.isVisible()) {
    await conflictToast.getByRole('button', { name: 'Dismiss', exact: true }).click();
    await expect(conflictToast).toHaveCount(0);
  }
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');
  expect(mock.writes).toHaveLength(1);

  // 4. Retry with held in-flight response to prove no duplicate writes can fire.
  const gate = deferred();
  const selectsBeforeRetry = mock.selectCount();
  mock.queueWrite((stmt) => ({
    status: 200,
    hold: gate.promise,
    body: {
      columns: [],
      rows: [],
      rows_affected: 1,
      stats: { duration_ms: 3, row_count: 0 },
      truncated: false,
    },
    onCommit: () => {
      const m = /SET `notes` = FROM_BASE64\('([^']*)'\)/.exec(stmt);
      if (m) mock.setServerRow0(Buffer.from(m[1], 'base64').toString('utf8'));
    },
  }));

  await pendingBar.getByRole('button', { name: 'Review & apply', exact: true }).click();
  await expect(reviewDialog).toBeVisible();
  await expect(reviewSql).toHaveValue(expectedUpdateSql);

  // Trigger Run once; while in flight, button becomes disabled ("Running…"),
  // Cancel & textarea disable, and pressing ⌘⏎ or clicking again cannot fire a second write.
  await reviewDialog.getByRole('button', { name: 'Run', exact: true }).click();
  await expect.poll(() => mock.writes.length).toBe(2);

  const runningBtn = reviewDialog.getByRole('button', { name: 'Running…', exact: true });
  await expect(runningBtn).toBeVisible();
  await expect(runningBtn).toBeDisabled();
  await expect(reviewDialog.getByRole('button', { name: 'Cancel', exact: true })).toBeDisabled();
  await expect(reviewSql).toBeDisabled();

  // Attempt duplicate submissions while in flight (keyboard shortcut + forced click on disabled button).
  await reviewDialog.press('ControlOrMeta+Enter');
  await runningBtn.click({ force: true });
  await page.evaluate(() => new Promise(requestAnimationFrame));
  expect(mock.writes, 'in-flight guard must block duplicate writes').toHaveLength(2);

  // Release the retry response and verify clean final state.
  gate.resolve();
  await expect(reviewDialog).toBeHidden();
  await expect(pendingBar).toHaveCount(0);
  await expect.poll(() => mock.selectCount()).toBeGreaterThan(selectsBeforeRetry);
  await expect(cell0).toContainText('Approved');
  expect(mock.getServerRow0()).toBe(EDITED_FORMATTED_JSON);
  expect(mock.writes, 'exact total writes: 1 conflict + 1 retry').toHaveLength(2);

  // Reopen the committed cell and verify formatted JSON persisted cleanly.
  await cell0.dblclick();
  await expect(viewer).toBeVisible();
  await expect(viewer).not.toContainText('Pending change');
  await expect(viewer.locator('pre')).toContainText('"event": "Approved"');
  await expect(viewer.locator('pre')).toContainText('"version": 2');
  await page.keyboard.press('Escape');
  await expect(viewer).toBeHidden();

  await taskEvidence(page, 'db-edit-committed');
  expect(mock.unexpectedMutations, 'zero unexpected mutations').toEqual([]);
  expect(mock.pageErrors, 'zero pageerrors').toEqual([]);
  await expectNoHorizontalOverflow(page);
});

test('optimistic WHERE guard conflict (rows_affected: 0) keeps draft, refreshes row, and retries cleanly', async ({ page }) => {
  const mock = await setupMockedDatabase(page);
  const { cell0, viewer, pendingBar, reviewDialog, reviewSql } = await openOrdersGrid(page);

  await editFormatAndStageRow0(page, cell0, viewer, pendingBar);
  expect(mock.writes).toHaveLength(0);

  // Another client updates row id=1 before our apply runs.
  mock.setServerRow0(OTHER_CLIENT_JSON);

  // First apply: our UPDATE checks WHERE notes = FROM_BASE64(<stale INITIAL_JSON>),
  // so the server matches 0 rows (optimistic concurrency conflict).
  mock.queueWrite((stmt, currentRow0B64) => {
    const whereMatch = /WHERE `id` = 1 AND `notes` = FROM_BASE64\('([^']*)'\)/.exec(stmt);
    const matched = whereMatch?.[1] === currentRow0B64 ? 1 : 0;
    return {
      status: 200,
      body: {
        columns: [],
        rows: [],
        rows_affected: matched,
        stats: { duration_ms: 2, row_count: 0 },
        truncated: false,
      },
    };
  });

  await pendingBar.getByRole('button', { name: 'Review & apply', exact: true }).click();
  await expect(reviewDialog).toBeVisible();
  await reviewDialog.getByRole('button', { name: 'Run', exact: true }).click();

  // ReviewModal stays open with inline role="alert" explaining the concurrent change.
  const reviewError = reviewDialog.locator('.review-error.shown[role="alert"]');
  await expect(reviewError).toBeVisible();
  await expect(reviewError).toContainText('did not match any row');
  await expect(reviewError).toContainText('changed since this result loaded');
  await expect(reviewError).toContainText('draft is kept and still pending');
  expect(mock.writes, 'exactly 1 write attempt on 0-row conflict').toHaveLength(1);
  expect(mock.getServerRow0(), 'other client row was not overwritten').toBe(OTHER_CLIENT_JSON);
  await taskEvidence(page, 'db-edit-unmatched-conflict');

  // Cancel modal: staged draft is preserved (not dropped, not duplicated).
  await reviewDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(reviewDialog).toBeHidden();
  const unmatchedToast = page.locator('.toast.error[role="alert"]').filter({ hasText: 'Did not match any row' });
  if (await unmatchedToast.isVisible()) {
    await unmatchedToast.getByRole('button', { name: 'Dismiss', exact: true }).click();
    await expect(unmatchedToast).toHaveCount(0);
  }
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');

  // Re-run the same SELECT to refresh the loaded baseline from the other client's update;
  // pending-carry re-attaches the staged draft by PK so Review & apply now uses the fresh WHERE guard.
  const selectsBeforeRefresh = mock.selectCount();
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect.poll(() => mock.selectCount()).toBeGreaterThan(selectsBeforeRefresh);
  await expect(pendingBar).toBeVisible();
  await expect(pendingBar).toContainText('1 pending change on 1 row');

  // Second apply: WHERE guard now carries OTHER_CLIENT_JSON, so the write matches 1 row and commits.
  mock.queueWrite((stmt, currentRow0B64) => {
    const whereMatch = /WHERE `id` = 1 AND `notes` = FROM_BASE64\('([^']*)'\)/.exec(stmt);
    const setMatch = /SET `notes` = FROM_BASE64\('([^']*)'\)/.exec(stmt);
    const matched = whereMatch?.[1] === currentRow0B64 ? 1 : 0;
    return {
      status: 200,
      body: {
        columns: [],
        rows: [],
        rows_affected: matched,
        stats: { duration_ms: 2, row_count: 0 },
        truncated: false,
      },
      onCommit: () => {
        if (matched === 1 && setMatch) {
          mock.setServerRow0(Buffer.from(setMatch[1], 'base64').toString('utf8'));
        }
      },
    };
  });

  await pendingBar.getByRole('button', { name: 'Review & apply', exact: true }).click();
  await expect(reviewDialog).toBeVisible();
  const refreshedUpdateSql =
    `UPDATE \`shop\`.\`orders\` SET \`notes\` = FROM_BASE64('${toBase64(EDITED_FORMATTED_JSON)}') ` +
    `WHERE \`id\` = 1 AND \`notes\` = FROM_BASE64('${toBase64(OTHER_CLIENT_JSON)}');`;
  await expect(reviewSql).toHaveValue(refreshedUpdateSql);

  await reviewDialog.getByRole('button', { name: 'Run', exact: true }).click();
  await expect(reviewDialog).toBeHidden();
  await expect(pendingBar).toHaveCount(0);
  await expect(cell0).toContainText('Approved');

  expect(mock.getServerRow0()).toBe(EDITED_FORMATTED_JSON);
  expect(mock.writes, 'exact total writes: 1 unmatched conflict + 1 refreshed retry').toHaveLength(2);
  expect(mock.unexpectedMutations, 'zero unexpected mutations').toEqual([]);
  expect(mock.pageErrors, 'zero pageerrors').toEqual([]);
  await expectNoHorizontalOverflow(page);
});
