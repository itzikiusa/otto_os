// The desktop updater's UI state machine (lib/stores/updates.svelte.ts):
// the sidebar row, the Update dialog's one primary button, the restart step
// and the store's calls into the shell — with `invoke` and the daemon mocked.
import test from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { effectiveReadyVersionForReminder } from '../src/lib/updateReminder.ts';
import type * as Mod from '../src/lib/stores/updates.svelte.ts';

type Call = { cmd: string; args?: Record<string, unknown> };
function load(opts: {
  invoke?: (cmd: string, args?: Record<string, unknown>) => unknown;
  impact?: () => unknown;
  confirm?: boolean;
  choose?: string | null;
  desktop?: boolean;
} = {}, globals: Record<string, unknown> = {}) {
  const calls: Call[] = [];
  const toasts: string[] = [];
  const asks: { msg: string; opts: Record<string, unknown> }[] = [];
  const choices: { msg: string; opts: Record<string, unknown> }[] = [];
  let listener: ((e: { payload: unknown }) => void) | null = null;
  const mod = loadSource(new URL('../src/lib/stores/updates.svelte.ts', import.meta.url), {
    '../updateReminder': { effectiveReadyVersionForReminder },
    '../desktop': { isDesktopApp: opts.desktop ?? true },
    '../api/client': { api: { get: async (p: string) => { calls.push({ cmd: `GET ${p}` }); return opts.impact ? opts.impact() : { keeps: [], ends: [] }; } } },
    '../confirm.svelte': {
      confirmer: {
        ask: async (msg: string, o: Record<string, unknown>) => { asks.push({ msg, opts: o }); return opts.confirm ?? true; },
        choose: async (msg: string, o: Record<string, unknown>) => { choices.push({ msg, opts: o }); return { value: opts.choose ?? null, remember: false }; },
      },
    },
    '../toast.svelte': { toasts: { success: (t: string) => toasts.push(`ok:${t}`), error: (t: string) => toasts.push(`err:${t}`) } },
    '../loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
    '#desktop/core': { invoke: async (cmd: string, args?: Record<string, unknown>) => { calls.push({ cmd, args }); return opts.invoke?.(cmd, args); } },
    '#desktop/event': { listen: async (_: string, cb: (e: { payload: unknown }) => void) => { listener = cb; return () => {}; } },
  }, globals) as typeof Mod;
  return { mod, calls, toasts, asks, choices, emit: (p: unknown) => listener?.({ payload: p }) };
}

const st = (p: Partial<Mod.UpdateState>): Mod.UpdateState => ({ phase: 'idle', current: '0.5.3', channel: 'release', ...p });
const flush = () => new Promise((r) => setTimeout(r, 0));
const json = (v: unknown) => JSON.stringify(v);

test('the sidebar row walks available → downloading, and is silent otherwise (staged is the footer button)', () => {
  const { mod } = load();
  const row = (p: Partial<Mod.UpdateState>) => mod.rowLabel(st(p), null);
  assert.equal(row({ phase: 'available', version: '0.5.4' }), 'Update to 0.5.4');
  assert.equal(row({ phase: 'downloading', version: '0.5.4', size: 1000, received: 427 }), 'Downloading… 42 %');
  assert.equal(row({ phase: 'downloading', version: '0.5.4', received: 427 }), 'Downloading…', 'no size, no percentage');
  assert.equal(row({ phase: 'staged', version: '0.5.4' }), null, 'the footer’s Restart button says it');
  assert.equal(row({ phase: 'restarting', version: '0.5.4' }), null);
  // A failed download keeps offering the version.
  assert.equal(row({ phase: 'error', version: '0.5.4', error_kind: 'disk' }), 'Update to 0.5.4');
  // Silent: nothing known, up to date, checking, a failed automatic check, a source build, a skipped version.
  assert.equal(mod.rowLabel(null, null), null);
  assert.equal(row({ phase: 'up_to_date', last_check: 1 }), null);
  assert.equal(row({ phase: 'checking' }), null);
  assert.equal(row({ phase: 'error', error: 'offline', error_kind: 'offline' }), null);
  assert.equal(row({ phase: 'available', version: '0.5.4', channel: 'source' }), null);
  assert.equal(row({ phase: 'available', version: '0.5.4', skipped: '0.5.4' }), null);
  assert.equal(row({ phase: 'available', version: '0.5.5', skipped: '0.5.4' }), 'Update to 0.5.5', 'a newer version shows again');
  // A rolled-back update wins over everything.
  assert.equal(mod.rowLabel(null, { ok: false, from: '0.5.3', to: '0.5.4' }), 'Update failed and was undone');
});

