// rc.7 should #5: the Python console is a REPL on the notebook kernel. It runs code on the
// project's Python kernel under one per-project path no file has, shows the outputs and the
// kernel's variables, asks before a project kernelspec starts, refuses a second run while
// one is running, and stops the old project's kernel when the IDE moves to another.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import * as nbModel from '../src/modules/ide/editor/ideNotebookModel.ts';
import { loadSource } from './sourceHarness.ts';

type Post = { url: string; body: Record<string, unknown> };

function harness(opts: { kernels?: Record<string, unknown>[]; trust?: boolean } = {}) {
  const posts: Post[] = [];
  const toasts: string[] = [];
  let asked = 0;
  let release: (() => void) | null = null;
  const hooks: { sync?: () => void } = {};
  const ide = { hasTarget: true, target: { kind: 'local', root: '/repo' } as Record<string, unknown> };
  const api = {
    post: async (url: string, body: Record<string, unknown>) => {
      posts.push({ url, body });
      if (url === '/ide/notebooks/kernels') {
        return { kernels: opts.kernels ?? [
          { id: 'r', display_name: 'R', language: 'R', interpreter: 'R', kind: 'jupyter', active: false },
          { id: 'py', display_name: 'Python 3 (ipykernel)', language: 'python', interpreter: '/repo/.venv/bin/python', kind: 'jupyter', active: true },
        ], accelerators: [] };
      }
      if (url === '/ide/notebooks/execute') {
        if (String(body.code).includes('sleep')) await new Promise<void>((r) => { release = r; });
        return {
          session_id: 's1', interpreter: 'python', execution_count: 1, status: 'ok', elapsed_ms: 3,
          outputs: [{ output_type: 'stream', name: 'stdout', text: '3\n' }],
          variables: [{ name: 'special variables', var_type: '', preview: '' }, { name: 'x', var_type: 'int', preview: '3' }],
        };
      }
      return { ok: true };
    },
  };
  const { idePythonConsole } = loadSource(new URL('../src/modules/ide/console/ideConsoleState.svelte.ts', import.meta.url), {
    '../../../lib/api/client': { api },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => { asked += 1; return opts.trust ?? true; } } },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String((e as Error)?.message ?? e) },
    '../../../lib/toast.svelte': { toasts: { info: (t: string) => toasts.push(t), success: (t: string) => toasts.push(t) } },
    '../editor/ideNotebookModel': nbModel,
    '../ideStore.svelte': { ide },
    '../store/ideTypes': { streamIdeSse: () => new Promise(() => {}) },
    './ideConsoleOpen': { consoleHooks: hooks },
  }, { URLSearchParams, AbortController });
  return { pc: idePythonConsole, hooks, posts, toasts, ide, asked: () => asked, release: () => release?.() };
}

test('code runs on the project\'s Python kernel under the console path, with outputs and variables', async () => {
  const h = harness();
  assert.equal(await h.pc.run('x = 1 + 2\nprint(x)\n'), true);
  const exec = h.posts.find((p) => p.url === '/ide/notebooks/execute')!;
  assert.equal(exec.body.notebook_path, '/repo/.otto-python-console');
  assert.equal(exec.body.kernel_id, 'py', 'the Python kernel, never the R one');
  assert.equal(exec.body.code, 'x = 1 + 2\nprint(x)', 'trailing blank lines dropped');
  assert.equal(h.pc.kernels.length, 1);
  assert.equal(h.pc.entries.length, 1);
  assert.equal(h.pc.entries[0].count, 1);
  assert.equal(h.pc.entries[0].running, false);
  assert.equal(h.pc.entries[0].outputs[0].text, '3\n');
  assert.equal(JSON.stringify(h.pc.variables.map((v: { name: string }) => v.name)), '["x"]');
  assert.equal(JSON.stringify(h.pc.history), JSON.stringify(['x = 1 + 2\nprint(x)']));
});

test('blank code does not run, and nothing starts before code is run', async () => {
  const h = harness();
  assert.equal(await h.pc.run('   \n'), false);
  assert.ok(!h.posts.some((p) => p.url === '/ide/notebooks/execute'));
});

test('a second run while one runs is refused, not queued behind it', async () => {
  const h = harness();
  const first = h.pc.run('import time; time.sleep(5)');
  await new Promise((r) => setTimeout(r, 0));
  for (let i = 0; i < 5 && !h.pc.busy; i += 1) await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.pc.busy, true);
  assert.equal(await h.pc.run('print(1)'), false);
  assert.deepEqual(h.toasts, ['The console is still running']);
  h.release();
  assert.equal(await first, true);
  assert.equal(h.posts.filter((p) => p.url === '/ide/notebooks/execute').length, 1);
});

test('a project kernelspec asks first; declining runs nothing', async () => {
  const h = harness({
    trust: false,
    kernels: [{ id: 'ws', display_name: 'Project kernel', language: 'python', interpreter: 'python', kind: 'jupyter', active: false, needs_trust: true, argv_preview: 'python -m ipykernel' }],
  });
  assert.equal(await h.pc.run('print(1)'), false);
  assert.equal(h.asked(), 1);
  assert.ok(!h.posts.some((p) => p.url === '/ide/notebooks/execute'));
});

test('no Python kernel: says so instead of running', async () => {
  const h = harness({ kernels: [{ id: 'r', display_name: 'R', language: 'R', interpreter: 'R', kind: 'jupyter', active: true }] });
  assert.equal(await h.pc.run('print(1)'), false);
  assert.match(h.pc.error ?? '', /No Python kernel found/);
});

test('moving to another project stops the old kernel and starts a clean console', async () => {
  const h = harness();
  await h.pc.run('x = 3');
  h.ide.target = { kind: 'local', root: '/other' };
  h.hooks.sync?.(); // what the dock calls when the project changes
  const stop = h.posts.find((p) => p.url === '/ide/notebooks/shutdown')!;
  assert.equal(stop.body.notebook_path, '/repo/.otto-python-console');
  assert.equal((stop.body.target as { root: string }).root, '/repo');
  assert.equal(h.pc.entries.length, 0);
  assert.equal(h.pc.variables.length, 0);
});
