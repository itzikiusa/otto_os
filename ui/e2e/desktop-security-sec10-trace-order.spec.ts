import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types/ide-security';
import { expectNoHorizontalOverflow } from './helpers';
import { openReviewProject } from './reviewProject';
import { apiCtx, tempDir } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

// SEC10 follow-up: presentation and export only. Every trace here is a supplied
// synthetic record; nothing is scanned. Step N always points at line N, so the
// line number is the ordinal and any reordering shows up as a mismatch.
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const FILE = 'src/flow.ts';
type Step = { root_index?: number | null; path: string; line: number; symbol?: string };
type Project = { id: string; name: string; roots: string[]; security: string };

function makeRoots(names: string[]): string[] {
  const base = realpathSync(tempDir('otto-e2e-sec10-'));
  return names.map((name) => {
    const root = join(base, name);
    mkdirSync(join(root, 'src'), { recursive: true });
    const tag = name.split('-')[0].toUpperCase();
    writeFileSync(join(root, FILE), Array.from({ length: 130 }, (_, i) => `export const ${tag}_LINE_${i + 1} = ${i + 1};`).join('\n') + '\n');
    return root;
  });
}

async function upsert(ctx: APIRequestContext, base: string, p: { id?: string; name: string }, folders: string[]) {
  const res = await ctx.post(`${base}/api/v1/ide/projects`, { data: { ...(p.id ? { id: p.id } : {}), name: p.name, primary_root: folders[0], folders, pinned: true } });
  await expect(res).toBeOK();
  return (await res.json()).project as { id: string; folders?: string[] };
}

// Remove a folder the way the IDE does: drop it from the project and detach it from the primary root's environment.
async function removeFolder(ctx: APIRequestContext, base: string, p: { id: string; name: string; security: string }, folder: string, remaining: string[]) {
  await upsert(ctx, base, p, remaining);
  const q = new URLSearchParams({ kind: 'local', root: remaining[0], folder_path: folder });
  await expect(await ctx.delete(`${base}/api/v1/ide/projects/folders?${q}`)).toBeOK();
  await expect.poll(async () => ((await (await ctx.get(p.security)).json()) as ProjectScans).roots).toEqual(remaining);
}

async function newProject(ctx: APIRequestContext, base: string, roots: string[]): Promise<Project> {
  const name = `SEC10 trace order ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 5)}`;
  const { id } = await upsert(ctx, base, { name }, roots);
  return { id, name, roots, security: `${base}/api/v1/ide/projects/${id}/security` };
}

// One SARIF result whose single thread lists `count` locations; step i (1-based)
// sits in root (i - 1) % roots and on line i.
function sarif(count: number, roots: number) {
  const locations = Array.from({ length: count }, (_, i) => ({ location: { physicalLocation: {
    artifactLocation: { uri: FILE, uriBaseId: `ROOT_${i % roots}` }, region: { startLine: i + 1 } } } }));
  return { version: '2.1.0', runs: [{ tool: { driver: { name: 'fixture-trace', version: '1.0.0' } }, results: [{
    ruleId: 'sec10-trace', level: 'error', message: { text: 'Synthetic ordered trace' },
    locations: [{ physicalLocation: { artifactLocation: { uri: FILE, uriBaseId: 'ROOT_0' }, region: { startLine: 1 } } }],
    codeFlows: [{ threadFlows: [{ locations }] }],
  }] }] };
}

async function importSarif(ctx: APIRequestContext, p: Project, body: unknown) {
  const res = await ctx.post(`${p.security}/manage`, { data: { action: 'import_sarif', sarif: body } });
  await expect(res).toBeOK();
  const scanId: string = (await res.json()).scan_id;
  const detail = await (await ctx.get(`${p.security}/scans/${scanId}`)).json() as SecurityScanDetail;
  return { scanId, detail };
}

// Absolute root + line for each saved step, resolved against the scan's own roots.
function resolved(detail: SecurityScanDetail) {
  const f = detail.findings[0];
  return (f.reachability?.steps ?? []).map((s) => ({ root: s.root_index == null ? f.root : detail.scan.scanned_roots?.[s.root_index] ?? null, path: s.path, line: s.line }));
}

