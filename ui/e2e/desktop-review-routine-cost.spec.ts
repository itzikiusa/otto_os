// I15: the ordinary saved-report review journey — open, search, group,
// filter, export, compare — measured per step on the isolated daemon with
// 1,000 synthetic, harmless saved lint-style rows. No scanner, no model, no
// remote call. The optional agent draft ("AI Audit") is a separate, visible
// step that only fills the composer and is cleared without sending.
import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const ROWS = 1_000;
// Daemon routes that start or drive an agent / model turn.
const AGENTISH = /^\/api\/v1\/(?:sessions|threads|runtime-sessions|orchestrator|assist|agents?|ide\/agent|llm|models?|insights|improve|product\/[^/]+\/(?:analy|chat|rewrite))|\/assist\b|\/agent\b/;
type Req = { method: string; path: string; host: string; protocol: string; url: string };
type Step = { step: string; ms: number; requests: number; modules: number; api: number; security: number; background: number; agentReads: number; modelInvocations: number; external: number; sockets: number; heapMiB: number | null; paths: string[] };

test('ordinary review journey: per-step requests, time and heap; zero model invocations; the optional draft is separate and cancellable', async ({ page }, info) => {
  test.setTimeout(180_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Routine review ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, ROWS);
    const imported = await saveReport(ctx, project, report(ROWS));
    expect(imported.counts).toMatchObject({ received: ROWS, saved: ROWS });

    let log: Req[] = [];
    let sockets = 0;
    page.on('request', (r) => { const u = new URL(r.url()); log.push({ method: r.method(), path: u.pathname, host: u.hostname, protocol: u.protocol, url: r.url().slice(0, 120) }); });
    page.on('websocket', () => { sockets++; });
    const cdp = info.project.name.includes('webkit') ? null : await page.context().newCDPSession(page);
    if (cdp) await cdp.send('Performance.enable');
    const heap = async () => {
      if (!cdp) return null; // WebKit exposes no heap metric to the test.
      const { metrics } = await cdp.send('Performance.getMetrics') as { metrics: { name: string; value: number }[] };
      return Math.round((metrics.find((m) => m.name === 'JSHeapUsedSize')?.value ?? 0) / 1048576 * 10) / 10;
    };
    const steps: Step[] = [];
    const step = async (label: string, fn: () => Promise<void>) => {
      log = []; sockets = 0;
      const t = Date.now();
      await fn();
      const ms = Date.now() - t;
      // blob:/data: reads stay inside the page (WebKit reports them as requests).
      const net = log.filter((r) => r.protocol === 'http:' || r.protocol === 'https:' || r.protocol === 'ws:' || r.protocol === 'wss:');
      const local = net.filter((r) => ['127.0.0.1', 'localhost', '::1', '[::1]'].includes(r.host));
      const s: Step = {
        step: label, ms, requests: net.length,
        modules: local.filter((r) => !r.path.startsWith('/api/')).length,
        api: local.filter((r) => r.path.startsWith('/api/v1/')).length,
        security: local.filter((r) => r.path.startsWith('/api/v1/') && r.path.includes('/security')).length,
        background: local.filter((r) => r.path.startsWith('/api/v1/') && !r.path.includes('/security') && !AGENTISH.test(r.path)).length,
        agentReads: local.filter((r) => AGENTISH.test(r.path) && r.method === 'GET').length,
        modelInvocations: local.filter((r) => AGENTISH.test(r.path) && r.method !== 'GET').length,
        external: net.length - local.length, sockets, heapMiB: await heap(),
        paths: [...new Set(local.filter((r) => r.path.startsWith('/api/v1/')).map((r) => r.method + ' ' + r.path.replace(/[0-9A-Z]{26}|[0-9a-f-]{36}/g, ':id')))].sort(),
      };
      steps.push(s);
      expect(s.modelInvocations, label + ': model invocations').toBe(0);
      expect(s.external, label + ': external requests ' + JSON.stringify(net.filter((r) => !local.includes(r)).map((r) => r.url))).toBe(0);
    };

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    const groups = page.getByTestId('security-finding-group');
    const search = page.getByRole('searchbox', { name: 'Search findings' });
    await step('open saved report', async () => {
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(groups.first()).toBeVisible({ timeout: 30_000 });
    });
    await step('search one rule', async () => {
      await search.fill('sample-01000');
      await expect(groups).toHaveCount(1);
    });
    await step('clear search', async () => {
      await search.fill('');
      await expect.poll(() => groups.count()).toBeGreaterThan(1);
    });
    await step('group: flat list', async () => {
      await page.getByRole('combobox', { name: 'Group findings by' }).selectOption('flat');
      await expect(groups.first()).toBeVisible();
    });
    await step('group: by rule', async () => {
      await page.getByRole('combobox', { name: 'Group findings by' }).selectOption('issue');
      await expect(groups.first()).toBeVisible();
    });
    await step('filter: category pill on/off', async () => {
      const pill = page.getByTestId('security-category-pills').getByRole('button').nth(1);
      await pill.click();
      await pill.click();
      await expect(groups.first()).toBeVisible();
    });
    const menu = async (label: string) => {
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      await page.getByText(label, { exact: true }).click();
    };
    let sarifPath = '';
    await step('export SARIF', async () => {
      const dl = page.waitForEvent('download');
      await menu('Export SARIF');
      sarifPath = info.outputPath('export.sarif');
      await (await dl).saveAs(sarifPath);
    });
    await step('export review counts', async () => {
      const dl = page.waitForEvent('download');
      await menu('Export review counts (JSON)');
      const file = info.outputPath('counts.json');
      await (await dl).saveAs(file);
      expect(JSON.parse(readFileSync(file, 'utf8'))).toMatchObject({ total: ROWS, open: ROWS });
    });
    await step('compare with the exported file', async () => {
      await menu('Compare with SARIF…');
      const modal = page.getByRole('dialog', { name: 'Compare reports' });
      await modal.getByLabel('Report file').setInputFiles(sarifPath);
      await expect(modal).toContainText(/1,?000 saved · 1,?000 in file/);
      await expect(modal.getByRole('button', { name: /^Matched \(/ })).toBeVisible();
    });
    // Evidence outside the timed steps.
    await expect(page.getByText(/^Exported (SARIF report|review counts)$/)).toHaveCount(0);
    await taskEvidence(page, 'compare', true);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog', { name: 'Compare reports' })).toBeHidden();
    await taskEvidence(page, 'report-after-routine', true);
    // Optional generated work: a separate visible action that only drafts.
    const composer = page.getByTestId('ide-agent-composer');
    await step('optional: AI Audit draft (not sent)', async () => {
      await page.getByRole('button', { name: 'AI audit', exact: true }).click();
      await expect(composer).toBeVisible({ timeout: 20_000 });
      await expect(composer).toHaveValue(/security-audit/);
      await expect(page.getByText(/^Exported (SARIF report|review counts)$/)).toHaveCount(0);
    });
    await taskEvidence(page, 'draft-not-sent');
    await step('optional: cancel the draft', async () => {
      await composer.fill('');
      await expect(composer).toHaveValue('');
    });

    const routine = steps.filter((s) => !s.step.startsWith('optional'));
    const total = (k: keyof Step) => routine.reduce((a, s) => a + (s[k] as number), 0);
    const summary = {
      engine: info.project.name, rows: ROWS, synthetic: true,
      routine: { modelInvocations: total('modelInvocations'), external: total('external'), requests: total('requests'), apiRequests: total('api'), securityRequests: total('security'), ms: total('ms') },
      steps,
      notes: 'ms = wall time of the UI action until its assertion holds (includes Playwright overhead). requests = every http(s)/ws request in the step; modules = Vite/UI asset loads; api = daemon calls; security = daemon /security calls; background = other daemon calls (polling, IDE watchers); agentReads = GETs of agent/session lists; modelInvocations = non-GET calls to agent/session/model routes. heapMiB = Chromium JSHeapUsedSize after the step; WebKit: not measurable.',
    };
    writeFileSync(info.outputPath('routine-cost.json'), JSON.stringify(summary, null, 2));
    await info.attach('routine-cost', { body: JSON.stringify(summary, null, 2), contentType: 'application/json' });
    expect(summary.routine.modelInvocations).toBe(0);
  } finally {
    await ctx.dispose();
  }
});
