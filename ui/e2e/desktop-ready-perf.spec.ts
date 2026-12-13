import { expect, test } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { readinessSummary } from '../src/shell/pagePerformance';

test('readiness waits for a usable editor and ignores abandoned pages', async ({ page }) => {
  // Standalone fixture exercises the production sampler, independent of network timing.
  await page.setContent(`<main data-shell-center><div id="app-content">
    <section class="page-body" aria-busy="true"><button>Placeholder</button></section>
    <textarea disabled></textarea>
  </div><textarea></textarea></main>`);
  const sampler = stripTypeScriptTypes(readFileSync('src/shell/pagePerformance.ts', 'utf8'));
  await page.addScriptTag({ content: sampler.replaceAll('export function', 'function') });
  const rows = await page.evaluate(async () => {
    const mark = 'otto:page-ready';
    const start = performance.now();
    const { measureReady } = window as unknown as typeof import('../src/shell/pagePerformance');
    performance.mark('otto:page-painted');
    const abort = new AbortController();
    measureReady('abandoned', start, abort.signal);
    abort.abort();
    measureReady('ide', start, new AbortController().signal);
    await new Promise(r => setTimeout(r, 240));
    if (performance.getEntriesByName(mark).length) throw new Error('Premature readiness');
    document.querySelector('textarea')!.disabled = false;
    while (!performance.getEntriesByName(mark).length) await new Promise(requestAnimationFrame);
    measureReady('ide', performance.now(), new AbortController().signal);
    await new Promise(requestAnimationFrame);
    return performance.getEntriesByType('mark').map(e => ({ ...e.toJSON(), detail: (e as PerformanceMark).detail }));
  });
  expect(rows.map(e => e.name)).toEqual(['otto:page-painted', 'otto:page-ready', 'otto:page-ready']);
  expect(rows[1].startTime - rows[0].startTime).toBeGreaterThanOrEqual(225);
  expect(readinessSummary(rows).map(r => r.id)).toEqual(['ide/cold', 'ide/warm']);
});

test('readiness reports nearest-rank percentiles by page and phase', () => {
  const entries = Array.from({length:20}, (_, i) => ({
    name:'otto:page-ready', detail:{ key:'home', phase:'warm', elapsed:20-i },
  } as PerformanceMark));
  expect(readinessSummary(entries)).toEqual([{id:'home/warm', samples:20, p50:10, p95:19}]);
});
