import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { cpus, freemem, tmpdir, totalmem } from 'node:os';
import { apiCtx, tempDir } from './seed';
import { dist, watchFatalUiErrors } from './perf';
import { environment, PERF_DIR, saveEvidence } from './perfEvidence';

// Opt-in only. Real SQLite, runtime replay and browser, no provider or live data.
// Run this spec alone: the 10k synthetic sessions occupy the daemon's inbox.
const OUT = process.env.OTTO_THREADS_INDEX_PERF_OUT;
const baseline = process.env.OTTO_THREADS_INDEX_BASELINE === '1';
const N = 100_000;
const sessions = 10_000;
const long = 'indexed-1';
const short = 'indexed-2';
const tail = 'after_sequence=0&tail_turns=40&max_lines=10000&compact=true';

function seed(dataDir: string, workspace: string): void {
  // Never write outside the Playwright harness's disposable daemon.
  expect(dirname(dataDir)).toBe(realpathSync(tmpdir()));
  expect(basename(dataDir)).toMatch(/^otto-e2e-/);
  expect(realpathSync(join(dataDir, 'otto.db'))).toBe(join(dataDir, 'otto.db'));
  expect(workspace).toMatch(/^[a-zA-Z0-9-]+$/);
  const series = (n: number) => 'WITH RECURSIVE seq(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<' + n + ')';
  const now = "'2026-12-01T09:00:00.000Z'";
  execFileSync('sqlite3', ['-bail', '-cmd', '.timeout 5000', join(dataDir, 'otto.db')], {
    input: `
      PRAGMA foreign_keys=ON;
      BEGIN;
      ${series(sessions)}
      INSERT INTO agent_runtime_sessions(id,workspace_id,provider,title,cwd,created_by,created_at,last_active_at,last_seq,seq_reserved)
        SELECT 'indexed-'||x,'${workspace}','codex','Review module '||x,
          (SELECT root_path FROM workspaces WHERE id='${workspace}'),(SELECT id FROM users WHERE is_root=1 LIMIT 1),
          ${now},strftime('%Y-%m-%dT%H:%M:%fZ',${now},'-'||x||' seconds'),
          CASE x WHEN 1 THEN ${N*3} ELSE 3 END, CASE x WHEN 1 THEN ${N*3} ELSE 3 END FROM seq;
      ${series(N)}, fixture(s,x) AS (SELECT '${long}', x FROM seq UNION ALL SELECT '${short}', 1)
      INSERT INTO agent_runtime_entities(session_id,kind,entity_id,sequence,payload_json)
        SELECT s,'turn','t-'||x,x*3,json_object('id','t-'||x,'ordinal',x,'status','completed','started_at',${now},'completed_at',${now}) FROM fixture
        UNION ALL
        SELECT s,'turn_item','u-'||x,x*3-2,json_object('id','u-'||x,'turn_id','t-'||x,'ordinal',x*2-1,'status','completed','updated_at',${now},
          'type','user_message','text','בדיקה '||x||' 👩🏽‍💻 مراجعة') FROM fixture
        UNION ALL
        SELECT s,'turn_item','a-'||x,x*3-1,json_object('id','a-'||x,'turn_id','t-'||x,'ordinal',x*2,'status','completed','updated_at',${now},
          'type','assistant_message','message_id','a-'||x,'streaming',json('false'),'text','Answer '||x||'. שלום 🌍'||
          CASE WHEN x%5=0 THEN char(10,10)||'~~~ts'||char(10)||'const index = '||x||';'||char(10)||'~~~' ELSE '' END) FROM fixture;
      COMMIT;
    `,
  });
}

function processSample(pid: number) {
  const [rss, cpu] = execFileSync('ps', ['-p', String(pid), '-o', 'rss=,%cpu=']).toString().trim().split(/\s+/).map(Number);
  return { rssMB: Math.round(rss * 1024 / 1e6), cpu };
}

// macOS RSS counts shared and file-backed mappings. Ask the OS how much
// physical memory it charges only to this disposable app's processes.
function footprint(pid: number) {
  if (process.platform !== 'darwin') return null;
  try {
    const text = execFileSync('footprint', ['-p', String(pid), '-f', 'bytes', '--noCategories'], { timeout: 5000 }).toString();
    const read = (pattern: RegExp) => {
      const match = pattern.exec(text);
      return match ? Math.round(Number(match[1]) / 1e6) : null;
    };
    return { currentMB: read(/phys_footprint:\s+(\d+) B/), peakMB: read(/phys_footprint_peak:\s+(\d+) B/) };
  } catch {
    return null;
  }
}

