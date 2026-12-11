#!/usr/bin/env node
// ─────────────────────────────────────────────────────────────────────────────
// Jenkins page bench: one journey + a polling load, against REAL daemons that
// talk to a REAL stand-in Jenkins (an HTTP server in this process whose answer
// times are the owner's p50s), driven in headless Chromium on each daemon's
// OWN embedded UI (so UI and daemon are always the same version).
//
//   cd ui && node scripts/jenkins-bench.mjs [--next <ottod>] [--runs 3] [--idle 60]
//          [--load 60] [--only journey|load] [--versions v0.7.14,v0.7.15,next]
//          [--out <report.md>]
//
// --next: an ottod built WITH the embedded UI (default <repo>/target/dist/ottod:
//   cd ui && npm run build && cd .. && cargo build --profile dist -p ottod --features embed-ui).
// v0.7.14 / v0.7.15: the release .app's ottod sidecar, downloaded once with
//   gh release download (cached in $TMPDIR/otto-jenkins-bench).
// Every daemon runs on a throwaway data dir + free port, file-backed secrets,
// OTTO_E2E=1; all are stopped and their dirs removed at the end. Not run by CI
// (a plain script, not a spec).
//
// Journey (per run, fresh data dir): 1 open CI cold (daemon just restarted,
// never served this Jenkins) · 2 pick a job · 3 pick a finished build ·
// 4 its log · 5 History tab · 6 five History picks · 7 back to the first job ·
// 8 reload · 9 daemon restart, same view · 10 a build waiting for input, 60 s ·
// 11 a running build, 60 s. ms = trigger → content on screen (rAF poll);
// reqs = requests the stand-in Jenkins got until it was quiet for 1 s.
// Load: 1, 5, 20 build pages open (half running) → ottod CPU % / RSS every 1 s.
// ─────────────────────────────────────────────────────────────────────────────
import { chromium } from '@playwright/test';
import { spawn, execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const arg = (k, d) => { const i = process.argv.indexOf('--' + k); return i > 0 ? process.argv[i + 1] : d; };
const REPO = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const RUNS = Number(arg('runs', 3));
const IDLE = Number(arg('idle', 60)) * 1000;
const LOAD = Number(arg('load', 60)) * 1000;
const ONLY = arg('only', '');
const TRACE = process.argv.includes('--trace'); // print steps 3-4's /api and Jenkins timeline
const OUT = arg('out', join(REPO, 'ui/test-results/jenkins-bench.md'));
const CACHE = join(tmpdir(), 'otto-jenkins-bench');
const VERSIONS = arg('versions', 'v0.7.14,v0.7.15,next').split(',');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.error('[bench]', ...a);

// ── The stand-in Jenkins ─────────────────────────────────────────────────────
// p50 answer times (ms) the owner measured on his controller.
const DELAY = { jobs: 320, job: 310, build: 100, log: 85, status: 100, pins: 250, input: 115, history: 120, other: 100 };
const MAIN = 'team-00/svc-00', WAIT = 'team-00/svc-02', RUN = 'team-00/svc-03';
const STAGES = ['Checkout', 'Build', 'Test', 'Deploy'];
function jobsModel() {
  const jobs = new Map(); // full name → { last, state: done | running | paused }
  for (let k = 0; k < 10; k++) jobs.set('team-00/svc-0' + k, { last: k === 0 ? 120 : k === 1 ? 40 : k === 2 ? 12 : k === 3 ? 14 : 20, state: k === 2 ? 'paused' : k === 3 ? 'running' : 'done' });
  // The load pages: team-01, even = running, odd = finished.
  for (let k = 0; k < 20; k++) jobs.set('team-01/svc-' + String(k).padStart(2, '0'), { last: 30, state: k % 2 ? 'done' : 'running' });
  for (let f = 2; f < 5; f++) for (let k = 0; k < 10; k++) jobs.set('team-0' + f + '/svc-0' + k, { last: 10, state: 'done' });
  return jobs;
}

function standIn({ paused = true } = {}) {
  const jobs = jobsModel();
  // The landing rule opens a build waiting for input first: the load pages need none.
  if (!paused) jobs.get(WAIT).state = 'done';
  const t0 = Date.now();
  const reqs = [];
  const live = (j, n) => j && n === j.last && j.state !== 'done';
  const ts = (j, n) => t0 - (j.last - n) * 3_600_000;
  const build = (full, j, n) => ({
    _class: 'org.jenkinsci.plugins.workflow.job.WorkflowRun', number: n, url: '/job/' + full.replace('/', '/job/') + '/' + n + '/',
    building: live(j, n), result: live(j, n) ? null : n % 7 === 0 ? 'FAILURE' : 'SUCCESS', timestamp: ts(j, n),
    duration: live(j, n) ? 0 : 240_000, estimatedDuration: 300_000, displayName: '#' + n, description: null,
    actions: [{ _class: 'hudson.model.CauseAction', causes: [{ shortDescription: 'Started by user Dana Acme' }] },
      { _class: 'hudson.model.ParametersAction', parameters: [{ name: 'ENV', value: 'dev' }] }],
    artifacts: [{ fileName: 'app.jar', relativePath: 'build/app.jar' }], changeSets: [{ items: [{ commitId: 'abc' + n, msg: 'Change ' + n, author: { fullName: 'Dana Acme' } }] }],
  });
  const stageState = (j, n, i) => (!live(j, n) || i < STAGES.length - 1 ? 'SUCCESS' : j.state === 'paused' ? 'PAUSED' : 'RUNNING');
  const logOf = (j, n) => {
    const growing = live(j, n) && j.state === 'running';
    const per = growing ? 50 + Math.floor((Date.now() - t0) / 1000) * 5 : 200;
    let s = 'Started by user Dana Acme\n[Pipeline] Start of Pipeline\n';
    STAGES.forEach((st, i) => {
      s += '[Pipeline] stage\n[Pipeline] { (' + st + ')\n';
      for (let k = 0; k < (i === STAGES.length - 1 && live(j, n) ? per : 200); k++) s += '+ make ' + st.toLowerCase() + '-' + k + '\nok ' + k + '\n';
      if (!(live(j, n) && i === STAGES.length - 1)) s += '[Pipeline] }\n[Pipeline] // stage\n';
    });
    if (live(j, n) && j.state === 'paused') s += '[Pipeline] input\nDeploy to acme-staging?\nProceed or Abort\n';
    if (!live(j, n)) s += '[Pipeline] End of Pipeline\nFinished: ' + build('', j, n).result + '\n';
    return s;
  };
  const tree = (names) => [...new Set([...jobs.keys()].map((k) => k.split('/')[0]))].map((f) => ({
    _class: 'com.cloudbees.hudson.plugins.folder.Folder', name: f, url: '/job/' + f + '/',
    jobs: [...jobs].filter(([k]) => k.startsWith(f + '/')).map(([k, j]) => ({ _class: 'org.jenkinsci.plugins.workflow.job.WorkflowJob', name: k.split('/')[1], url: '/job/' + f + '/job/' + k.split('/')[1] + '/',
      color: j.state === 'done' ? 'blue' : 'blue_anime', lastBuild: { number: j.last, building: j.state !== 'done', result: j.state === 'done' ? 'SUCCESS' : null, timestamp: ts(j, j.last), duration: 0 } })),
  })).filter((f) => !names || f.name === names);

  function answer(method, path, query) {
    const segs = path.split('/').filter(Boolean);
    const names = [];
    let i = 0;
    while (segs[i] === 'job' && segs[i + 1]) { names.push(decodeURIComponent(segs[i + 1])); i += 2; }
    const rest = segs.slice(i).join('/');
    const full = names.join('/');
    const j = jobs.get(full);
    const q = decodeURIComponent(query);
    const json = (cat, body) => ({ cat, body: JSON.stringify(body), type: 'application/json' });
    if (!full) {
      if (rest === 'api/json') return json(q.includes('jobs[') ? 'jobs' : 'other', { _class: 'hudson.model.Hudson', jobs: tree() });
      if (rest === 'queue/api/json') return json('status', { items: [] });
      if (rest === 'computer/api/json') return json('status', { busyExecutors: 2, totalExecutors: 8, computer: [{ displayName: 'built-in', offline: false, numExecutors: 8, idle: false, assignedLabels: [], executors: [], oneOffExecutors: [] }] });
      if (rest === 'me/api/json') return json('other', { id: 'otto', fullName: 'Otto Bench' });
      if (rest === 'pluginManager/api/json') return json('other', { plugins: [{ shortName: 'pipeline-graph-view' }, { shortName: 'pipeline-stage-view' }] });
      return { cat: 'other', status: 404 };
    }
    if (!j) {
      if (names.length === 1 && rest === 'api/json') return json('jobs', { _class: 'com.cloudbees.hudson.plugins.folder.Folder', name: full, jobs: tree(full)[0]?.jobs ?? [] });
      return { cat: 'other', status: 404 };
    }
    const range = (key) => { const m = new RegExp(key + '\\[.*\\]\\{(\\d+),(\\d+)\\}').exec(q); return m ? [Number(m[1]), Number(m[2])] : [0, 100]; };
    const nums = (a, b) => Array.from({ length: j.last }, (_, k) => j.last - k).slice(a, b);
    if (rest === '') return { cat: 'job', body: '<html><a href="build?delay=0sec">Build Now</a></html>', type: 'text/html' };
    if (rest === 'api/json') {
      if (q.includes('lastBuild[')) return json('pins', { lastBuild: build(full, j, j.last) });
      if (q.includes('allBuilds[')) return json('job', { allBuilds: nums(...range('allBuilds')).map((n) => build(full, j, n)) });
      if (q.includes('property[')) return json('job', { property: [] });
      if (q.includes('nextBuildNumber')) return json('job', { nextBuildNumber: j.last + 1 });
      return json('job', { _class: 'org.jenkinsci.plugins.workflow.job.WorkflowJob', name: names.at(-1), color: 'blue', builds: nums(...range('builds')).map((n) => build(full, j, n)), lastBuild: build(full, j, j.last) });
    }
    const m = /^(\d+)(?:\/(.*))?$/.exec(rest);
    const n = m ? Number(m[1]) : 0;
    if (!m || n < 1 || n > j.last) return { cat: 'other', status: 404 };
    const what = m[2] ?? '';
    if (what === 'api/json') {
      if (q.includes('executions[')) return json('input', { actions: [] });
      return json(q.startsWith('tree=number,result,building,timestamp,duration,displayName,description') ? 'history' : 'build', build(full, j, n));
    }
    if (what === 'stages/tree') return json('history', { data: { complete: !live(j, n), stages: STAGES.map((s, k) => ({ id: String(k + 3), name: s, state: stageState(j, n, k), startTimeMillis: ts(j, n) + k * 60_000, totalDurationMillis: 60_000 })) } });
    if (what === 'wfapi/describe') return json('history', { id: String(n), name: '#' + n, status: live(j, n) ? (j.state === 'paused' ? 'PAUSED_PENDING_INPUT' : 'IN_PROGRESS') : 'SUCCESS', stages: STAGES.map((s, k) => ({ id: String(k + 3), name: s, status: stageState(j, n, k) === 'SUCCESS' ? 'SUCCESS' : stageState(j, n, k) === 'PAUSED' ? 'PAUSED_PENDING_INPUT' : 'IN_PROGRESS', startTimeMillis: ts(j, n) + k * 60_000, durationMillis: 60_000 })) });
    if (what.startsWith('testReport/')) return json('build', q.includes('suites') ? { suites: [] } : { failCount: 0, passCount: 120, skipCount: 2 });
    if (what === 'logText/progressiveText') {
      const text = logOf(j, n);
      const start = Number(/start=(\d+)/.exec(q)?.[1] ?? 0);
      return { cat: 'log', body: method === 'HEAD' ? '' : text.slice(Math.min(start, text.length)), type: 'text/plain', headers: { 'x-text-size': String(Buffer.byteLength(text)), 'x-more-data': String(live(j, n)) } };
    }
    if (what === 'wfapi/pendingInputActions') {
      const b = '/job/' + full.replace('/', '/job/') + '/' + n + '/';
      return json('input', live(j, n) && j.state === 'paused' ? [{ id: 'Ok1', proceedText: 'Proceed', message: 'Deploy to acme-staging?', inputs: [], proceedUrl: b + 'wfapi/inputSubmit?inputId=Ok1', abortUrl: b + 'input/Ok1/abort', redirectApprovalUrl: b + 'input/' }] : []);
    }
    if (what.startsWith('execution/node/')) return json('input', what.endsWith('log') ? { text: '' } : { stageFlowNodes: [] });
    return { cat: 'other', status: 404 };
  }

  const server = createServer((req, res) => {
    const u = new URL(req.url, 'http://x');
    const a = answer(req.method, u.pathname, u.search.slice(1));
    const r = { t: Date.now(), cat: a.cat, path: req.method + ' ' + u.pathname + u.search };
    reqs.push(r);
    setTimeout(() => {
      res.writeHead(a.status ?? 200, { 'content-type': a.type ?? 'text/plain', ...(a.headers ?? {}) });
      res.end(a.body ?? '');
      r.end = Date.now();
    }, DELAY[a.cat]);
  });
  return new Promise((ok) => server.listen(0, '127.0.0.1', () => ok({ server, reqs, port: server.address().port, close: () => { server.closeAllConnections(); server.close(); } })));
}

// ── Daemons ──────────────────────────────────────────────────────────────────
function binOf(v) {
  if (v === 'next') return resolve(arg('next', join(REPO, 'target/dist/ottod')));
  const bin = join(CACHE, v, 'Otto.app/Contents/MacOS/ottod');
  if (!existsSync(bin)) {
    mkdirSync(join(CACHE, v), { recursive: true });
    log('downloading', v);
    execFileSync('gh', ['release', 'download', v, '--repo', 'itzikiusa/otto_os', '-D', join(CACHE, v), '-p', '*.app.tar.gz', '--clobber'], { stdio: 'inherit' });
    const tgz = readdirSync(join(CACHE, v)).find((f) => f.endsWith('.app.tar.gz'));
    execFileSync('tar', ['-xzf', join(CACHE, v, tgz), '-C', join(CACHE, v)]);
  }
  return bin;
}
const freePort = () => new Promise((ok) => { const s = createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => ok(p)); }); });
const live = new Set();
for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => { for (const d of live) { try { process.kill(-d.pid, 'SIGKILL'); } catch { /* gone */ } cleanup(d.dir); } process.exit(130); });
async function daemon(bin, dir, port) {
  const env = { ...process.env, OTTO_DATA_DIR: dir, OTTO_PORT: String(port), OTTO_E2E: '1', OTTO_SELF_IMPROVE: '0', OTTO_CLI_UPDATE: '0',
    OTTO_SECRETS: 'file', OTTO_SECRETS_ALLOW_PLAINTEXT: '1', OTTO_TAILSCALE_CLI: join(dir, 'no-tailscale'), CLAUDE_BIN: '/nonexistent/otto-bench',
    OTTO_PLUGINS_HOME: join(dir, 'plugins-home'), OTTO_SCRATCHES_HOME: dir + '-scratches', OTTO_CONTEXT_ROOT: join(dir, 'context'), OTTO_IDE_BUILD_CACHE_DIR: join(dir, 'ide-builds') };
  const child = spawn(bin, [], { env, stdio: ['ignore', 'ignore', 'ignore'], detached: true });
  const d = { child, pid: child.pid, dir, port, base: 'http://127.0.0.1:' + port };
  live.add(d);
  for (let i = 0; i < 240; i++) {
    if (await fetch(d.base + '/api/v1/health').then((r) => r.ok, () => false)) return d;
    await sleep(250);
  }
  throw new Error('daemon never healthy: ' + bin);
}
async function stop(d) {
  try { process.kill(-d.pid, 'SIGTERM'); } catch { /* gone */ }
  for (let i = 0; i < 40 && d.child.exitCode === null && d.child.signalCode === null; i++) await sleep(250);
  try { process.kill(-d.pid, 'SIGKILL'); } catch { /* gone */ }
  try { execFileSync('pkill', ['-9', '-f', d.dir]); } catch { /* none left */ }
  live.delete(d);
}
function cleanup(dir) {
  try { execFileSync('pkill', ['-9', '-f', dir]); } catch { /* none left */ }
  rmSync(dir, { recursive: true, force: true });
  rmSync(dir + '-scratches', { recursive: true, force: true });
}
const api = (d, token, method, path, body) => fetch(d.base + '/api/v1' + path, { method, headers: { 'content-type': 'application/json', ...(token ? { authorization: 'Bearer ' + token } : {}) }, body: body && JSON.stringify(body) })
  .then(async (r) => { if (!r.ok) throw new Error(method + ' ' + path + ': ' + r.status + ' ' + (await r.text())); return r.json(); });

