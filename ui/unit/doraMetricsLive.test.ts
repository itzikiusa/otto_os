import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createContext, runInContext } from 'node:vm';

/** The page script of the dora-metrics example plugin, on a stub page: what it
 *  follows by itself, how often it asks, and what it leaves alone. */
const html = readFileSync(new URL('../../examples/plugins/dora-metrics/ui/index.html', import.meta.url), 'utf8');
const script = html.slice(html.indexOf('<script>') + 8, html.indexOf('</script>'));

const FIELDS = ['tag-pattern', 'scan-depth', 'pfx-feature', 'pfx-release', 'pfx-hotfix'];

async function page() {
  const els: Record<string, any> = {};
  const element = (id: string) => (els[id] ??= {
    id, value: '', textContent: '', style: {}, inner: '', classes: new Set<string>(),
    get innerHTML() { return this.inner; },
    set innerHTML(v: string) {
      this.inner = v;
      // A select falls back to its first option, as in a browser.
      if (id === 'repo') this.value = /value="([^"]*)"/.exec(v)?.[1] ?? '';
    },
    classList: {
      add: (c: string) => els[id].classes.add(c), remove: (c: string) => els[id].classes.delete(c),
      toggle: (c: string) => (els[id].classes.has(c) ? els[id].classes.delete(c) : els[id].classes.add(c)),
      contains: (c: string) => els[id].classes.has(c),
    },
    querySelectorAll: () => [], prepend() {}, contains: () => false,
  });
  const server = {
    repos: [{ id: 'r1', name: 'One' }, { id: 'r2', name: 'Two' }] as object[],
    config: { deploy_tag_pattern: 'deployed', scan_depth: 5000, branch_prefixes: { feature: ['feature/'], release: [], hotfix: [] } } as Record<string, any>,
    metrics: { df_per_week: 1 } as object,
    down: false, slow: 0, asked: [] as string[],
  };
  const handlers: Record<string, (ev?: any) => any> = {};
  const timers: { fn: () => any; ms: number }[] = [];
  let clock = 0;
  let selected = false;
  const parent = { postMessage() {} };
  const document: Record<string, any> = {
    hidden: false, activeElement: null, scrollingElement: { scrollTop: 0 },
    documentElement: { style: { setProperty() {} }, dataset: {} },
    getElementById: element, addEventListener: (k: string, f: () => any) => { handlers[k] = f; },
  };
  const window: Record<string, any> = {
    parent, addEventListener: (k: string, f: () => any) => { handlers[k] = f; },
    getSelection: () => ({ isCollapsed: !selected }),
  };
  element('days').value = '30';
  const ctx: Record<string, any> = createContext({
    window, document, console, encodeURIComponent,
    getComputedStyle: () => ({ getPropertyValue: () => '#000000' }),
    Date: { now: () => clock },
    setTimeout: (fn: () => any, ms: number) => timers.push({ fn, ms }),
    clearTimeout: () => { timers.length = 0; },
    fetch: async (url: string, opts?: { method?: string; body?: string }) => {
      server.asked.push(url);
      if (server.down) return { ok: false, status: 502, json: async () => ({ error: 'offline' }) };
      if (opts?.method === 'PUT') server.config = JSON.parse(opts.body!);
      if (url.startsWith('/metrics')) clock += server.slow;
      const body = url === '/repos' ? server.repos : url === '/config' ? server.config : server.metrics;
      const copy = JSON.stringify(body);
      return { ok: true, status: 200, json: async () => JSON.parse(copy) };
    },
  });
  runInContext(script, ctx);
  const drawn: object[] = [];
  runInContext('var __seen = (m) => { LAST = m; };', ctx);
  ctx.render = (m: object) => { ctx.__seen(m); drawn.push(m); els.out.classList.remove('loading'); };
  await handlers.message({ source: parent, data: { type: 'otto:init', apiBase: '', token: 't' } });
  await new Promise((r) => setImmediate(r));
  const next = async () => {
    const t = timers.pop()!;
    server.asked.length = 0;
    const pending = t.fn();
    assert.equal(els.out.classes.has('loading'), false, 'no loading state');
    await pending;
    return t.ms;
  };
  return { ctx, els, server, drawn, timers, next, document, handlers, select: (on: boolean) => { selected = on; } };
}