function daemonChildren(pid: number, physical = false) {
  // No command arguments, environment, or paths leave the probe.
  const rows = execFileSync('ps', ['-axo', 'pid=,ppid=,rss=,%cpu=,comm=']).toString().trim().split('\n');
  return rows.flatMap((row) => {
    const [child, ppid, rss, cpu, ...cmd] = row.trim().split(/\s+/);
    if (Number(ppid) !== pid) return [];
    const name = basename(cmd.join(' '));
    return [{ kind: name.startsWith('otto-fake-') ? 'fake' : name.toLowerCase().includes('clickhouse') ? 'clickhouse' : 'other',
      footprint: physical ? footprint(Number(child)) : undefined, rssMB: Math.round(Number(rss) * 1024 / 1e6), cpu: Number(cpu) }];
  });
}

function systemSample() {
  const totals = cpus().reduce(({ idle, sum }, { times }) => ({
    idle: idle + times.idle, sum: sum + Object.values(times).reduce((a, b) => a + b, 0),
  }), { idle: 0, sum: 0 });
  return { ...totals, nonFreeMB: Math.round((totalmem() - freemem()) / 1e6) };
}

// Start at the click handler, finish when the final answer actually intersects
// the scrollport. Include forced layout, separately report the next paint opportunity.
async function open(page: Page, id: string, text: string) {
  return page.evaluate(async ({ id, text }) => {
    const button = document.querySelector<HTMLElement>(`[data-testid="thread-row-${id}"] .tr-main`)!;
    const t = performance.now();
    button.click();
    const ready = (): boolean => {
      const stream = document.querySelector<HTMLElement>(`[data-testid="runtime-thread-${id}"] [data-runtime-stream]`);
      if (!stream?.textContent?.includes(text)) return false;
      const walker = document.createTreeWalker(stream, NodeFilter.SHOW_TEXT);
      for (let n = walker.nextNode(); n; n = walker.nextNode()) {
        if (!n.textContent?.includes(text)) continue;
        const range = document.createRange();
        range.selectNodeContents(n);
        const r = range.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && document.elementFromPoint(r.left + 2, r.top + 2)?.closest('[data-runtime-stream]') === stream;
      }
      return false;
    };
    const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    await Promise.resolve();
    while (!ready()) {
      if (performance.now() - t > 12_000) throw new Error(`No visible answer in ${id}`);
      await frame();
    }
    const layoutMs = performance.now() - t;
    await frame();
    return { layoutMs, nextFrameMs: performance.now() - t };
  }, { id, text });
}