/** A fresh daemon on a new data dir with the stand-in as its one controller, then restarted (cold). */
async function setup(bin, jenkinsPort) {
  const dir = mkdtempSync(join(tmpdir(), 'jbench-'));
  const port = await freePort();
  let d = await daemon(bin, dir, port);
  if (!(await fetch(d.base + '/').then((r) => r.text(), () => '')).includes('<html')) throw new Error(bin + ' serves no embedded UI (build with --features embed-ui)');
  const { token } = await api(d, null, 'POST', '/onboarding/root', { password: 'otto-bench-password', display_name: 'Bench' });
  const ctl = await api(d, token, 'POST', '/jenkins/controllers', { name: 'acme-ci', url: 'http://127.0.0.1:' + jenkinsPort + '/', username: 'otto', token: 'bench-token', allow_private: true, environment: 'dev' });
  await stop(d);
  d = await daemon(bin, dir, port);
  return { d, dir, port, token, id: ctl.id };
}
async function browserFor(s) {
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block', storageState: { cookies: [], origins: [{ origin: s.d.base, localStorage: [
    { name: 'otto_token', value: s.token }, { name: 'otto_base', value: s.d.base }, { name: 'otto.lastSelection.jenkins.controller', value: s.id },
    { name: 'otto.lastSelection.ci.connection', value: s.id }, { name: 'otto.lastSelection.jenkins.job.' + s.id, value: 'team-00/svc-01' } ] }] } });
  return { browser, ctx };
}

