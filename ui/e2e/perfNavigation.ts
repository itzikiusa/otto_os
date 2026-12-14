import type { Page } from '@playwright/test';

export const ROUTE = ['git', 'connections', 'home', 'vault', 'agents'] as const;
export type Stop = (typeof ROUTE)[number];
// History now lives inside the Agents actions menu. The toolbar stays mounted
// while a slow page loads, regardless of whether that menu has been opened.
export const AGENTS_READY = 'button[aria-label="Agents actions"]';

/** Header paint budget per switch (a warm page: its chunk is in). */
export const HEADER_BUDGET_MS = 150;

/** Is `stop`'s page on screen? Data, not code: the page checks a selector
 *  or a header title (each a query, never a layout read). */
type ReadySpec = { sel: string } | { title: string };
function readySpec(stop: Stop): ReadySpec {
  switch (stop) {
    case 'git':
      return { sel: '.shell .content .git-header' };
    case 'connections':
      return { title: 'Connections' };
    case 'home':
      return { title: 'Home' };
    case 'vault':
      return { sel: '.shell .content .vault-header' };
    case 'agents':
      return { sel: AGENTS_READY };
  }
}

export async function navigate(page: Page, stop: Stop, delayMs = 0): Promise<number> {
  await page.evaluate(({ ready, delayMs }) => {
    const st = (window as unknown as { __nav: { t0: number; t: number } }).__nav;
    st.t = -1;
    const isReady = (): boolean =>
      'sel' in ready
        ? !!document.querySelector(ready.sel)?.getClientRects().length
        : [...document.querySelectorAll('.shell .content h1.ph-title')].some(
            (h) => h.textContent?.trim() === ready.title,
          );
    window.addEventListener(
      'click',
      () => {
        st.t0 = performance.now();
        // Opt-in verification of regression attribution, never used in regular runs.
        if (delayMs > 0) {
          while (performance.now() - st.t0 < delayMs) { /* test-only delay */ }
        }
        const poll = (): void => {
          if (!isReady()) return void requestAnimationFrame(poll);
          // This frame paints the header: end the sample after its paint.
          const ch = new MessageChannel();
          ch.port1.onmessage = () => {
            ch.port1.close();
            st.t = performance.now() - st.t0;
          };
          ch.port2.postMessage(null);
        };
        requestAnimationFrame(poll);
      },
      { capture: true, once: true },
    );
  }, { ready: readySpec(stop), delayMs });
  await page.locator(`.shell .sidebar [data-nav-id="${stop}"]`).first().click();
  const handle = await page.waitForFunction(
    () => {
      const t = (window as unknown as { __nav: { t: number } }).__nav.t;
      return t >= 0 ? t : null;
    },
    null,
    { timeout: 20_000 },
  );
  return (await handle.jsonValue()) as number;
}