function exportedSites(sarifDoc: any) {
  const item = sarifDoc.runs[0].results[0];
  return {
    item,
    sites: (item.codeFlows?.[0]?.threadFlows?.[0]?.locations ?? []).map((l: any) => ({
      base: l.location.physicalLocation.artifactLocation.uriBaseId as string,
      uri: l.location.physicalLocation.artifactLocation.uri as string,
      line: l.location.physicalLocation.region.startLine as number,
    })),
  };
}

test('SEC10 saved export: ordered cross-repository trace survives export, folder reorder and re-import; a removed root is never reassigned', async () => {
  const { ctx, base } = await apiCtx();
  try {
    const roots = makeRoots(['alpha-service', 'beta-service', 'gamma-service']);
    const p = await newProject(ctx, base, roots);
    const lines = (n: number) => Array.from({ length: n }, (_, i) => i + 1);

    // The entire supplied 60-step thread must round-trip, including root identities.
    const full = await importSarif(ctx, p, sarif(60, 3));
    const saved = full.detail.findings[0].reachability!;
    expect(saved).toMatchObject({ state: 'flow_reported', truncated: false });
    expect(saved.steps.map((s) => s.line)).toEqual(lines(60));
    const original = resolved(full.detail);
    expect(original.map((s) => s.root)).toEqual(lines(60).map((i) => roots[(i - 1) % 3]));

    const first = exportedSites(await (await ctx.get(`${p.security}/scans/${full.scanId}/sarif`)).json());
    expect(first.sites.map((s: { line: number }) => s.line)).toEqual(lines(60));
    expect(first.sites.map((s: { base: string }) => s.base)).toEqual(lines(60).map((i) => `ROOT_${(i - 1) % 3}`));
    expect(first.item.properties.reachability.steps.map((s: Step) => s.line)).toEqual(lines(60));
    expect(JSON.stringify(first.item)).not.toContain(roots[0]);

    // Reorder the project folders. Lines keep their order; each step keeps its original repository.
    const reordered = [roots[2], roots[0], roots[1]];
    await upsert(ctx, base, { id: p.id, name: p.name }, reordered);
    const after = await (await ctx.get(`${p.security}/scans/${full.scanId}/sarif`)).json();
    const second = exportedSites(after);
    expect(second.sites.map((s: { line: number }) => s.line)).toEqual(lines(60));
    expect(second.sites.map((s: { base: string }) => reordered[Number(s.base.slice(5))])).toEqual(original.map((s) => s.root));

    // Re-import the reordered export into the reordered project: same repositories, same order.
    const again = await importSarif(ctx, { ...p, roots: reordered }, after);
    expect(resolved(again.detail)).toEqual(original);

    // Remove gamma-service. The export drops the trace rather than pointing its steps elsewhere.
    await upsert(ctx, base, { id: p.id, name: p.name }, roots);
    await removeFolder(ctx, base, p, roots[2], [roots[0], roots[1]]);
    const removed = exportedSites(await (await ctx.get(`${p.security}/scans/${full.scanId}/sarif`)).json());
    expect(removed.item.codeFlows).toBeUndefined();
    expect(removed.item.properties.reachability).toBeUndefined();
    // The saved record itself is unchanged.
    expect(resolved((await (await ctx.get(`${p.security}/scans/${full.scanId}`)).json()) as SecurityScanDetail)).toEqual(original);

    // One step over the saved-file limit retains only the bounded prefix.
    // Its export never presents the clipped trace as a complete SARIF path.
    await upsert(ctx, base, { id: p.id, name: p.name }, roots);
    const long = await importSarif(ctx, p, sarif(129, 3));
    expect(long.detail.findings[0].reachability).toMatchObject({ truncated: true });
    expect(long.detail.findings[0].reachability!.steps.map((s) => s.line)).toEqual(lines(128));
    const longExport = exportedSites(await (await ctx.get(`${p.security}/scans/${long.scanId}/sarif`)).json());
    expect(longExport.item.codeFlows).toBeUndefined();
    expect(longExport.item.properties.reachability).toMatchObject({ truncated: true });
    expect(longExport.item.properties.reachability.steps.map((s: Step) => s.line)).toEqual(lines(128));
  } finally {
    await ctx.dispose();
  }
});