test('the dialog has one primary that follows the state', () => {
  const { mod } = load();
  const v = (s: Mod.UpdateState | null, failed: Mod.UpdateResult | null = null, err: string | null = null) => {
    const r = mod.dialogView(s, failed, err);
    return `${r.kind}:${r.primary.label}:${r.primary.action}`;
  };
  assert.equal(v(null), 'checking:Checking…:null');
  assert.equal(v(st({ phase: 'checking' })), 'checking:Checking…:null');
  assert.equal(v(st({ phase: 'up_to_date', last_check: 1 })), 'uptodate:Close:close');
  assert.equal(v(st({ phase: 'idle' })), 'uptodate:Close:close');
  assert.equal(v(st({ phase: 'available', version: '0.5.4' })), 'available:Download and install:download');
  assert.equal(v(st({ phase: 'available', version: '0.5.4', blocked: 'Move Otto to the Applications folder…' })), 'available:Close:close');
  assert.equal(v(st({ phase: 'downloading', version: '0.5.4', size: 100, received: 9 })), 'downloading:Downloading… 9 %:null');
  assert.equal(v(st({ phase: 'staged', version: '0.5.4' })), 'staged:Restart to finish:restart');
  assert.equal(
    v(st({ phase: 'staged', version: '0.7.2', newer: { version: '0.7.3' } })),
    'staged:Download 0.7.3 instead:download_newer',
  );
  assert.equal(
    v(st({ phase: 'staged', version: '0.7.2', newer: { version: '0.7.3' }, blocked: 'not writable' })),
    'staged:Restart to finish:restart',
  );
  assert.equal(v(st({ phase: 'restarting', version: '0.5.4' })), 'restarting:Restarting…:null');
  assert.equal(v(st({ phase: 'error', version: '0.5.4', error: 'disk' })), 'error:Try again:download');
  assert.equal(v(st({ phase: 'error', version: '0.5.4', error: 'x', blocked: 'not writable' })), 'error:Close:close');
  assert.equal(v(st({ phase: 'error', error: 'offline' })), 'error:Close:close');
  assert.equal(v(st({ phase: 'idle' }), null, 'offline'), 'error:Close:close');
  assert.equal(v(null, null, 'offline'), 'error:Close:close', 'never "checking" forever');
  assert.equal(v(st({ channel: 'source' })), 'source:Close:close');
  assert.equal(v(st({ phase: 'available', version: '0.5.4', channel: 'source' })), 'source:Close:close');
  assert.equal(v(st({}), { ok: false, from: '0.5.3', to: '0.5.4' }), 'failed:Close:close');
});

test('the restart step lists what keeps running and what ends; confirm only when something ends', () => {
  const { mod } = load();
  const quiet = mod.restartPlan({ keeps: [{ kind: 'sessions', label: 'sessions', count: 4 }], ends: [{ kind: 'connection_terminals', label: 'connection terminals', count: 0 }] });
  assert.equal(json(quiet), json({ keeps: ['4 sessions'], ends: [], endCount: 0, label: 'Restart now', confirm: false }));
  const loud = mod.restartPlan({
    keeps: [{ kind: 'sessions', label: 'sessions', count: 4 }],
    ends: [{ kind: 'connection_terminals', label: 'connection terminals', count: 2, detail: ['prod-db', 'k8s exec'] }, { kind: 'debug_sessions', label: 'debug session', count: 1 }],
  });
  assert.deepEqual([...loud.ends], ['2 connection terminals (prod-db, k8s exec)', '1 debug session']);
  assert.equal(loud.label, 'Restart and end 3');
  assert.equal(loud.confirm, true);
  assert.equal(mod.restartPlan(null).confirm, true, 'an unknown impact never restarts without asking');
});

