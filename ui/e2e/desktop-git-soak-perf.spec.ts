import { test, expect, type Page } from '@playwright/test';
import { appendFileSync } from 'node:fs';
import { domCount, heapAfterGC, settle } from './perf';

// G-492 — SOAK (desktop Chromium, MOCK mode): the same Git cycle 200 times —
// pick a commit (its diff opens), back to the working tree, stage a file,
// unstage it — measured per block of 20 cycles: JS heap after a forced GC, DOM
// nodes and the block's cycle time. Growth from the second block to the last
// is a leak: the gate fails past +20 MB of heap or +15 % DOM nodes (timings
// are recorded, never asserted). The JSON lands in the test's output and,
// with OTTO_SOAK_OUT set, is appended to that trend file (one line per run).
// Daemon RSS is out of scope here (mock mode); the otto-git load scenario
// (crates/otto-git/src/spawn_budget_tests.rs) records it.

test.use({ serviceWorkers: 'block', actionTimeout: 10_000 });
test.skip(({ isMobile, browserName }) => isMobile || browserName !== 'chromium', 'desktop Chromium soak (heap via CDP)');

const CYCLES = Number(process.env.OTTO_SOAK_CYCLES ?? 200);
const BLOCK = 20;

async function cycle(page: Page, i: number): Promise<void> {
  // Four commits: a block of 20 ends on the same one, so blocks compare alike.
  const subjects = ['palette: plain-english mode toggles', 'git: porcelain v2 rename parsing', 'pty: ring buffer line accounting', 'rbac: sliding token expiry'];
  await page.locator('.center').getByText(subjects[i % subjects.length], { exact: true }).click();
  await expect(page.locator('.center .df-head').first()).toBeVisible();
  await page.locator('.center').getByText('Working tree', { exact: true }).first().click();
  const box = page.getByRole('checkbox', { name: /stage docs\/notes\.md$/i });
  await box.click();
  await expect(box).toBeChecked();
  await box.click();
  await expect(box).not.toBeChecked();
}

test('the Git cycle 200 times does not grow heap or DOM', async ({ page }, testInfo) => {
  test.setTimeout(10 * 60_000);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_rail_expanded', '0');
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/git/rep_otto');
  await expect(page.locator('.center').getByText('initial commit')).toBeVisible({ timeout: 15_000 });
  const blocks: { block: number; heapMB: number; domNodes: number; cycleMs: number }[] = [];
  for (let b = 0; b * BLOCK < CYCLES; b++) {
    const t0 = Date.now();
    for (let i = 0; i < BLOCK; i++) await cycle(page, b * BLOCK + i);
    const cycleMs = (Date.now() - t0) / BLOCK;
    await settle(page);
    blocks.push({ block: b + 1, heapMB: +((await heapAfterGC(page)) / 2 ** 20).toFixed(1), domNodes: await domCount(page), cycleMs: Math.round(cycleMs) });
  }
  const run = { spec: 'desktop-git-soak-perf', at: new Date().toISOString(), cycles: CYCLES, blocks };
  await testInfo.attach('soak.json', { body: JSON.stringify(run, null, 2), contentType: 'application/json' });
  if (process.env.OTTO_SOAK_OUT) appendFileSync(process.env.OTTO_SOAK_OUT, `${JSON.stringify(run)}\n`);
  console.log(blocks.map((x) => `block ${x.block}: heap ${x.heapMB} MB, ${x.domNodes} nodes, ${x.cycleMs} ms/cycle`).join('\n'));
  const [second, last] = [blocks[1], blocks[blocks.length - 1]];
  expect(last.heapMB - second.heapMB, 'heap growth (MB) from block 2 to the last').toBeLessThanOrEqual(20);
  expect(last.domNodes, 'DOM nodes, last block vs block 2').toBeLessThanOrEqual(Math.ceil(second.domNodes * 1.15));
});
