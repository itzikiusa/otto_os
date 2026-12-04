import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import * as plan from '../src/modules/vault/noteRenderPlan.ts';

// Loads noteRenderAsync.ts with a fake Worker so the lane bookkeeping can be
// driven message by message (sanitize/markdown stubbed: 'MAIN' = main-thread).
function load() {
  const src = readFileSync(new URL('../src/modules/vault/noteRenderAsync.ts', import.meta.url), 'utf8')
    .replace('import.meta.url', "'file:///w.js'");
  const js = ts.transpileModule(src, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const workers: FakeWorker[] = [];
  class FakeWorker {
    posted: { id: number; raw: string }[] = [];
    onmessage: ((e: { data: unknown }) => void) | null = null;
    onerror: (() => void) | null = null;
    constructor() { workers.push(this); }
    postMessage(m: { id: number; raw: string }) { this.posted.push(m); }
    terminate() {}
    reply(id: number, html: string) { this.onmessage?.({ data: { id, html } }); }
  }
  const mod = { exports: {} as Record<string, unknown> };
  const stubs: Record<string, unknown> = {
    '../../lib/sanitize': { sanitizeHtml: (h: string) => h },
    '../../lib/render/markdown': { postProcessVaultHtml: null, renderNote: () => 'MAIN', resolverFrom: () => null, stripFrontmatter: (s: string) => s },
    './noteRenderPlan': plan,
  };
  runInNewContext(js, { module: mod, exports: mod.exports, require: (p: string) => stubs[p] ?? {}, Worker: FakeWorker, URL, clearTimeout,
    // unref'd so the module's 60 s idle-terminate timer doesn't hold the run open
    setTimeout: (f: () => void, ms: number) => { const t = setTimeout(f, ms); t.unref(); return t; } });
  const render = mod.exports.renderNoteOffThread as (raw: string, out: unknown[], o: { lane?: string; isStale?: () => boolean }) => Promise<{ html: string; stale?: boolean; timedOut: boolean }>;
  return { render, workers };
}
const tickAll = () => new Promise((r) => setTimeout(r, 0));

test('a queued job on the lane does not supersede the current note (read lane stuck on plain preview)', async () => {
  const { render, workers } = load();
  let current = 'A';
  const a = render('A', [], { lane: 'read', isStale: () => current !== 'A' });
  current = 'B';
  const b = render('B', [], { lane: 'read', isStale: () => current !== 'B' });
  current = 'A'; // back on A before its render lands: B is stale, A is not
  workers[0].reply(workers[0].posted[0].id, '<p>A</p>');
  const ra = await a;
  assert.equal(ra.html, '<p>A</p>');
  assert.notEqual(ra.stale, true);
  assert.equal((await b).stale, true);
});

test('a worker reset starts queued lane jobs on a fresh worker instead of rejecting them', async () => {
  const { render, workers } = load();
  const a = render('A', [], { lane: 'split', isStale: () => false });
  const b = render('B', [], { lane: 'other', isStale: () => false });
  const c = render('C', [], { lane: 'split', isStale: () => false });
  workers[0].onerror?.(); // worker failed to load
  // In-flight jobs fall back to the main thread; the queued one is re-posted.
  assert.equal((await b).html, 'MAIN');
  void a;
  await tickAll();
  const fresh = workers[workers.length - 1];
  assert.notEqual(fresh, workers[0]);
  const posted = fresh.posted.find((m) => m.raw === 'C');
  assert.ok(posted, 'queued job reached the fresh worker');
  fresh.reply(posted.id, '<p>C</p>');
  assert.equal((await c).html, '<p>C</p>');
});
