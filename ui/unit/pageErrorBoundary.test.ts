import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { createServer, type ViteDevServer } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// PageErrorBoundary is the shell's one render-error boundary: a page that
// throws while rendering shows "This page hit an error" instead of a blank
// pane, and a new resetKey (route change) remounts it clean. Rendered through
// Vite's SSR loader (real component + its EmptyState) and svelte/server with
// `transformError`, which turns on server-side `failed` snippets.
const UI = fileURLToPath(new URL('..', import.meta.url));
let vite: ViteDevServer | null = null;
after(() => vite?.close());

async function load() {
  vite ??= await createServer({
    root: UI,
    configFile: false,
    logLevel: 'silent',
    plugins: [svelte()],
    server: { middlewareMode: true, hmr: false, ws: false },
    appType: 'custom',
    optimizeDeps: { noDiscovery: true, include: [] },
  });
  const Boundary = (await vite.ssrLoadModule('/src/lib/components/PageErrorBoundary.svelte')).default;
  const { render } = await vite.ssrLoadModule('svelte/server');
  const { createRawSnippet } = await vite.ssrLoadModule('svelte');
  return { Boundary, render, createRawSnippet };
}

test('a page that throws renders the error fallback, not a blank pane', async () => {
  const { Boundary, render, createRawSnippet } = await load();
  const children = createRawSnippet(() => ({
    render: () => {
      throw new Error('kaboom');
    },
  }));
  const errors: unknown[] = [];
  const origError = console.error;
  console.error = (...a: unknown[]) => void errors.push(a);
  try {
    const { body } = render(Boundary, { props: { resetKey: 'usage', children }, transformError: (e: unknown) => e });
    assert.match(body, /This page hit an error/);
    assert.match(body, /role="alert"/);
    assert.match(body, /Reload page/);
    assert.match(body, /Copy details/);
    assert.doesNotMatch(body, /kaboom/, 'the raw exception is behind Copy details, not on screen');
  } finally {
    console.error = origError;
  }
});

test('a healthy page renders its content; a new resetKey starts without the error', async () => {
  const { Boundary, render, createRawSnippet } = await load();
  let boom = true;
  const children = createRawSnippet(() => ({
    render: () => {
      if (boom) throw new Error('kaboom');
      return '<p>page body</p>';
    },
  }));
  const quiet = console.error;
  console.error = () => {};
  try {
    const failed = render(Boundary, { props: { resetKey: 'git', children }, transformError: (e: unknown) => e }).body;
    assert.match(failed, /This page hit an error/);
    boom = false;
    const next = render(Boundary, { props: { resetKey: 'usage', children }, transformError: (e: unknown) => e }).body;
    assert.match(next, /page body/);
    assert.doesNotMatch(next, /This page hit an error/);
  } finally {
    console.error = quiet;
  }
});
