// Full end-to-end test for "Connections MCP": every agent session can discover
// the user's DB connections and run READ-ONLY queries via the first-party `otto`
// MCP server. This spec exercises the real wiring, not mocks:
//
//   1. A Muse session writes the workspace `.mcp.json` with the `otto`
//      server (proves the server is attached to a session).
//   2. We spawn the REAL `ottod mcp-tools` subprocess with a shell session's identity and
//      speak JSON-RPC over stdio: initialize → tools/list → tools/call.
//   3. Against a REAL Redis (seeded by the harness): otto_list_connections returns
//      the connection, otto_db_query returns real rows, and a write is REFUSED.
//   4. The /db/mcp-query HTTP endpoint rejects a write with 403 `mcp_read_only`.
//   5. The settings UI shows the Connections MCP toggle.
//
// Runs once (gated to a single Playwright project) so it spins exactly one Redis.

import { test, expect } from '@playwright/test';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedRedis } from './seed';
import { McpStdio, withMcpSession } from './mcp-session-fixture';

test.beforeEach(({}, testInfo) => {
  // The DB-driving part spins a real Redis on a fixed port; run it under exactly
  // one project so we don't launch five Redis servers in parallel.
  test.skip(testInfo.project.name !== 'iphone-portrait', 'connections-mcp runs once');
});

test('Connections MCP: real otto MCP server queries a live DB read-only', async ({ page }, testInfo) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();

  // A workspace with a known on-disk root so we can read its `.mcp.json`.
  const root = mkdtempSync(join(tmpdir(), 'otto-cmcp-ws-'));
  const wsRes = await ctx.post(`${base}/api/v1/workspaces`, {
    data: { name: 'Connections MCP E2E', root_path: root },
  });
  expect(wsRes.ok(), `create workspace → ${wsRes.status()}`).toBeTruthy();
  const wsId = (await wsRes.json()).id as string;

  // A real Redis + a redis connection (skips the live-query asserts if the host
  // has no redis-server). Port keyed off the E2E slot + worker so parallel runs
  // (other agents / projects) never collide.
  const redisPort =
    6400 + Number(process.env.OTTO_E2E_SLOT ?? '0') * 4 + (testInfo.workerIndex ?? 0);
  const redis = await seedRedis(ctx, base, wsId, redisPort);

  try {
    await withMcpSession(ctx, base, wsId, root, async (mcp) => {
      const listed = await mcp.request('tools/list');
      const names = ((listed.result as { tools: { name: string }[] }).tools ?? []).map((t) => t.name);
      for (const t of [
        'otto_list_connections',
        'otto_db_schema',
        'otto_db_children',
        'otto_db_object',
        'otto_db_query',
      ]) {
        expect(names, `tools/list must advertise ${t}`).toContain(t);
      }

      if (redis) {
        // Discovery: the seeded redis connection is listed.
        const lc = await mcp.request('tools/call', {
          name: 'otto_list_connections',
          arguments: {},
        });
        expect(McpStdio.isError(lc)).toBeFalsy();
        const conns = (McpStdio.toolJson(lc) as { connections: { id: string; kind: string }[] })
          .connections;
        expect(conns.map((c) => c.id)).toContain(redis.connId);

        // Read: a real value comes back from the live Redis.
        const q = await mcp.request('tools/call', {
          name: 'otto_db_query',
          arguments: { connection_id: redis.connId, statement: 'GET e2e:key:0' },
        });
        expect(McpStdio.isError(q), `read query errored: ${McpStdio.rawText(q)}`).toBeFalsy();
        expect(McpStdio.rawText(q)).toContain('value-0');

        // Write: refused server-side (read-only enforcement over the real engine).
        const w = await mcp.request('tools/call', {
          name: 'otto_db_query',
          arguments: { connection_id: redis.connId, statement: 'SET e2e:key:0 HACKED' },
        });
        expect(McpStdio.isError(w), 'a write over MCP must be reported as an error').toBeTruthy();
        expect(McpStdio.rawText(w).toLowerCase()).toContain('mcp_read_only');

        // And the write truly did NOT take effect.
        const after = await mcp.request('tools/call', {
          name: 'otto_db_query',
          arguments: { connection_id: redis.connId, statement: 'GET e2e:key:0' },
        });
        expect(McpStdio.rawText(after)).toContain('value-0');
        // eslint-disable-next-line no-console
        console.log('[cmcp] live Redis: read OK, write refused, value intact ✓');
      } else {
        // eslint-disable-next-line no-console
        console.log('[cmcp] redis-server not available — skipped live-query asserts');
      }
    });
  } finally {
    redis?.proc.kill('SIGKILL');
  }

  // ---- (4) HTTP endpoint refuses a write with 403 mcp_read_only ------------
  const conn = await ctx.post(`${base}/api/v1/workspaces/${wsId}/connections`, {
    data: {
      name: 'cmcp-mysql-guard',
      kind: 'mysql',
      params: { host: '127.0.0.1', port: 1, user: 'x', db: 'x' },
      secret: null,
      environment: 'dev',
      read_only: false,
    },
  });
  const connId = (await conn.json()).id as string;
  const drop = await ctx.post(`${base}/api/v1/connections/${connId}/db/mcp-query`, {
    data: { statement: 'DROP TABLE t' },
  });
  expect(drop.status(), 'a write must be rejected before connecting').toBe(403);
  expect(((await drop.json()) as { message: string }).message).toContain('mcp_read_only');

  // A read passes the gate (then fails at connect — but NOT with a 403/read-only).
  let selStatus = -1;
  try {
    const sel = await ctx.post(`${base}/api/v1/connections/${connId}/db/mcp-query`, {
      data: { statement: 'SELECT 1' },
      timeout: 8_000,
    });
    selStatus = sel.status();
  } catch {
    selStatus = -1; // still connecting after 8s ⇒ it passed the read-only gate
  }
  expect(selStatus, 'a SELECT must not be refused as a write').not.toBe(403);

  // ---- (5) the UI shows the toggle -----------------------------------------
  // Settings ▸ MCP servers moved to the MCP Control Plane: the old link lands
  // on its Servers page, and the per-workspace `otto` toggle is "Attach to
  // sessions" on the Tools page (one copy).
  await page.goto('/#/settings/mcp-servers');
  await expect.poll(() => page.evaluate(() => location.hash), { timeout: 30_000 }).toBe('#/mcp/servers');
  // The page reopens on the section last used (another spec may have left it
  // on External servers), so open the Tools section first.
  await page.goto('/#/mcp');
  await page.getByRole('tablist', { name: 'MCP sections' }).getByRole('tab', { name: 'Tools' }).click();
  await page.getByTestId('mcp-access-summary').click();
  await expect(page.locator('input[data-testid="mcp-session-attach"]')).toBeVisible({ timeout: 30_000 });
});