// The UI half uses the supplied 60-step record directly for a separate presentation check.
test('SEC10 presentation: all 60 supplied steps keep their ordinals in the list, Copy summary and after folder reorder; unavailable targets never open', async ({ page }) => {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const errors: string[] = [];
  const writes: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('request', (r) => { if (r.url().includes('/security') && r.method() !== 'GET') writes.push(r.method() + ' ' + r.url()); });
  await page.addInitScript(() => {
    (window as unknown as { __copied: string[] }).__copied = [];
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
      writeText: async (t: string) => { (window as unknown as { __copied: string[] }).__copied.push(t); },
      readText: async () => '',
    } });
  });
  try {
    const [alpha, beta, gamma] = makeRoots(['alpha-service', 'beta-service', 'gamma-service']);
    const p = await newProject(ctx, base, [alpha, beta]);

    // gamma-service was scanned but is not (and never was) a project folder: its steps are unavailable.
    const scanned = [alpha, beta, gamma];
    const steps: Step[] = Array.from({ length: 60 }, (_, i) => {
      const n = i + 1;
      const r = i % 3;
      const step: Step = { root_index: r === 0 ? null : r, path: FILE, line: n };
      if (n % 10 === 0) step.symbol = `wrapLine${n} [if wrapping enabled]`;
      if (n === 7 || n === 27 || n === 47) step.symbol = 'trimSpace';
      return step;
    });
    const available = (rootsNow: string[]) => (s: Step) => {
      const root = s.root_index == null ? alpha : scanned[s.root_index];
      return rootsNow.includes(root) ? root : null;
    };
    const labels = (rootsNow: string[]) => steps.map((s) => {
      const root = available(rootsNow)(s);
      const location = (root ? basename(root) + '/' : 'Repository unavailable · ') + `${s.path}:${s.line}`;
      return s.symbol ? s.symbol + ' · ' + location : location;
    });

    let folders = [alpha, beta];
    const now = '2026-12-01T10:00:00Z';
    const ver = { version: '1.0.0', updated_at: now, checked_at: now };
    const summary: SecurityScanSummary = {
      id: 'scan-sec10-order', status: 'completed', created_at: now, started_at: now, finished_at: now, engine: ver,
      metrics: { wall_ms: 1, peak_cpu_percent: 0, peak_rss_bytes: 0 }, error: null, count: 1,
      engines: [{ name: 'sarif', version: ver, metrics: { wall_ms: 1, peak_cpu_percent: 0, peak_rss_bytes: 0 }, mode: 'full' }],
      trigger: 'manual', skipped: [], scanned_roots: scanned,
    };
    const finding: SecurityFinding = {
      fingerprint: 'sec10-order-60', engine: 'sarif', sarif_source: { name: 'Fixture formatter', version: '1.0.0' }, check: 'sast',
      severity: 'high', relevance: 'applicable', reachability: { state: 'flow_reported', truncated: false, steps },
      root: alpha, path: FILE, line: 1, rule: 'line-format', title: 'Sixty supplied steps', description: 'Synthetic formatting notes', fix: '',
    } as SecurityFinding;
    const re = new RegExp(`/api/v1/ide/projects/${p.id}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(re, (route) => {
      const sub = re.exec(new URL(route.request().url()).pathname)?.[1] ?? '';
      const overview = {
        settings: { checks: ['sast'], excludes: [], parallelism: 1, memory_mib: 512, timeout_secs: 60, include_tests: true, excluded_roots: [], root_excludes: {} },
        engine: ver, opengrep: ver, nuclei: null, scans: [summary], schedule: null, baseline: null, roots: folders,
      } as unknown as ProjectScans;
      if (!sub) return route.fulfill({ json: overview });
      if (sub === 'scans/' + summary.id) return route.fulfill({ json: { scan: summary, findings: [finding], finding_count: 1,
        annotations: { existing: [], baseline: [], suppressions: {}, in_progress: {} } } });
      if (sub === 'dast') return route.fulfill({ json: { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } } });
      if (sub === 'edge') return route.fulfill({ json: { providers: [], supported: [] } });
      return route.continue();
    });

    // Open once; later visits remount the Security view in the app (Back to IDE → Security), no document reload.
    let opened = false;
    const open = async () => {
      if (!opened) await openReviewProject(page, ctx, base, { id: p.id, root: alpha }, p.name);
      else {
        await page.getByRole('button', { name: 'Back to IDE' }).click();
        await expect(page.getByTestId('ide-security-page')).toBeHidden();
      }
      opened = true;
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      const panel = page.getByTestId('ide-security-page');
      const group = panel.getByTestId('security-finding-group').filter({ hasText: 'Sixty supplied steps' });
      await expect(group).toHaveCount(1, { timeout: 20_000 });
      const reach = group.locator('.reach');
      if (!(await reach.evaluate((d) => (d as HTMLDetailsElement).open))) await reach.locator('summary').click();
      await expect(reach.locator('summary')).toContainText('60 steps');
      return { panel, group, items: reach.locator('ol > li') };
    };
    const expectOrder = async (items: ReturnType<Page['locator']>, rootsNow: string[]) => {
      await expect(items).toHaveCount(60);
      expect((await items.allInnerTexts()).map((t) => t.trim())).toEqual(labels(rootsNow));
      // Ordinals come from list position alone: start at 1, no per-item overrides, no reversal.
      expect(await items.first().evaluate((li) => {
        const ol = li.parentElement as HTMLOListElement;
        return { start: ol.start, reversed: ol.reversed, overrides: [...ol.children].filter((c) => c.hasAttribute('value')).length };
      })).toEqual({ start: 1, reversed: false, overrides: 0 });
      // Every unavailable step is plain text; every available one is a button.
      const buttons = await items.evaluateAll((els) => els.map((li) => !!li.querySelector('button')));
      expect(buttons).toEqual(steps.map((s) => available(rootsNow)(s) !== null));
    };

    // The same symbol occurs in three repositories. Copy every step, including
    // its own line and availability, even after project membership changes.
    let copies = 0;
    const expectCopy = async (row: ReturnType<Page['locator']>) => {
      await row.getByRole('button', { name: 'Copy summary' }).click();
      const count = ++copies;
      await expect.poll(() => page.evaluate(() => (window as unknown as { __copied: string[] }).__copied.length)).toBe(count);
      const copied = await page.evaluate(() => (window as unknown as { __copied: string[] }).__copied.at(-1)!);
      const lines = copied.split('\n');
      expect(lines).toContain('Imported from Fixture formatter 1.0.0');
      const start = lines.indexOf('Reachability: Flow reported');
      expect(start).toBeGreaterThan(-1);
      expect(lines.slice(start + 1)).toEqual(labels(folders));
      for (const root of scanned) expect(copied).not.toContain(root);
    };

    // 1) Original folder order.
    let { panel, group, items } = await open();
    await expectOrder(items, folders);
    await expect(items.nth(2)).toHaveText(`Repository unavailable · ${FILE}:3`);
    await taskEvidence(page, 'sec10-trace-order-original', true);
    // The report header can fill the first screen. Inspect the unavailable
    // occurrence of the repeated symbol at both widths in the expanded list.
    for (const width of [390, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      const note = items.nth(26);
      await note.evaluate(el => el.scrollIntoView({ block: 'center' }));
      await expect(note).toBeInViewport({ ratio: 0.99 });
      await expect.poll(() => note.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
      await taskEvidence(page, 'sec10-repeated-symbol-' + width);
    }

    // 2) Export: Copy summary carries all 60 lines in the same order, unavailable ones labelled.
    await expectCopy(group);

    // 3) Reorder the project folders (beta first). The trace resolves against the scan's own order.
    folders = [beta, alpha];
    await upsert(ctx, base, p, folders);
    ({ panel, group, items } = await open());
    await expectOrder(items, folders);
    await taskEvidence(page, 'sec10-trace-order-reordered', true);
    await expectCopy(group);

    // 4) Remove beta-service as well: its steps become unavailable instead of opening alpha's same-named file.
    folders = [alpha];
    await removeFolder(ctx, base, p, beta, folders);
    ({ panel, group, items } = await open());
    await expectOrder(items, folders);
    await expect(items.nth(1)).toHaveText(`Repository unavailable · ${FILE}:2`);
    await expect(items.nth(1).locator('button')).toHaveCount(0);
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'sec10-trace-order-removed', true);
    await expectCopy(group);

    // 5) An available step opens its own repository at the recorded line.
    await items.nth(3).getByRole('button').click();
    await expect(panel).toBeHidden({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'ALPHA_LINE_4 ' }).first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'BETA_LINE_' })).toHaveCount(0);
    await expect(page.locator('.cm-content').filter({ hasText: 'GAMMA_LINE_' })).toHaveCount(0);

    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});