test('init reads the shell once, follows its event, toasts a good update once and marks it seen', async () => {
  const { mod, calls, toasts, emit } = load({ invoke: (cmd) => (cmd === 'update_state' ? st({ last_result: { ok: true, from: '0.5.3', to: '0.5.4' } }) : null) });
  mod.updates.init(true);
  mod.updates.init(true);
  await flush();
  assert.deepEqual(calls.map((c) => c.cmd), ['update_state', 'update_result_seen']);
  assert.deepEqual(toasts, ['ok:Updated to 0.5.4']);
  emit(st({ phase: 'downloading', version: '0.5.5', size: 200, received: 100 }));
  assert.equal(mod.updates.row, 'Downloading… 50 %');
});

test('a late startup snapshot cannot roll back a newer download event', async () => {
  let complete!: (state: Mod.UpdateState) => void;
  const snapshot = new Promise<Mod.UpdateState>((resolve) => { complete = resolve; });
  const { mod, emit, calls } = load({ invoke: (cmd) => cmd === 'update_state' ? snapshot : null });
  await Promise.all([mod.updates.init(true), mod.updates.init(true)]);
  await flush();
  assert.deepEqual(calls.map((c) => c.cmd), ['update_state']);
  emit(st({ phase: 'downloading', version: '0.5.5', size: 200, received: 100 }));
  complete(st({ phase: 'idle' }));
  await flush();
  assert.equal(mod.updates.row, 'Downloading… 50 %');
});

test('a rolled-back update shows inline (not a toast) until dismissed, only in the main window; the log is revealed', async () => {
  const failed = st({ last_result: { ok: false, skip: true, from: '0.5.3', to: '0.5.4', reason: 'no answer', log: '/x/finish-1.log' } });
  const main = load({ invoke: (cmd) => (cmd === 'update_state' ? failed : null) });
  main.mod.updates.init(true);
  await flush();
  assert.equal(main.mod.updates.row, 'Update failed and was undone');
  assert.deepEqual(main.toasts, []);
  assert.ok(!main.calls.some((c) => c.cmd === 'update_result_seen'), 'kept until the person saw it');
  await main.mod.updates.showLog();
  assert.equal(json(main.calls.at(-1)), json({ cmd: 'plugin:opener|reveal_item_in_dir', args: { paths: ['/x/finish-1.log'] } }));
  main.mod.updates.dismissFailed();
  await flush();
  assert.equal(main.mod.updates.row, null);
  assert.equal(main.calls.at(-1)?.cmd, 'update_result_seen');
  const popout = load({ invoke: (cmd) => (cmd === 'update_state' ? failed : null) });
  popout.mod.updates.init(false);
  await flush();
  assert.equal(popout.mod.updates.failed, null);
});

test('a manual check that fails (offline) shows the cause; a later success clears it', async () => {
  let offline = true;
  const { mod } = load({
    invoke: (cmd) => (cmd === 'update_check' ? (offline ? st({ phase: 'error', error: 'You’re offline', error_kind: 'offline' }) : st({ phase: 'up_to_date', last_check: 2 })) : null),
  });
  mod.updates.openDialog(true);
  await flush();
  assert.equal(mod.updates.open, true);
  assert.equal(mod.updates.checkError, 'You’re offline');
  assert.equal(mod.dialogView(mod.updates.state, null, mod.updates.checkError).kind, 'error');
  offline = false;
  await mod.updates.check();
  assert.equal(mod.updates.checkError, null);
  assert.equal(mod.dialogView(mod.updates.state, null, null).kind, 'uptodate');
});

test('restart: nothing ends → one click; something ends → one attributed confirm; declining restarts nothing', async () => {
  const quiet = load({ impact: () => ({ keeps: [{ label: 'sessions', count: 2 }], ends: [] }) });
  quiet.mod.updates.apply(st({ phase: 'staged', version: '0.5.4' }));
  await quiet.mod.updates.loadImpact();
  await quiet.mod.updates.restart();
  assert.equal(quiet.asks.length, 0);
  assert.ok(quiet.calls.some((c) => c.cmd === 'update_restart'));
  assert.equal(quiet.mod.updates.restarting, true);

  const loud = load({ confirm: false, impact: () => ({ keeps: [], ends: [{ label: 'connection terminals', count: 2 }] }) });
  loud.mod.updates.apply(st({ phase: 'staged', version: '0.5.4' }));
  await loud.mod.updates.loadImpact();
  await loud.mod.updates.restart();
  assert.equal(loud.asks.length, 1);
  assert.match(loud.asks[0].msg, /ends: 2 connection terminals/);
  assert.equal(loud.asks[0].opts.confirmLabel, 'Restart and end 2');
  assert.match(String(loud.asks[0].opts.title), /0\.5\.4/);
  assert.ok(!loud.calls.some((c) => c.cmd === 'update_restart'), 'declined: no restart');

  const unknown = load({ impact: () => { throw new Error('daemon down'); } });
  unknown.mod.updates.apply(st({ phase: 'staged', version: '0.5.4' }));
  await unknown.mod.updates.loadImpact();
  assert.equal(unknown.mod.updates.impactError, 'daemon down');
  await unknown.mod.updates.restart();
  assert.equal(unknown.asks.length, 1, 'an unknown impact still asks');
});

