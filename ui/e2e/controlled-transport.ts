// A one-shot, test-local gate. Match the workspace/page in path, use scope
// to identify the held read in evidence, then wait for pending before
// navigating. Later matching requests go through, so B can finish before A.
// Block service workers in the spec to keep requests visible in WebKit.
import type { Page, Route } from '@playwright/test';

type ResponsePlan = { status: number; json: unknown } | null;

export async function holdResponse(page: Page, {
  path, scope, method = 'GET',
}: { path: string | RegExp; scope: string; method?: string }) {
  let markPending!: (url: string) => void;
  const pending = new Promise<string>(resolve => { markPending = resolve; });
  let proceed!: (response: ResponsePlan) => void;
  const gate = new Promise<ResponsePlan>(resolve => { proceed = resolve; });
  let claimed = false;
  let applied: Promise<void> | undefined;
  async function intercept(route: Route) {
    if (claimed || route.request().method() !== method) return route.fallback();
    claimed = true;
    applied = gate.then(response => response ? route.fulfill(response) : route.fallback())
      .finally(() => page.unroute(path, intercept));
    markPending(route.request().url());
    return applied;
  }
  await page.route(path, intercept);
  async function finish(plan: ResponsePlan) {
    if (!applied) throw new Error('Wait for the held request before releasing ' + scope);
    proceed(plan);
    await applied;
  }
  return {
    scope,
    pending,
    release: (json?: unknown) => finish(json === undefined ? null : { status: 200, json }),
    fail: (status: number, message: string) => finish({ status, json: { code: 'unavailable', message } }),
    // During daemon warmup transient GET failures retry automatically. Keep the
    // same read unavailable until the requested UI state is actually visible.
    async failUntil(status: number, message: string, visible: () => Promise<void>) {
      if (!applied) throw new Error('Wait for the held request before releasing ' + scope);
      const url = await pending;
      const plan = { status, json: { code: 'unavailable', message } };
      const fail = (route: Route) => route.request().method() === method ? route.fulfill(plan) : route.fallback();
      await page.route(url, fail);
      try {
        await finish(plan);
        await visible();
      } finally { await page.unroute(url, fail); }
    },
  };
}
