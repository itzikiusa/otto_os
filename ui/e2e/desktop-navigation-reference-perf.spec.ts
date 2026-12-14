import { test, expect } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { setTimeout as schedule } from 'node:timers/promises';
import { apiCtx, seedWorkspace } from './seed';
import { budgetMs, isDesktopProject, watchFatalUiErrors } from './perf';
import { daemonSample, environment, PERF_DIR, saveEvidence } from './perfEvidence';
import { assessNavigation, navigationExceptions } from './perfPolicy';
import { AGENTS_READY, HEADER_BUDGET_MS, navigate, ROUTE, type Stop } from './perfNavigation';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

test('navigation reference records 30 warm switches per module', async ({ page }, info) => {
  test.skip(!PERF_DIR || !isDesktopProject(info.project.name), 'only run in the reference performance job');
  test.setTimeout(240_000);
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base, 'Release fixture').finally(() => ctx.dispose());
  const fatal = watchFatalUiErrors(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
    Object.assign(window, { __nav: { t0: 0, t: -1 } });
  }, id);
  await page.goto('/#/agents');
  await expect(page.locator(AGENTS_READY)).toBeVisible();
  const env = await environment(page, info);
  const fixtures = 'one new workspace, no external connections, five sidebar destinations';
  const injected = process.env.OTTO_PERF_DELAY_HOME === '1';
  const limit = budgetMs(HEADER_BUDGET_MS);
  const first: Partial<Record<Stop, number>> = {};
  const samples = Object.fromEntries(ROUTE.map(key => [key, [] as number[]])) as Record<Stop, number[]>;
  const results: ReturnType<typeof assessNavigation>[] = [];
  const resources: { trial: number; rssMiB: number; cpuPct: number }[] = [];
  let current: Stop | null = null;
  try {
    const exceptions = navigationExceptions(JSON.parse(readFileSync(new URL('./navigation-exceptions.json', import.meta.url), 'utf8')), env.profile);
    // The first visit may benefit from prefetch. Never blend it into warm passes.
    // Limit offered load to one five-destination round per two seconds.
    // An unpaced WebKit run stops navigating at the 101st click in a burst.
    // The pace is independent of the DOM readiness check in navigate().
    let nextRound = performance.now();
    for (let trial = 0; trial <= 30; trial++) {
      const gap = nextRound - performance.now();
      if (gap > 0) await schedule(gap);
      nextRound = performance.now() + 2_000;
      for (const stop of ROUTE) {
        current = stop;
        const delay = injected && stop === 'home' && trial === 3 ? limit + 80 : 0;
        const ms = await navigate(page, stop, delay);
        if (!trial) first[stop] = ms;
        else samples[stop].push(ms);
      }
      resources.push({ trial, ...daemonSample() });
    }
    current = null;
    for (const stop of ROUTE) {
      const result = assessNavigation(stop, samples[stop], limit, exceptions);
      results.push(result);
      console.log('[navigation-reference]', JSON.stringify(result));
    }
    expect(fatal).toEqual([]);
    for (const result of results) {
      expect(result.status, result.component + ' exceeded ' + result.limit + ' ms on warm navigation').not.toBe('failed');
    }
  } finally {
    saveEvidence(info, 'navigation', { env, fixtures, first, samples, results, resources, injected, interruptedWhileOpening: current, fatalCount: fatal.length });
  }
});