test('a failed restart says why and re-enables the button', async () => {
  const { mod } = load({ invoke: (cmd) => { if (cmd === 'update_restart') throw new Error('/Applications is not writable'); return null; } });
  mod.updates.apply(st({ phase: 'staged', version: '0.5.4' }));
  await mod.updates.loadImpact();
  await mod.updates.restart();
  assert.equal(mod.updates.restarting, false);
  assert.equal(mod.updates.actionError, '/Applications is not writable');
});

/** A copy of the shell's `apply_skip` (apps/desktop/src-tauri/src/updater/mod.rs): skipping the
 *  offered version parks the phase at idle; unskipping while an update is known offers it again. */
function applySkip(s: Mod.UpdateState, version: string | null): Mod.UpdateState {
  const next = { ...s, skipped: version };
  if (next.phase === 'available' && next.skipped === next.version) next.phase = 'idle';
  else if (next.phase === 'idle' && next.skipped === null && next.version) next.phase = 'available';
  return next;
}

test('skip, unskip and automatic download go through the shell and follow its answer', async () => {
  let fail = false;
  let shell = st({ phase: 'available', version: '0.5.4' });
  const { mod, calls, toasts } = load({
    invoke: (cmd, args) => {
      if (cmd === 'update_skip') shell = applySkip(shell, (args?.version as string | null) ?? null);
      if (cmd === 'update_set_auto') { if (fail) throw new Error('disk full'); shell = { ...shell, auto_install: !!args?.on }; }
      if (cmd === 'update_set_prereleases') shell = { ...shell, prereleases: !!args?.on };
      return shell;
    },
  });
  mod.updates.apply(shell);
  mod.updates.open = true;
  await mod.updates.skip('0.5.4');
  assert.equal(mod.updates.open, false);
  assert.equal(json(calls.at(-1)), json({ cmd: 'update_skip', args: { version: '0.5.4' } }));
  assert.equal(mod.updates.state?.phase, 'idle');
  assert.equal(mod.updates.row, null);
  assert.equal(mod.dialogView(mod.updates.state, null, null).primary.action, 'close', 'a skipped version offers no download');
  await mod.updates.skip(null);
  assert.equal(mod.updates.state?.phase, 'available');
  assert.equal(mod.updates.row, 'Update to 0.5.4');
  assert.equal(mod.dialogView(mod.updates.state, null, null).primary.action, 'download');
  await mod.updates.setAuto(true);
  assert.equal(mod.updates.state?.auto_install, true);
  await mod.updates.setPrereleases(true);
  assert.equal(json(calls.at(-1)), json({ cmd: 'update_set_prereleases', args: { on: true } }));
  assert.equal(mod.updates.state?.prereleases, true);
  fail = true;
  await mod.updates.setAuto(false);
  assert.equal(mod.updates.state?.auto_install, true, 'a failed save changes nothing');
  assert.deepEqual(toasts, ['err:Couldn’t save the update setting']);
});

test('ready: only a staged (or restarting) release with a version installs on restart', () => {
  const { mod } = load();
  const r = (p: Partial<Mod.UpdateState>) => mod.readyVersion(st({ version: '0.7.2', ...p }));
  assert.equal(r({ phase: 'staged' }), '0.7.2');
  assert.equal(r({ phase: 'restarting' }), '0.7.2');
  for (const phase of ['idle', 'checking', 'up_to_date', 'available', 'downloading', 'error'] as const) assert.equal(r({ phase }), null, phase);
  assert.equal(r({ phase: 'staged', channel: 'source' }), null, 'a source build never offers it');
  assert.equal(mod.readyVersion(st({ phase: 'staged' })), null, 'no version, no button');
  assert.equal(mod.readyVersion(null), null);
});