test('DORA Metrics: new deploys show by themselves; unchanged figures are not drawn again', async () => {
  const p = await page();
  assert.equal(p.drawn.length, 1);
  assert.equal(await p.next(), 60_000);
  assert.equal(p.drawn.length, 1);
  p.server.metrics = { df_per_week: 2 };
  await p.next();
  assert.deepEqual(JSON.parse(JSON.stringify(p.drawn[1])), { df_per_week: 2 });
});

test('DORA Metrics: a slow history is read rarely, a failing one less and less, and a hidden page not at all', async () => {
  const p = await page();
  p.server.slow = 6_000;
  await p.next();
  p.server.down = true;
  assert.equal(await p.next(), 300_000, '50 times as long as the read took');
  assert.equal(p.els.err.textContent, '', 'a background failure says nothing');
  assert.equal(await p.next(), 600_000);
  p.document.hidden = true;
  await p.next();
  assert.equal(p.server.asked.length, 0);
  p.server.down = false;
  p.server.metrics = { df_per_week: 3 };
  p.document.hidden = false;
  await p.handlers.visibilitychange();
  assert.equal(p.drawn.length, 2, 'read once the page is seen again');
});

test('DORA Metrics: selected text and a read asked for here are left alone', async () => {
  const p = await page();
  p.server.metrics = { df_per_week: 2 };
  p.select(true);
  await p.next();
  assert.equal(p.drawn.length, 1);
  p.select(false);
  await p.next();
  assert.equal(p.drawn.length, 2);

  // The person picks another repository while the background read is under way.
  p.server.metrics = { df_per_week: 4 };
  const pending = p.timers.pop()!.fn();
  p.els.repo.value = 'r2';
  await Promise.all([p.ctx.run(), pending]);
  assert.equal(p.drawn.length, 3, 'one answer, for the repository they picked');
});

test('DORA Metrics: repositories follow and the chosen one stays', async () => {
  const p = await page();
  p.els.repo.value = 'r2';
  p.server.repos = [{ id: 'r0', name: 'New' }, ...p.server.repos];
  p.document.activeElement = p.els.repo;
  await p.next();
  assert.doesNotMatch(p.els.repo.innerHTML, /New/, 'not while the list is in use');
  p.document.activeElement = null;
  await p.next();
  assert.match(p.els.repo.innerHTML, /New/);
  assert.equal(p.els.repo.value, 'r2');
  assert.ok(p.server.asked.some((u) => u.startsWith('/metrics?repo=r2')));
});

test('DORA Metrics: settings saved elsewhere fill an untouched form and never typed text', async () => {
  const p = await page();
  assert.deepEqual(FIELDS.map((f) => String(p.els[f].value)), ['deployed', '5000', 'feature/', '', '']);
  p.server.config = { ...p.server.config, deploy_tag_pattern: 'live' };
  await p.next();
  assert.equal(p.els['tag-pattern'].value, 'live');
  assert.equal(p.drawn.length, 2, 'the method note names the pattern');
  assert.equal(p.els['cfg-note'].textContent, '');

  p.els['config-card'].classList.add('open');
  p.els['tag-pattern'].value = 'mine';
  p.server.config = { ...p.server.config, scan_depth: 900 };
  await p.next();
  assert.equal(p.els['tag-pattern'].value, 'mine');
  assert.match(p.els['cfg-note'].textContent, /another window/);
  p.els['config-card'].classList.remove('open');
  await p.next();
  assert.equal(p.els['tag-pattern'].value, 'mine', 'closing the form does not drop what was typed');

  await p.els['save-config'].onclick();
  assert.equal(p.server.config.deploy_tag_pattern, 'mine');
  assert.equal(p.els['cfg-note'].textContent, '');
  await p.next();
  assert.equal(p.els['cfg-note'].textContent, '');
});
