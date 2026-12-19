import type { Page } from '@playwright/test';

/** Serve the real provider list with the built-in Otto Forge installed or not
 *  (the daemon's answer depends on this Mac). */
export async function forgeInstalled(page: Page, ready: boolean): Promise<void> {
  await page.unroute(/\/api\/v1\/design\/3d\/providers(\?.*)?$/);
  await page.route(/\/api\/v1\/design\/3d\/providers(\?.*)?$/, async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const res = await route.fetch();
    const list = (await res.json()) as { id: string; ready: boolean; status_detail: string }[];
    for (const p of list.filter((x) => x.id === 'otto-forge')) {
      p.ready = ready;
      p.status_detail = ready ? 'Local CLI ready (/Users/me/otto-forge/bin/forge)' : 'Not installed — install Otto Forge (`forge` on PATH or ~/otto-forge) or set cli_binary';
    }
    await route.fulfill({ response: res, json: list });
  });
}