test('a persisted deferral suppresses only matching reminders until the exact expiry second', () => {
  const { mod } = load();
  const staged = st({
    phase: 'staged', version: '0.7.2',
    restart_deferral: { version: '0.7.2', until_epoch_secs: 200, set_at: 100, reason: 'for_hours' },
  });
  assert.equal(mod.readyVersion(staged, 199), null);
  assert.equal(mod.readyVersion(staged, 200), '0.7.2');
  assert.equal(mod.readyVersion({ ...staged, version: '0.7.3' }, 199), '0.7.3');
  assert.equal(mod.readyVersion({ ...staged, restart_deferral: null }, 199), '0.7.2');
});

test('expiry wakes the footer without another broadcast or replaying an install result', () => {
  let now = 199_500;
  let wake: (() => void) | undefined;
  const { mod, calls } = load({}, {
    Date: { now: () => now },
    setTimeout(callback: () => void, delay: number) {
      assert.equal(delay, 500);
      wake = callback;
      return 1;
    },
    clearTimeout() {},
  });
  const staged = st({
    phase: 'staged', version: '0.7.2',
    restart_deferral: { version: '0.7.2', until_epoch_secs: 200, set_at: 100, reason: 'for_hours' },
  });
  mod.updates.apply(staged);
  assert.ok(wake);
  now = 200_000;
  wake();
  assert.notEqual(mod.updates.state, staged, 'a new snapshot invalidates the footer’s derived version');
  assert.equal(mod.readyVersion(mod.updates.state, now / 1000), '0.7.2');
  assert.deepEqual(calls, []);
});

test('Settings can still request a restart during an active reminder deferral', async () => {
  const { mod, calls } = load();
  const now = Math.floor(Date.now() / 1000);
  mod.updates.apply(st({
    phase: 'staged', version: '0.7.2',
    restart_deferral: { version: '0.7.2', until_epoch_secs: now + 3600, set_at: now, reason: 'for_hours' },
  }));
  try {
    assert.equal(mod.readyVersion(mod.updates.state), null);
    await mod.updates.restartNow();
    assert.ok(calls.some(c => c.cmd === 'update_restart'));
  } finally {
    mod.updates.apply(st({ phase: 'idle' }));
  }
});

test('restartAsk: something ends or the count failed → the danger ask; from the footer, running work is named once', () => {
  const { mod } = load();
  const keeps = { keeps: [{ kind: 'sessions', label: 'agent and shell sessions', count: 4 }], ends: [] };
  assert.equal(mod.restartAsk(keeps, '0.7.2', true), null, 'the dialog already lists it: one click');
  const footer = mod.restartAsk(keeps, '0.7.2', false);
  assert.equal(footer?.message, '4 agent and shell sessions keep running; Otto restarts and picks up where it was.');
  assert.equal(footer?.title, 'Restart to update to 0.7.2?');
  assert.equal(footer?.confirmLabel, 'Restart now');
  assert.equal(footer?.danger, false);
  assert.match(String(mod.restartAsk({ keeps: [{ label: 'session', count: 1 }], ends: [] } as never, '0.7.2', false)?.message), /^1 session keeps running;/);
  assert.equal(mod.restartAsk({ keeps: [{ label: 'sessions', count: 0 }], ends: [] } as never, '0.7.2', false), null, 'nothing runs: no ask');
  const ends = mod.restartAsk({ keeps: [], ends: [{ label: 'connection terminals', count: 2 }] } as never, '0.7.2', false);
  assert.equal(ends?.message, 'Restarting Otto ends: 2 connection terminals. Everything else keeps running.');
  assert.equal(ends?.danger, true);
  assert.equal(ends?.confirmLabel, 'Restart and end 2');
  assert.equal(mod.restartAsk(null, '0.7.2', true)?.message, 'Otto couldn’t count what a restart ends. Some work may stop.');
});