// ── Journey ──────────────────────────────────────────────────────────────────
const BUILD = (n) => '[data-testid="jk-build"]' + (n ? '[data-number="' + n + '"]' : '');
const LOG = '[data-testid="jk-loglist"] [data-testid="jk-log-stage-row"], [data-testid="jk-loglist"] [data-testid="jk-log-block-row"]';
async function quiet(st, ms = 1000, max = 8000) {
  const until = Date.now() + max;
  while (Date.now() < until) {
    const last = Math.max(0, ...st.reqs.slice(-20).map((r) => r.end ?? Date.now()));
    if (st.reqs.every((r) => r.end) && Date.now() - last >= ms) return;
    await sleep(100);
  }
}
async function shown(page, sels) {
  const h = await page.waitForFunction((ss) => ss.every((s) => document.querySelector(s)) && performance.timeOrigin + performance.now(), sels, { polling: 'raf', timeout: 60_000 });
  return h.jsonValue();
}
async function reveal(page, full) {
  const row = page.getByTestId('jk-job-' + full);
  if (await row.count()) return;
  const folder = page.getByTestId('jk-job-' + full.split('/')[0]);
  await page.getByRole('tree').hover();
  await page.mouse.wheel(0, -100_000);
  for (let i = 0; i < 60 && !(await row.count()); i++) {
    if (await folder.count()) { await folder.click(); if (await row.count()) break; }
    await page.mouse.wheel(0, 300);
  }
}