test('100k mixed turns and 10k inbox — warm requests, seeks, visible click, idle cost', async ({ page, browserName }, info) => {
  const engine = process.env.OTTO_THREADS_INDEX_ENGINE ?? 'chromium';
  test.skip(!OUT || browserName !== engine, 'set OTTO_THREADS_INDEX_PERF_OUT and choose one engine per disposable daemon');
  test.setTimeout(180_000);
  const fatal = watchFatalUiErrors(page);
  let historyErrors = 0;
  page.on('pageerror', error => { if (error.message.includes('history.replaceState')) historyErrors++; });
  const { ctx, base } = await apiCtx();
  const meta = JSON.parse(readFileSync(join(process.cwd(), 'e2e', '.auth-' + (process.env.OTTO_E2E_SLOT ?? '0'), 'daemon.json'), 'utf8')) as { dataDir: string; port: string; pid: number };
  expect(base).toBe(`http://127.0.0.1:${meta.port}`);
  const report: Record<string, unknown> = { browserName, turns: N, sessions, before: processSample(meta.pid) };
  const record = (key: string, value: unknown) => {
    console.log(JSON.stringify({ [key]: value }));
    report[key] = value;
  };
  try {
    const ws = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Indexed fixture', root_path: tempDir('otto-inbox-') } });
    expect(ws.ok()).toBeTruthy();
    const workspace: string = (await ws.json()).id;
    seed(realpathSync(meta.dataDir), workspace);
    const sessionsUrl = base + '/api/v1/runtime-sessions';
    const get = async (query: string, ordinal: number) => {
      const t = performance.now();
      const response = await ctx.get(sessionsUrl + '/' + long + '/events?' + query);
      const { snapshot } = await response.json();
      const elapsed = performance.now() - t;
      expect(snapshot.turns.at(-1).ordinal).toBe(ordinal);
      expect(snapshot.turn_items.at(-1).id).toBe('a-' + ordinal);
      expect(snapshot.older_turns ?? 0).toBe(ordinal - snapshot.turns.length);
      await response.dispose();
      return elapsed;
    };
    record('coldOpenMs', await get(tail, N));
    record('hydrated', processSample(meta.pid));
    const opens: number[] = [], seeks: number[] = [], lists: number[] = [];
    for (let i = 0; i < 50; i++) {
      opens.push(await get(tail, N));
      const end = 40 + ((i * 7919) % (N - 40));
      seeks.push(await get(`before_turn_ordinal=${end + 1}&limit_turns=40&max_lines=10000&compact=true`, end));
      if (i % 5 === 0) {
        const t = performance.now();
        const response = await ctx.get(sessionsUrl);
        const rows = await response.json();
        lists.push(performance.now() - t);
        expect(rows).toHaveLength(500);
        await response.dispose();
      }
    }
    record('warmTailMs', dist(opens));
    record('randomSeekMs', dist(seeks));
    record('inboxPageMs', dist(lists));

    if (!baseline) {
      const queries: number[] = [];
      for (let n = 0; n < 10; n++) {
        const t = performance.now();
        const result = await ctx.get(sessionsUrl + '?browse=true&q=' + encodeURIComponent('module ' + (sessions - n)));
        const { rows, more } = await result.json();
        queries.push(performance.now() - t);
        expect(rows.map((row: { id: string }) => row.id)).toEqual(['indexed-' + (sessions - n)]);
        expect(more).toBe(false);
        await result.dispose();
      }
      record('search10kMs', dist(queries));
      expect((await ctx.get(sessionsUrl + '?browse=true&before_id=orphan')).status()).toBe(400);
    }
    await page.addInitScript((id) => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);
    const boot = performance.now();
    await page.goto('/#/threads/' + short);
    await expect(page.getByTestId('runtime-thread-' + short).getByText('Answer 1.', { exact: false }).last()).toBeVisible({ timeout: 45_000 });
    record('firstBrowserLoadMs', performance.now() - boot);
    record('firstWarmDaemonClick', await open(page, long, 'Answer 100000.'));
    await open(page, short, 'Answer 1.');
    await page.evaluate(() => {
      const frames: number[] = [];
      let running = true;
      Object.assign(window, { __ottoPerfCounts: {}, stopPerf: () => { running = false; return frames; } });
      let last = performance.now();
      const frame = () => {
        const now = performance.now();
        frames.push(now - last);
        last = now;
        if (running) requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
    });
    const cdp = browserName === 'chromium' ? await page.context().newCDPSession(page) : null;
    const profile = process.env.OTTO_THREADS_INDEX_PROFILE;
    if (profile && cdp) {
      await cdp.send('Profiler.enable');
      await cdp.send('Profiler.setSamplingInterval', { interval: 160 });
      await cdp.send('Profiler.start');
    }
    // Count static operation categories only. Do not write paths or query text.
    const requests = { replays: 0, lists: 0, row: 0, drafts: 0, other: 0 };
    const count = (request: { url(): string }) => {
      const url = new URL(request.url());
      if (!url.pathname.startsWith('/api/v1/')) return;
      if (url.pathname.endsWith('/events')) requests.replays++;
      else if (url.pathname.endsWith('/runtime-sessions')) requests.lists++;
      else if (/\/runtime-sessions\/[^/]+$/.test(url.pathname)) requests.row++;
      else if (url.pathname.endsWith('/draft')) requests.drafts++;
      else requests.other++;
    };
    page.on('request', count);
    const clicks = [];
    for (let i = 0; i < (PERF_DIR ? 30 : 20); i++) {
      clicks.push(await open(page, long, 'Answer 100000.'));
      await open(page, short, 'Answer 1.');
    }
    page.off('request', count);
    expect(historyErrors, 'route writes were rejected while changing threads').toBe(0);
    await expect(page).toHaveURL(/#\/threads\/indexed-2$/);
    const counts = await page.evaluate(() => {
      const scope = window as unknown as { __ottoPerfCounts?: Record<string, number> };
      const counts = scope.__ottoPerfCounts;
      delete scope.__ottoPerfCounts;
      return counts ?? {};
    });
    record('switchWork', { requests, counts });
    if (!baseline) {
      // A cross-device event can legitimately invalidate a list. Focusing a
      // different thread must never rebuild all 500 summaries on every click.
      expect(counts.timelineRows).toBeGreaterThan(0);
      expect(counts.workspaceSections ?? 0).toBeLessThan(8);
    }
    if (profile && cdp) writeFileSync(profile, JSON.stringify((await cdp.send('Profiler.stop')).profile));
    record('warmClickLayoutMs', dist(clicks.map((x) => x.layoutMs)));
    record('warmClickNextFrameMs', dist(clicks.map((x) => x.nextFrameMs)));
    const frames = await page.evaluate(() => (window as unknown as { stopPerf: () => number[] }).stopPerf());
    record('frameMs', { ...dist(frames), over33: frames.filter((v) => v > 33).length, over50: frames.filter((v) => v > 50).length });
    if (PERF_DIR) saveEvidence(info, 'history', {
      env: await environment(page, info), sessions, turns: N, clicks,
      first: report.firstWarmDaemonClick, requests, counts,
    });
    await cdp?.send('Performance.enable');
    await cdp?.send('HeapProfiler.collectGarbage');
    const host = cdp ? await page.context().browser()!.newBrowserCDPSession() : null;
    const samples = async () => {
      const metrics = (await cdp?.send('Performance.getMetrics'))?.metrics;
      const metric = (name: string) => metrics?.find((m) => m.name === name)?.value ?? null;
      const processInfo = (await host?.send('SystemInfo.getProcessInfo'))?.processInfo;
      const renderer = processInfo?.filter((p) => p.type === 'renderer').map((p) => processSample(p.id)) ?? null;
      const heap = metric('JSHeapUsedSize');
      const sizes = await page.locator('.row-slot').evaluateAll((elements) => {
        const tallies: Record<string, number> = {};
        for (const e of elements) {
          const key = (e.querySelector('.placeholder') ? 'placeholder' : 'full') + e.getBoundingClientRect().height;
          tallies[key] = (tallies[key] ?? 0) + 1;
        }
        return tallies;
      });
      return {
        renderer, sizes, children: daemonChildren(meta.pid),
        seconds: metric('Timestamp'), cpuSeconds: metric('TaskDuration'), heapMB: heap === null ? null : Math.round(heap / 1e6),
        domNodes: await page.locator('*').count(), rows: await page.locator('[data-thread-row-id]').count(), daemon: processSample(meta.pid),
      };
    };
    type Sample = Awaited<ReturnType<typeof samples>>;
    const rendererCpu = (a: Sample, b: Sample) => {
      if (a.cpuSeconds === null || b.cpuSeconds === null || a.seconds === null || b.seconds === null) return null;
      return 100 * (b.cpuSeconds - a.cpuSeconds) / (b.seconds - a.seconds);
    };
    const start = await samples();
    let parkedReads = 0;
    page.on('request', (r) => { if (r.url().includes('/' + long + '/events')) parkedReads++; });
    const s0 = systemSample();
    await new Promise((resolve) => setTimeout(resolve, 5_000)); // fixed idle measurement interval
    const s1 = systemSample();
    const end = await samples();
    record('idle', { start, end, parkedReads, rendererCpu: rendererCpu(start, end),
      systemCpu: 100 * (1 - (s1.idle - s0.idle) / (s1.sum - s0.sum)), nonFreeMB: s1.nonFreeMB });
    if (process.platform === 'darwin') {
      const renderers = (await host?.send('SystemInfo.getProcessInfo'))?.processInfo.filter((p) => p.type === 'renderer');
      record('footprint', { daemon: footprint(meta.pid), children: daemonChildren(meta.pid, true),
        renderer: renderers?.map((p) => footprint(p.id)) ?? null });
    }
    expect(parkedReads).toBe(0);
    if (!baseline) {
      expect(end.domNodes).toBeLessThan(6000);
      expect(end.daemon.rssMB).toBeLessThan(500);
      expect(await page.getByTestId('runtime-thread-' + long).count()).toBe(0);
    }
    const list = page.getByTestId('threads-active-list');
    const last = page.getByTestId('thread-row-indexed-500').locator('.tr-main');
    await list.locator('.tr-main').first().focus();
    await page.keyboard.press('End');
    await expect(last).toBeFocused();
    await page.keyboard.press('Home');
    await expect(list.locator('.tr-main').first()).toBeFocused();
    if (!baseline) {
      const browse = page.getByTestId('threads-browse-all');
      await browse.click();
      const dialog = page.getByRole('dialog', { name: 'Search all threads' });
      const results = dialog.locator('[data-side-row]');
      await expect(results).toHaveCount(50);
      await expect(results.first().locator('span').first()).toHaveText('Review module 1');
      await dialog.getByRole('button', { name: 'Next', exact: true }).click();
      await expect(results.first()).toContainText('Review module 51');
      // The row offset includes modal framing and list scroll. On return the
      // original cursor, selection and scroll position must agree.
      const match = results.nth(35);
      await match.scrollIntoViewIfNeeded();
      const y = await match.evaluate((row) => row.getBoundingClientRect().top);
      await match.click();
      await expect(page.getByTestId('runtime-thread-indexed-86')).toBeVisible();
      await browse.click();
      await expect(match).toHaveAttribute('aria-current', 'true');
      await expect(match).toContainText('Review module 86');
      await expect.poll(() => match.evaluate((row) => row.getBoundingClientRect().top)).toBeCloseTo(y, 0);
      const box = dialog.getByRole('searchbox');
      await box.fill('module 10000');
      await expect(results).toHaveCount(1);
      await expect(results.first()).toContainText('Review module 10000');
      const beforeJump = await samples();
      await page.evaluate(() => {
        let mounted = 0;
        const observer = new MutationObserver((records) => {
          for (const record of records) for (const node of record.addedNodes) {
            if (node instanceof Element) mounted += Number(node.matches('.tsr-wrap')) + node.querySelectorAll('.tsr-wrap').length;
          }
        });
        observer.observe(document.querySelector('[data-testid="threads-active-list"]')!, { childList: true, subtree: true });
        Object.assign(window, { stopMounts: () => { observer.disconnect(); return mounted; } });
      });
      await box.press('Enter');
      await expect(page.getByTestId('runtime-thread-indexed-10000')).toBeVisible();
      const selected = page.getByTestId('thread-row-indexed-10000');
      await expect(selected).toBeInViewport();
      const mounted = await page.evaluate(async () => {
        await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
        return (window as unknown as { stopMounts: () => number }).stopMounts();
      });
      const afterJump = await samples();
      record('jumpToOldest', { mounted, before: beforeJump.renderer, after: afterJump.renderer,
        rendererCpu: rendererCpu(beforeJump, afterJump) });
      expect(mounted).toBeLessThan(110);
      await browse.click();
      await expect(box).toHaveValue('module 10000');
      await expect(results.first()).toHaveAttribute('aria-current', 'true');
      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();
      if (PERF_DIR) {
        // A replaced thread must be the entry the browser restores, including
        // when a new page instance replays it from the isolated daemon.
        await open(page, short, 'Answer 1.');
        const url = /#\/threads\/indexed-2$/;
        const active = page.getByTestId('runtime-thread-indexed-2');
        await expect(page).toHaveURL(url);
        await page.evaluate(() => { location.hash = '#/home'; });
        await expect(page.getByRole('region', { name: 'Today', exact: true })).toBeVisible();
        await page.goBack();
        await expect(page).toHaveURL(url);
        await expect(active).toBeVisible();
        await page.goForward();
        await expect(page.getByRole('region', { name: 'Today', exact: true })).toBeVisible();
        await page.goBack();
        await expect(active).toBeVisible();
        await page.reload();
        await expect(page).toHaveURL(url);
        await expect(active.getByText('Answer 1.', { exact: false }).last()).toBeVisible();
        expect(historyErrors).toBe(0);
      }
    }
    if (process.env.OTTO_E2E_REQUIRE_FAKES === '1') {
      const ids: string[] = [];
      for (const count of [1, 6]) {
        while (ids.length < count) {
          const create = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/runtime-sessions', {
            data: { provider: 'codex', title: 'Background ' + ids.length },
          });
          expect(create.ok()).toBeTruthy();
          ids.push((await create.json()).id);
        }
        const begin = await samples();
        const hostBefore = systemSample();
        const sent = await Promise.all(ids.map((id) => ctx.post(sessionsUrl + '/' + id + '/prompt', { data: { text: 'stream:750:3:2' } })));
        expect(sent.every((r) => r.ok())).toBeTruthy();
        const playing = async () => (await Promise.all(ids.map(async (id) => {
          const r = await ctx.get(sessionsUrl + '/' + id);
          const active = (await r.json()).status === 'working';
          await r.dispose();
          return active;
        }))).filter(Boolean).length;
        await expect.poll(playing, { timeout: 10_000 }).toBe(count);
        await new Promise((resolve) => setTimeout(resolve, 1000)); // fixed activity sample
        const active = await samples();
        await expect.poll(playing, { timeout: 20_000 }).toBe(0);
        const hostAfter = systemSample();
        const after = await samples();
        record('background' + count, { active, rendererCpu: rendererCpu(begin, after),
          systemCpu: 100 * (1 - (hostAfter.idle - hostBefore.idle) / (hostAfter.sum - hostBefore.sum)), nonFreeMB: hostAfter.nonFreeMB });
        expect(parkedReads).toBe(0);
        for (const id of ids) await expect(page.getByTestId('runtime-thread-' + id)).toHaveCount(0);
      }
    }
    expect(fatal).toEqual([]);
  } finally {
    await ctx.dispose();
    writeFileSync(OUT!, JSON.stringify(report, null, 2));
  }
});