test('restartNow (footer / menu): counts what runs, checks quickly, asks once, installs; declining restarts nothing', async () => {
  const running = load({ impact: () => ({ keeps: [{ label: 'agent and shell sessions', count: 3 }], ends: [] }) });
  running.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await running.mod.updates.restartNow();
  assert.deepEqual(running.calls.map((c) => c.cmd), ['GET /system/restart-impact', 'update_check', 'update_restart']);
  assert.equal(json(running.calls[1]), json({ cmd: 'update_check', args: { quick: true } }));
  assert.equal(json(running.calls[2]), json({ cmd: 'update_restart', args: { expectedVersion: '0.7.2' } }));
  assert.equal(running.asks.length, 1);
  assert.equal(running.asks[0].msg, '3 agent and shell sessions keep running; Otto restarts and picks up where it was.');
  assert.equal(running.mod.updates.restarting, true);

  const declined = load({ confirm: false, impact: () => ({ keeps: [{ label: 'sessions', count: 3 }], ends: [] }) });
  declined.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await declined.mod.updates.restartNow();
  assert.ok(!declined.calls.some((c) => c.cmd === 'update_restart'), 'declined: no restart');
  assert.equal(declined.mod.updates.restarting, false);

  const calm = load({ impact: () => ({ keeps: [], ends: [] }) });
  calm.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await calm.mod.updates.restartNow();
  assert.equal(calm.asks.length, 0, 'nothing runs: one click');
  assert.ok(calm.calls.some((c) => c.cmd === 'update_restart'));

  const ends = load({ confirm: false, impact: () => ({ keeps: [], ends: [{ label: 'debug session', count: 1 }] }) });
  ends.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await ends.mod.updates.restartNow();
  assert.equal(ends.asks.length, 1);
  assert.equal(ends.asks[0].opts.danger, true, 'the dialog’s safety is unchanged');
  assert.ok(!ends.calls.some((c) => c.cmd === 'update_restart'));
});

test('restartNow: superseded staged build offers Download newer vs Install staged; offline never blocks', async () => {
  const withNewer = st({ phase: 'staged', version: '0.7.2', newer: { version: '0.7.3', notes: 'fixes' } });

  // Quick check discovers 0.7.3 -> user picks "Download 0.7.3 instead".
  const pickNewer = load({
    choose: 'newer',
    impact: () => ({ keeps: [{ label: 'sessions', count: 2 }], ends: [] }),
    invoke: (cmd) => {
      if (cmd === 'update_check') return withNewer;
      if (cmd === 'update_download_newer') return st({ phase: 'downloading', version: '0.7.3', size: 100, received: 0 });
      return null;
    },
  });
  pickNewer.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await pickNewer.mod.updates.restartNow();
  assert.equal(pickNewer.choices.length, 1);
  assert.match(pickNewer.choices[0].msg, /0\.7\.3/);
  const opts = pickNewer.choices[0].opts.options as { label: string; value: string; kind: string }[];
  assert.equal(opts[0].value, 'newer');
  assert.equal(opts[0].label, 'Download 0.7.3 instead');
  assert.equal(opts[0].kind, 'primary');
  assert.equal(opts[1].value, 'staged');
  assert.equal(opts[1].label, 'Install 0.7.2 now');
  assert.ok(pickNewer.calls.some((c) => c.cmd === 'update_download_newer'));
  assert.ok(!pickNewer.calls.some((c) => c.cmd === 'update_restart'));
  assert.equal(pickNewer.mod.updates.state?.phase, 'downloading');
  assert.equal(pickNewer.mod.updates.checkingBeforeRestart, false);

  // Newer already known -> skips redundant update_check; user picks "Install 0.7.2 now".
  const pickStaged = load({
    choose: 'staged',
    impact: () => ({ keeps: [], ends: [{ label: 'debug session', count: 1 }] }),
  });
  pickStaged.mod.updates.apply(withNewer);
  await pickStaged.mod.updates.restartNow();
  assert.ok(!pickStaged.calls.some((c) => c.cmd === 'update_check'), 'already has newer');
  assert.equal(pickStaged.choices.length, 1);
  const stagedOpts = pickStaged.choices[0].opts.options as { value: string; kind: string }[];
  assert.equal(stagedOpts[1].kind, 'danger', 'ends work -> danger button');
  assert.equal(json(pickStaged.calls.at(-1)), json({ cmd: 'update_restart', args: { expectedVersion: '0.7.2' } }));
  assert.equal(pickStaged.asks.length, 0, 'no second confirm after choosing staged');

  // Dismissing the choice dialog does nothing.
  const cancelled = load({ choose: null });
  cancelled.mod.updates.apply(withNewer);
  await cancelled.mod.updates.restartNow();
  assert.ok(!cancelled.calls.some((c) => c.cmd === 'update_download_newer'));
  assert.ok(!cancelled.calls.some((c) => c.cmd === 'update_restart'));

  // Offline quick check throws -> swallowed silently; staged 0.7.2 still installs.
  const offline = load({
    impact: () => ({ keeps: [], ends: [] }),
    invoke: (cmd) => {
      if (cmd === 'update_check') throw new Error('offline');
      return null;
    },
  });
  offline.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await offline.mod.updates.restartNow();
  assert.equal(offline.mod.updates.checkingBeforeRestart, false);
  assert.equal(json(offline.calls.at(-1)), json({ cmd: 'update_restart', args: { expectedVersion: '0.7.2' } }));
});