async function journey(bin) {
  const st = await standIn();
  const s = await setup(bin, st.port);
  const { browser, ctx } = await browserFor(s);
  const out = {};
  let page = await ctx.newPage();
  page.setDefaultTimeout(30_000);
  await ctx.addInitScript(() => addEventListener('pointerdown', () => (window.__t0 = performance.timeOrigin + performance.now()), true));
  /** Every /api call of the page: start, end, and the daemon's X-Otto-Refreshing answer. */
  const watch = (p) => {
    p.reqs = [];
    p.on('request', (r) => { if (r.url().includes('/api/')) p.reqs.push({ req: r, start: Date.now(), url: r.method() + ' ' + r.url().replace(/^.*\/api\/v1/, '').replace(/\/jenkins\/controllers\/[^/]+/, '').slice(0, 120) }); });
    p.on('response', (r) => { const x = p.reqs.find((q) => q.req === r.request()); if (x) x.refreshing = r.headers()['x-otto-refreshing']; });
    p.on('requestfinished', (r) => { const x = p.reqs.find((q) => q.req === r); if (x) x.end = Date.now(); });
  };
  watch(page);
  /** A click step is timed from the press (pointerdown), not from Playwright's click call (which waits for the element to be stable first). */
  async function step(key, trigger, sels, { t0At, click } = {}) {
    const mark = st.reqs.length;
    const seen = page.reqs.length;
    let t0 = t0At ?? Date.now();
    const call = t0;
    try {
      await page.evaluate(() => (window.__t0 = 0)).catch(() => {});
      await trigger();
      const at = await shown(page, sels);
      if (click) t0 = (await page.evaluate(() => window.__t0)) || t0;
      await quiet(st);
      out[key] = { ms: Math.round(at - t0), reqs: st.reqs.length - mark };
      if (TRACE && /^[6789]/.test(key)) {
        const nav = /^[89]/.test(key) ? await page.evaluate(() => {
          const o = performance.timeOrigin;
          const n = performance.getEntriesByType('navigation')[0];
          const js = performance.getEntriesByType('resource').filter((e) => /\.js(\?|$)/.test(e.name)).map((e) => [e.name.split('/').pop(), o + e.responseEnd]);
          return { start: o, doc: o + n.responseEnd, dcl: o + n.domContentLoadedEventEnd, load: o + n.loadEventEnd, main: js.find(([f]) => /^index-/.test(f)), ci: js.filter(([f]) => /ci|jenkins/i.test(f)) };
        }) : null;
        const rel = (x) => Math.round(x - t0);
        log(key + (click ? ' (press +' + rel(t0) + ' after the click call at ' + Math.round(call - t0) + ')' : ''), '\n  ' + [
          ...(nav ? ['nav start +' + rel(nav.start) + ', document +' + rel(nav.doc) + ', DOMContentLoaded +' + rel(nav.dcl) + ', load +' + rel(nav.load) + ', main bundle ' + (nav.main ? nav.main[0] + ' +' + rel(nav.main[1]) : '?') + ', CI chunks ' + nav.ci.map(([f, e]) => f + ' +' + rel(e)).join(' ')] : []),
          ...page.reqs.slice(seen).filter((r) => r.start <= at + 50).map((r) => 'ui  +' + rel(r.start) + '..' + (r.end ? rel(r.end) : '?') + (r.refreshing ? ' [X-Otto-Refreshing: ' + r.refreshing + ']' : '') + ' ' + r.url),
          ...st.reqs.slice(mark).filter((r) => r.t <= at + 50).map((r) => 'jen +' + rel(r.t) + '..' + rel(r.end) + ' ' + r.cat + ' ' + r.path.slice(0, 120)),
          'content +' + rel(at)].join('\n  '));
      }
    } catch (e) {
      out[key] = { error: String(e).split('\n')[0].slice(0, 100) };
      log(key, out[key].error);
    }
    return t0;
  }
  async function pickLog(k1, k2, n) {
    const mark = st.reqs.length;
    const seen = page.reqs.length;
    let t0 = Date.now();
    try {
      await page.getByTestId('jk-build-pick').click();
      await page.getByRole('menuitemcheckbox', { name: new RegExp('^#' + n + '\\b') }).click();
      const [a, b] = await Promise.all([shown(page, [BUILD(n)]), shown(page, [BUILD(n), LOG])]);
      t0 = await page.evaluate(() => window.__t0); // the menu item's pointerdown, not the menu's opening
      await quiet(st);
      out[k1] = { ms: Math.round(a - t0), reqs: st.reqs.slice(mark).filter((r) => r.t <= a).length };
      out[k2] = { ms: Math.round(b - t0), reqs: st.reqs.length - mark };
      if (TRACE) log(k2, '\n  ' + [...page.reqs.slice(seen).map((r) => 'ui  +' + (r.start - t0) + '..' + (r.end ? r.end - t0 : '?') + ' ' + r.url),
        ...st.reqs.slice(mark).map((r) => 'jen +' + (r.t - t0) + '..' + (r.end - t0) + ' ' + r.cat + ' ' + r.path), 'shown header +' + Math.round(a - t0) + ' log +' + Math.round(b - t0)].join('\n  '));
    } catch (e) {
      out[k1] = out[k2] = { error: String(e).split('\n')[0].slice(0, 100) };
    }
  }
  try {
    st.reqs.length = 0;
    await step('1 open CI cold', () => page.goto(s.d.base + '/#/ci'), [BUILD(), LOG]);
    const first = await page.evaluate((id) => localStorage.getItem('otto.lastSelection.jenkins.job.' + id), s.id);
    const firstNo = await page.locator(BUILD()).getAttribute('data-number').catch(() => null);
    await reveal(page, MAIN);
    await step('2 pick a job', () => page.getByTestId('jk-job-' + MAIN).click(), [BUILD(120)], { click: true });
    // 3 + 4: a finished build from the header's picker; its log (Log is the default tab).
    // 3 + 4: a finished build from the header's picker; its log (Log is the default tab).
    // Both are watched from the click (waiting for 3's quiet first would add ≥ 1 s to 4).
    await pickLog('3 pick a finished build', '4 open its log', 119);
    await step('5 History tab', () => page.getByRole('tab', { name: /^History/ }).click(), ['[data-testid^="jk-history-row-"]'], { click: true });
    const picks = [];
    const mark6 = st.reqs.length;
    for (const n of [117, 116, 115, 114, 113]) {
      if (!(await page.getByTestId('jk-history-row-' + n).count())) await page.getByRole('tab', { name: /^History/ }).click().catch(() => {});
      await step('6 pick', () => page.getByTestId('jk-history-row-' + n).click(), [BUILD(n)], { click: true });
      picks.push(out['6 pick']);
    }
    delete out['6 pick'];
    await page.getByRole('tab', { name: /^Log/ }).click();
    await shown(page, [BUILD(113), LOG]);
    await pickLog('6b back to a build seen before', '6b … its log', 119);
    out['6 five History picks (median ms)'] = picks.some((p) => p.error) ? { error: picks.find((p) => p.error).error } : { ms: median(picks.map((p) => p.ms)), reqs: st.reqs.length - mark6, each: picks.map((p) => p.ms) };
    out.landed = { job: first, number: firstNo };
    await page.getByRole('tab', { name: /^Log/ }).click(); // the come-back view is a build's log
    await shown(page, [LOG]);
    if (first) await reveal(page, first);
    await step('7 back to the first job', () => page.getByTestId('jk-job-' + first).click(), [BUILD(firstNo), LOG], { click: true });
    await step('8 reload the window', () => page.reload(), [BUILD(firstNo), LOG]);
    await page.close();
    await stop(s.d);
    s.d = await daemon(bin, s.dir, s.port);
    page = await ctx.newPage();
    page.setDefaultTimeout(30_000);
    watch(page);
    await step('9 daemon restart, same view', () => page.goto(s.d.base + '/#/ci'), [BUILD(firstNo), LOG]);
    for (const [key, full, n] of [['10 waiting for input, ' + IDLE / 1000 + ' s', WAIT, 12], ['11 running build, ' + IDLE / 1000 + ' s', RUN, 14]]) {
      try {
        await reveal(page, full);
        await page.getByTestId('jk-job-' + full).click();
        await shown(page, [BUILD(n)]);
        await sleep(3000);
        const mark = st.reqs.length;
        await sleep(IDLE);
        const mine = st.reqs.slice(mark);
        const cats = {};
        for (const r of mine) cats[r.cat] = (cats[r.cat] ?? 0) + 1;
        out[key] = { perMin: Math.round((mine.length * 60_000) / IDLE), cats };
      } catch (e) {
        out[key] = { error: String(e).split('\n')[0].slice(0, 100) };
      }
    }
  } finally {
    await browser.close();
    await stop(s.d);
    st.close();
    cleanup(s.dir);
  }
  return out;
}

