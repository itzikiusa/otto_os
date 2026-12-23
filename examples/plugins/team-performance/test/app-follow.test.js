// The open page follows what other windows save (ui/views/app.js), run without a
// browser: a stub page, a stub sidecar, and the page's own look between scans.
'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const el = () => ({
  innerHTML: '', hidden: false, value: '', dataset: {}, style: { setProperty() {} }, scrollTop: 0, scrollLeft: 0, scrollWidth: 0, clientWidth: 0,
  selectedOptions: [{ textContent: 'Last 12 months' }], classList: { toggle() {} },
  setAttribute() {}, addEventListener() {}, insertAdjacentHTML() {}, contains: () => false, querySelectorAll: () => [],
});
const byId = {};
global.window = global;
global.document = {
  hidden: false, activeElement: null, scrollingElement: el(), documentElement: el(), body: el(),
  addEventListener() {}, createElement: el, querySelector: () => null, querySelectorAll: () => [],
  getElementById: (id) => (byId[id] ||= el()),
};
global.addEventListener = () => {};
global.getSelection = () => ({ isCollapsed: true });
global.location = { hash: '' };

const sidecar = { hours: 8, saved: 's1', edits: 'e1', looks: 0 };
global.fetch = async (url, opts = {}) => {
  let json = {};
  if (opts.method === 'PUT') json = { edits: (sidecar.edits = 'mine') };
  else if (url.startsWith('/config')) json = { hours_per_day: sidecar.hours };
  else if (url.startsWith('/overview')) json = { completed: 3, open: 0 };
  else if (url.startsWith('/people')) json = { people: {} };
  else if (url.startsWith('/scan/status')) { sidecar.looks++; json = { state: 'idle', saved: sidecar.saved, edits: sidecar.edits }; }
  return { ok: true, status: 200, json: async () => json };
};

const UI = path.join(__dirname, '..', 'ui');
const run = (f) => vm.runInThisContext(fs.readFileSync(path.join(UI, f), 'utf8'), { filename: f });
run('components.js');
const TP = global.TP;
let drawn = 0;
TP.views = { settings: { saves: 0, capture() {}, follow() {} }, people: { render() { drawn++; } } };
run('views/app.js');
const app = TP.app;
Object.assign(app, { account: 'acc1', tab: 'people', watchMs: 2 });

/** Two more looks: the first may have begun before the change. */
async function looked() {
  const until = sidecar.looks + 3;
  while (sidecar.looks < until) await new Promise((r) => setTimeout(r, 1));
}

test('the page redraws for what another window saved, and only then', async (t) => {
  t.after(() => { app.account = 'none'; }); // the look stops
  app.watchScan();
  await looked();
  let before = drawn;
  assert.ok(before > 0);
  await looked();
  assert.equal(drawn, before, 'nothing moved');

  await t.test('new working hours, though every figure of the sidecar is the same', async () => {
    Object.assign(sidecar, { hours: 6, saved: 's2' });
    await looked();
    assert.equal(TP.state.hpd, 6);
    assert.equal(drawn, before + 1, 'durations under a day are drawn in hours');
    before = drawn;
  });

  await t.test('a goal saved here is not taken for somebody else’s', async () => {
    await app.saveEdit('/goals', {});
    await looked();
    assert.equal(drawn, before);
  });

  await t.test('an edit made elsewhere right after one made here', async () => {
    await app.saveEdit('/goals', {});
    sidecar.edits = 'theirs';
    await looked();
    assert.equal(drawn, before + 1);
  });
});