test('downloadNewer triggers update_download_newer and reports inline errors', async () => {
  const ok = load({
    invoke: (cmd) => (cmd === 'update_download_newer' ? st({ phase: 'downloading', version: '0.7.3' }) : null),
  });
  ok.mod.updates.apply(st({ phase: 'staged', version: '0.7.2', newer: { version: '0.7.3' } }));
  await ok.mod.updates.downloadNewer();
  assert.equal(ok.calls.at(-1)?.cmd, 'update_download_newer');
  assert.equal(ok.mod.updates.state?.phase, 'downloading');
  assert.equal(ok.mod.updates.actionError, null);

  const err = load({
    invoke: () => { throw new Error('not enough disk'); },
  });
  await err.mod.updates.downloadNewer();
  assert.equal(err.mod.updates.actionError, 'not enough disk');
});

test('skipping a superseding newer release while staged keeps the dialog open on the staged build', async () => {
  const { mod, calls } = load({
    invoke: (cmd, args) => (cmd === 'update_skip' ? st({ phase: 'staged', version: '0.7.2', skipped: (args?.version as string | null) ?? null, newer: null }) : null),
  });
  mod.updates.apply(st({ phase: 'staged', version: '0.7.2', newer: { version: '0.7.3' } }));
  mod.updates.open = true;
  await mod.updates.skip('0.7.3');
  assert.equal(mod.updates.open, true, 'stays open so user can install 0.7.2');
  assert.equal(json(calls.at(-1)), json({ cmd: 'update_skip', args: { version: '0.7.3' } }));
  assert.equal(mod.updates.state?.newer, null);
});

test('restartNow is a no-op unless an update is staged, and outside the desktop app', async () => {
  for (const phase of ['idle', 'checking', 'available', 'downloading', 'error', 'restarting'] as const) {
    const t = load();
    t.mod.updates.apply(st({ phase, version: '0.7.2' }));
    await t.mod.updates.restartNow();
    assert.deepEqual(t.calls, [], phase);
  }
  const web = load({ desktop: false });
  web.mod.updates.init(true);
  web.mod.updates.apply(st({ phase: 'staged', version: '0.7.2' }));
  await web.mod.updates.restartNow();
  await flush();
  assert.deepEqual(web.calls, [], 'not desktop: no shell, no daemon count');
});

test('a background download shows in the dialog instead of a second download; a footer restart that fails toasts', async () => {
  const { mod, emit, calls, toasts } = load({ invoke: (cmd) => { if (cmd === 'update_state') return st({ phase: 'idle', auto_install: true }); if (cmd === 'update_restart') throw new Error('installer did not start'); return null; } });
  mod.updates.init(true);
  await flush();
  emit(st({ phase: 'checking', auto_install: true }));
  assert.equal(mod.updates.row, null, 'a background check shows nothing');
  emit(st({ phase: 'downloading', version: '0.7.2', size: 400, received: 100, auto_install: true }));
  mod.updates.openDialog();
  assert.equal(mod.dialogView(mod.updates.state, null, null).primary.label, 'Downloading… 25 %');
  assert.equal(mod.dialogView(mod.updates.state, null, null).primary.action, null, 'no second download');
  emit(st({ phase: 'staged', version: '0.7.2', auto_install: true }));
  assert.equal(mod.dialogView(mod.updates.state, null, null).kind, 'staged');
  assert.equal(mod.readyVersion(mod.updates.state), '0.7.2');
  mod.updates.close();
  await mod.updates.restartNow();
  assert.ok(calls.some((c) => c.cmd === 'update_restart'));
  assert.equal(mod.updates.restarting, false);
  assert.deepEqual(toasts, ['err:Couldn’t restart to update'], 'the dialog is closed: said as a toast');
});