// ── Load: CPU / RSS with N build pages polling ───────────────────────────────
function sample(pid) {
  try {
    const [cpu, rss, time] = execFileSync('ps', ['-o', '%cpu=,rss=,time=', '-p', String(pid)], { encoding: 'utf8' }).trim().split(/\s+/);
    const t = time.split(':').map(Number);
    return { cpu: Number(cpu), rss: Number(rss) / 1024, secs: t.reduce((a, x) => a * 60 + x, 0) };
  } catch { return null; }
}
async function load(bin) {
  const st = await standIn({ paused: false });
  const s = await setup(bin, st.port);
  const { browser, ctx } = await browserFor(s);
  const out = {};
  try {
    for (const n of [1, 5, 20]) {
      const pages = [];
      const opened = [];
      for (let i = 0; i < n; i++) {
        const full = 'team-01/svc-' + String(i).padStart(2, '0');
        const p = await ctx.newPage();
        p.setDefaultTimeout(30_000);
        pages.push(p);
        await p.goto(s.d.base + '/#/ci');
        opened.push(await shown(p, [BUILD()]).then(() => reveal(p, full)).then(() => p.getByTestId('jk-job-' + full).click()).then(() => shown(p, [BUILD(30)])).then(() => 1, () => 0));
      }
      await sleep(5000);
      const mark = st.reqs.length;
      const xs = [];
      const end = Date.now() + LOAD;
      while (Date.now() < end) { const x = sample(s.d.pid); if (x) xs.push(x); await sleep(1000); }
      const cpu = xs.map((x) => x.cpu);
      out[n] = { meanCpu: +(cpu.reduce((a, b) => a + b, 0) / cpu.length).toFixed(1), maxCpu: Math.max(...cpu), cpuSecs: +(xs.at(-1).secs - xs[0].secs).toFixed(2),
        rssStart: Math.round(xs[0].rss), rssEnd: Math.round(xs.at(-1).rss), opened: opened.reduce((a, b) => a + b, 0), upstreamPerMin: Math.round(((st.reqs.length - mark) * 60_000) / LOAD) };
      log('load', n, JSON.stringify(out[n]));
      for (const p of pages) await p.close();
    }
  } finally {
    await browser.close();
    await stop(s.d);
    st.close();
    cleanup(s.dir);
  }
  return out;
}

