import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { svelteClient } from './runesHarness.ts';
import { loadSource } from './sourceHarness.ts';

function fakeTimers() {
  let seq = 0;
  const pending = new Map<number, { fn: () => void; ms: number }>();
  return {
    setTimeout: (fn: () => void, ms: number) => {
      pending.set(++seq, { fn, ms });
      return seq;
    },
    clearTimeout: (id: number) => {
      pending.delete(id);
    },
    pending,
  };
}

test('pollWhileVisible with a reactive ms getter does not cause effect_update_depth_exceeded', async () => {
  const svelteMod = (await import(
    new URL('../node_modules/svelte/src/index-client.js', import.meta.url).href
  )) as { untrack: <T>(fn: () => T) => T };
  const rt = await svelteClient();
  const timers = fakeTimers();
  const lane = loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {});
  const pollPath = fileURLToPath(new URL('../src/lib/poll.ts', import.meta.url));
  const js = ts.transpileModule(readFileSync(pollPath, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, verbatimModuleSyntax: false },
  }).outputText;
  const exports: Record<string, unknown> = {};
  const req = (spec: string): unknown => {
    if (spec === './api/lane') return lane;
    if (spec === 'svelte') return svelteMod;
    throw new Error(`unexpected import ${spec}`);
  };
  new Function('exports', 'require', 'setTimeout', 'clearTimeout', js)(
    exports,
    req,
    timers.setTimeout,
    timers.clearTimeout,
  );
  const pollWhileVisible = exports.pollWhileVisible as (
    run: () => Promise<void>,
    opts: { ms: number; immediate?: boolean; jitter?: number },
  ) => { stop(): void };

  const pods = rt.state<string[]>([]);
  let runs = 0;
  const dispose = rt.effectRoot(() => {
    rt.effect(() => {
      runs++;
      // Mirrors WorkloadPods.svelte: write a fresh array inside untrack, then
      // create a poller whose `ms` getter reads `pods.length`.
      svelteMod.untrack(() => {
        rt.set(pods, []);
      });
      const t = pollWhileVisible(async () => {}, {
        get ms() {
          return rt.get(pods).length > 100 ? 30_000 : 10_000;
        },
        immediate: false,
        jitter: 0,
      });
      return () => t.stop();
    });
  });
  try {
    rt.flushSync();
    assert.equal(runs, 1, 'effect must settle after a single run');
    // Updating `pods` later (as a fetch completion does) must NOT re-run the
    // setup effect or tear down and recreate the poller.
    rt.set(pods, ['pod-a', 'pod-b']);
    rt.flushSync();
    assert.equal(runs, 1, 'pod list updates must not re-trigger the poller setup effect');
  } finally {
    dispose();
  }
});