// ── Report ───────────────────────────────────────────────────────────────────
function median(xs) { const s = [...xs].sort((a, b) => a - b); return s.length ? s[Math.floor((s.length - 1) / 2)] : NaN; }
const spread = (xs) => (xs.length > 1 ? ' (' + Math.min(...xs) + '–' + Math.max(...xs) + ')' : '');
function cell(rs, k) {
  const ok = rs.map((r) => r[k]).filter((x) => x && !x.error);
  if (!ok.length) return 'not measured: ' + (rs.map((r) => r[k]?.error).find(Boolean) ?? '?');
  if (ok[0].perMin !== undefined) return median(ok.map((x) => x.perMin)) + ' req/min' + spread(ok.map((x) => x.perMin)) + ' · ' + Object.entries(ok[0].cats).map(([c, v]) => c + ' ' + v).join(', ');
  return median(ok.map((x) => x.ms)) + ' ms' + spread(ok.map((x) => x.ms)) + ' · ' + median(ok.map((x) => x.reqs)) + ' req' + spread(ok.map((x) => x.reqs)) + (ok.length < rs.length ? ' · ' + (rs.length - ok.length) + ' failed' : '');
}

const results = {};
try {
  for (const v of VERSIONS) {
    const bin = binOf(v);
    if (!existsSync(bin)) { log('skip', v, '(no binary at', bin + ')'); continue; }
    results[v] = { journey: [], load: null };
    if (ONLY !== 'load') for (let r = 0; r < RUNS; r++) { log(v, 'journey run', r + 1); results[v].journey.push(await journey(bin)); log(JSON.stringify(results[v].journey.at(-1))); }
    if (ONLY !== 'journey') { log(v, 'load'); results[v].load = await load(bin); }
  }
} finally {
  for (const d of [...live]) await stop(d);
}
const vs = Object.keys(results);
const keys = [...new Set(vs.flatMap((v) => results[v].journey.flatMap((r) => Object.keys(r))))].filter((k) => k !== 'landed');
let md = '# Jenkins page bench\n\n' + new Date().toISOString() + ' · runs ' + RUNS + ' · stand-in p50 ms: ' + JSON.stringify(DELAY) + '\n\n';
if (keys.length) md += '## Journey (median (min–max) of ' + RUNS + ' runs: ms to content on screen · upstream requests)\n\nStep 1 lands on the build waiting for input (the landing rule), so step 7 comes back to it.\n\n| step | ' + vs.join(' | ') + ' |\n|---|' + vs.map(() => '---|').join('') + '\n' + keys.map((k) => '| ' + k + ' | ' + vs.map((v) => cell(results[v].journey, k)).join(' | ') + ' |').join('\n') + '\n\n';
if (vs.some((v) => results[v].load)) md += '## Load (ottod, ' + LOAD / 1000 + ' s, ps every 1 s; pages half running, half finished)\n\n| pages | version | CPU % mean | CPU % max | CPU s used | RSS MB start → end | pages opened | upstream req/min |\n|---|---|---|---|---|---|---|---|\n' + [1, 5, 20].flatMap((n) => vs.filter((v) => results[v].load).map((v) => { const x = results[v].load[n]; return x ? '| ' + n + ' | ' + v + ' | ' + x.meanCpu + ' | ' + x.maxCpu + ' | ' + x.cpuSecs + ' | ' + x.rssStart + ' → ' + x.rssEnd + ' | ' + x.opened + ' | ' + x.upstreamPerMin + ' |' : '| ' + n + ' | ' + v + ' | not measured | | | | | |'; })).join('\n') + '\n';
mkdirSync(dirname(OUT), { recursive: true });
writeFileSync(OUT, md);
writeFileSync(OUT.replace(/\.md$/, '.json'), JSON.stringify(results, null, 1));
console.log(md);
