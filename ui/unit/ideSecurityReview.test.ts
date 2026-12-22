import assert from 'node:assert/strict';
import { test } from 'node:test';
import { panelFailureText, ReportReturn, reportQuickFilters, settingsButton } from '../src/modules/ide/security/reportReturn.ts';
import type { ProjectScans, RunDastRequest, SecurityScanSummary } from '../src/lib/api/types/ide-security.ts';
import {
  activeDastPrompt, confirmPassivePrompt, owaspZapPrompt, scheduledActivePrompt,
} from '../src/modules/ide/security/securityDastPrompts.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { formKey, settingsForm, settingsStep } from '../src/modules/ide/security/settingsForm.ts';

const problems = new URL('../src/modules/ide/IdeProblemsPanel.svelte', import.meta.url);
const security = new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url);
const running: SecurityScanSummary = {
  id: 'test', status: 'running', created_at: '2026-11-27T12:00:00Z', started_at: null,
  finished_at: null, engine: null, metrics: null, error: null, count: 0, engines: [],
  trigger: 'manual', skipped: [],
};
const completed: SecurityScanSummary = { ...running, status: 'completed', finished_at: '2026-11-27T12:00:02Z' };

function project(scans: SecurityScanSummary[] = []): ProjectScans {
  return {
    settings: { checks: ['sast'], excludes: ['generated/**'], parallelism: 1, memory_mib: 1024, timeout_secs: 180 },
    schedule: { cron: '0 9 * * *', timezone: 'UTC', next_runs: ['2026-11-28T09:00:00Z'] },
    scans, baseline: null, engine: null, opengrep: null, nuclei: null,
  };
}

test('only clearable diagnostics enable the Problems action', () => {
  const finding = { path: '/project/src/main.rs', line: 1 };
  const ide = { problems: [] as typeof finding[] };
  const state = componentFunctions(problems, ['hasClearableDiagnostics'], {
    ide, allProblems: [finding],
  });
  assert.equal(state.hasClearableDiagnostics(), false);
  ide.problems.push(finding);
  assert.equal(state.hasClearableDiagnostics(), true);
});

test('reopening settings discards an edited draft and restores the saved schedule', () => {
  const overview = project();
  const revealed: string[] = [];
  const state = componentFunctions(security, ['toggleSettings', 'resetSettings'], {
    overview, showSettings: false, refreshPassive() {}, settings: null, settingsForm, formKey, savedKey: '', savedElsewhere: false,
    excludes: '', cron: '', timezone: 'UTC', schedulePreview: null,
    page: undefined, revealPanel(_page: unknown, panel: string) { revealed.push(panel); },
  });
  state.toggleSettings();
  assert.deepEqual(revealed, ['settings']);
  state.settings.memory_mib = 64;
  state.settings.checks.pop();
  state.excludes = 'another/**';
  state.cron = 'invalid';
  state.timezone = 'GMT';
  state.schedulePreview = null;
  assert.equal(overview.settings.memory_mib, 1024);
  assert.equal(overview.settings.checks.length, 1);

  state.toggleSettings();
  // Closing never scrolls; opening from the fixed header brings the panel to the reader.
  assert.deepEqual(revealed, ['settings']);
  state.toggleSettings();
  assert.deepEqual(revealed, ['settings', 'settings']);
  assert.deepEqual(Array.from(state.settings.checks), ['sast']);
  assert.equal(state.settings.memory_mib, 1024);
  assert.equal(state.excludes, 'generated/**');
  assert.equal(state.cron, '0 9 * * *');
  assert.equal(state.timezone, 'UTC');
  assert.equal(state.schedulePreview, overview.schedule);
});

test('Settings is pressed only while open and disabled only, with a reason, before settings load', () => {
  assert.deepEqual(settingsButton(false, true), { disabled: false, expanded: false, title: 'Show scan settings' });
  assert.deepEqual(settingsButton(true, true), { disabled: false, expanded: true, title: 'Hide scan settings' });
  // Open but nothing to show yet: never drawn as pressed, and the tooltip says why it waits.
  const waiting = settingsButton(true, false);
  assert.equal(waiting.disabled, true);
  assert.equal(waiting.expanded, false);
  assert.match(waiting.title, /load with/);
});

test('a panel that fails to render says what to do before the cause', () => {
  const svelte = new Error('each_key_duplicate\nKeyed each block has duplicate key `frameworks/c_cpp` at indexes 7 and 8');
  assert.equal(panelFailureText(svelte), 'Retry, or reload Otto if it happens again. (each_key_duplicate)');
  assert.equal(panelFailureText(undefined), 'Retry, or reload Otto if it happens again.');
});

test('idle polling is slower and skips unchanged findings and diagnostics', async () => {
  let scan = running;
  let diagnosticsUpdates = 0;
  const calls: string[] = [];
  const options: unknown[] = [];
  const get = async (path: string, _signal?: AbortSignal, opts?: unknown) => {
    calls.push(path);
    options.push(opts);
    return path.startsWith('/security?') || path === '/security'
      ? project([scan])
      : { scan, findings: [], annotations: { suppressions: {} } };
  };
  // Both detail paths use the same request recorder and the real refresh logic.
  const api = { get, bg: { get } };
  const data = loadSource(
    new URL('../src/modules/ide/security/projectSecurityData.ts', import.meta.url),
    { '../../../lib/api/client': { api } },
    {}, { relative: true },
  );
  const { EditorReportRefresh } = loadSource(
    new URL('../src/modules/ide/security/editorReportRefresh.svelte.ts', import.meta.url),
    { '../../../lib/api/client': { api }, './projectSecurityData': data },
    {}, { relative: true },
  );
  const reportReturn = new ReportReturn('test', () => scan);
  const quickFilters = reportQuickFilters(reportReturn, '');
  const state = componentFunctions(security, ['scanPollMs', 'refresh', 'resetSettings', 'followSettings'], {
    settingsForm, formKey, settingsStep, savedKey: '', savedElsewhere: false, showSettings: false,
    auth: { me: { id: 'owner' } }, ws: { currentId: 'test-workspace' }, projectId: 'test-project',
    active: undefined, alive: true, base: '/security', detail: null, overview: null,
    reportReturn, quickFilters, quick: quickFilters.initial, limit: 100,
    settings: null, selected: '', editorReport: new EditorReportRefresh(), poller: undefined, request: 0,
    excludes: '', cron: '', timezone: 'UTC', schedulePreview: null,
    error: '', loading: false, api, loadErrorText: String,
    ...data, onDiagnostics() { diagnosticsUpdates++; },
  });
  assert.equal(state.scanPollMs(), 60_000);
  state.active = running;
  assert.equal(state.scanPollMs(), 3500);
  const signal = new AbortController().signal;
  await state.refresh(undefined, signal);
  await state.refresh(undefined, signal);
  assert.deepEqual(calls, [
    '/security?include_latest_detail=true',
    '/security/scans/test',
    '/security?include_engines=false&include_dast=false',
  ]);
  assert.equal(diagnosticsUpdates, 0);
  scan = completed;
  await state.refresh(undefined, signal);
  assert.deepEqual(calls.slice(3), [
    '/security?include_engines=false&include_dast=false',
    '/security/scans/test',
  ]);
  assert.equal(state.error, '');
  assert.equal(diagnosticsUpdates, 1);
  // Poll reads may share an in-flight request; a person's read (no signal) never joins one.
  assert.deepEqual(options, [undefined, undefined, undefined, undefined, undefined]);
  await state.refresh();
  assert.deepEqual(calls.slice(5), ['/security', '/security/scans/test']);
  // (the loaded module runs in another realm, so compare its option object by value)
  assert.equal(JSON.stringify(options.slice(5)), JSON.stringify([undefined, { noDedupe: true }]));
  assert.equal(state.error, '');
});

test('the Security overflow menu uses the selected scan and baseline state', () => {
  let opened = false;
  let exported = '';
  let cleared = 0;
  const overview = project();
  const state = componentFunctions(security, ['securityMore'], {
    overview, detail: { scan: running }, acting: false, showRoutes: false, passiveRunReady: false,
    continuityOpen: false, exportNotice: { clear() { cleared++; } },
    importer: { pick() { opened = true; } }, exportSarif() {}, exportReport(format: string) { exported = format; }, selectBaseline() {},
  });
  const choices = state.securityMore();
  assert.deepEqual(Array.from(choices, (item: {label: string}) => item.label), [
    'Export report (Markdown)',
    'Export report (JSON)',
    'Export review counts (JSON)',
    'Export SARIF',
    'Compare with SARIF…',
    'Review continuity…',
    'Import SARIF',
    'Discover API routes / OpenAPI',
    'Set baseline',
  ]);
  const byLabel = (label: string) => choices.find((item: { label: string }) => item.label === label);
  assert.equal(byLabel('Export report (Markdown)').disabled, true);
  assert.equal(byLabel('Export report (JSON)').disabled, true);
  assert.equal(byLabel('Export review counts (JSON)').disabled, true);
  assert.equal(byLabel('Export SARIF').disabled, true);
  assert.equal(byLabel('Compare with SARIF…').disabled, true);
  assert.equal(byLabel('Review continuity…').disabled, true);
  assert.equal(byLabel('Set baseline').disabled, true);
  byLabel('Import SARIF').action();
  assert.equal(opened, true);
  state.detail = { scan: completed };
  overview.baseline = completed.id;
  const completedChoices = state.securityMore();
  const counts = completedChoices.find((item: { label: string }) => item.label === 'Export review counts (JSON)');
  assert.equal(counts.disabled, false);
  counts.action();
  assert.equal(exported, 'status');
  const continuity = completedChoices.find((item: { label: string }) => item.label === 'Review continuity…');
  assert.equal(continuity.disabled, false);
  continuity.action();
  assert.equal(cleared, 1);
  assert.equal(state.continuityOpen, true);
  assert.equal(completedChoices.find((item: { label: string }) => item.label === 'Export SARIF').disabled, false);
  assert.equal(completedChoices.find((item: { label: string }) => item.label === 'Export report (Markdown)').disabled, false);
  assert.ok(completedChoices.some((item: { label: string }) => item.label === 'Clear baseline'));
});

test('active DAST binds explicit confirmation to the displayed target identity and passive remains default', async () => {
  const posts: Array<{ path: string; body?: unknown }> = [];
  const puts: Array<{ path: string; body?: unknown }> = [];
  const prompts: Array<{ message: string; title?: string }> = [];
  let accept = false;
  let swapTargetDuringPrompt = false;
  const confirmedA = {
    run_config_id: 'cfg-1',
    url: 'http://127.0.0.1:3000/app',
    allow_public: false,
    scheduled: false,
    confirmed_at: '2026-11-27T12:00:00.000Z',
  };
  const confirmedB = {
    run_config_id: 'cfg-2',
    url: 'http://127.0.0.1:4000/other',
    allow_public: false,
    scheduled: false,
    confirmed_at: '2026-11-27T12:05:00.000Z',
  };
  const candidateA = { run_config_id: 'cfg-1', run_config_name: 'Dev', url: confirmedA.url, public: false };
  const state = componentFunctions(security, ['runActiveDast', 'runOwaspZap', 'runPassive', 'confirmPassive', 'securityMore', 'action'], {
    base: '/security',
    acting: false,
    showRoutes: false,
    error: '',
    passiveLoading: false,
    active: undefined,
    passiveRunReady: true,
    passiveScheduled: true,
    passiveCandidate: candidateA,
    passive: { confirmed: confirmedA, candidates: [candidateA] },
    overview: project(),
    detail: { scan: completed },
    importInput: { click() {} },
    exportSarif() {},
    exportReport() {},
    selectBaseline() {},
    activeDastPrompt,
    confirmPassivePrompt,
    owaspZapPrompt,
    loadErrorText: String,
    refresh: async () => {},
    refreshPassive: async () => {},
    confirmer: {
      async ask(message: string, opts?: { title?: string }) {
        prompts.push({ message, title: opts?.title });
        if (swapTargetDuringPrompt) {
          // Simulate another window updating confirmed target to B while the prompt for A is open.
          state.passive = { confirmed: confirmedB, candidates: [candidateA] };
        }
        return accept;
      },
    },
    api: {
      async post(path: string, body?: unknown) {
        posts.push({ path, body });
        return { id: 'scan-active' };
      },
      async put(path: string, body?: unknown) {
        puts.push({ path, body });
        return confirmedA;
      },
    },
  });

  // Overflow menu includes active scan and OWASP ZAP baseline when target is confirmed and ready.
  assert.ok(state.securityMore().some((item: { label: string }) => item.label === 'Run active scan (Nuclei)…'));
  assert.ok(state.securityMore().some((item: { label: string }) => item.label === 'Run OWASP ZAP baseline…'));

  // Declining confirmation sends nothing.
  await state.runActiveDast();
  assert.equal(prompts.length, 1);
  assert.match(prompts[0].message, /test HTTP requests/i);
  assert.equal(posts.length, 0);

  // SEC-2: accepting confirmation posts target A's exact displayed identity
  // even if state.passive.confirmed changed to B while the dialog was open.
  accept = true;
  swapTargetDuringPrompt = true;
  await state.runActiveDast();
  assert.equal(posts.length, 1);
  assert.equal(posts[0].path, '/security/dast/run');
  assert.deepEqual(JSON.parse(JSON.stringify(posts[0].body)), {
    active: true,
    run_config_id: confirmedA.run_config_id,
    url: confirmedA.url,
    confirmed_at: confirmedA.confirmed_at,
  });

  // SEC-1: confirming a scheduled target sends passive-only consent (no scheduled_active).
  swapTargetDuringPrompt = false;
  await state.confirmPassive();
  assert.equal(puts.length, 1);
  assert.equal(puts[0].path, '/security/dast');
  assert.equal('scheduled_active' in (puts[0].body as Record<string, unknown>), false);

  // Passive run sends no active opt-in.
  state.runPassive();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(posts.length, 2);
  assert.equal(posts[1].path, '/security/dast/run');
  assert.equal(posts[1].body, undefined);
});

test('latestFileScan ignores both passive HTTP and Nuclei DAST-only scans', () => {
  const { latestFileScan } = loadSource(
    new URL('../src/modules/ide/security/projectSecurityData.ts', import.meta.url),
    { '../../../lib/api/client': { api: {} } },
    {}, { relative: true },
  );
  const engine = (name: string) => ({
    name,
    version: { version: '1.0.0', updated_at: '2026-11-27T12:00:00Z', checked_at: '2026-11-27T12:00:00Z' },
    metrics: { wall_ms: 10, peak_cpu_percent: 1, peak_rss_bytes: 1024 },
    mode: 'full' as const,
  });
  const nucleiOnly: SecurityScanSummary = { ...completed, id: 'n1', engines: [engine('nuclei')] };
  const passiveOnly: SecurityScanSummary = { ...completed, id: 'p1', engines: [engine('otto-passive-http')] };
  const sastScan: SecurityScanSummary = { ...completed, id: 's1', engines: [engine('opengrep')] };
  assert.equal(latestFileScan([nucleiOnly, passiveOnly, sastScan])?.id, 's1');
  assert.equal(latestFileScan([nucleiOnly, passiveOnly]), undefined);
});

test('RunDastRequest requires full confirmation identity when active is true', () => {
  const validActive: RunDastRequest = {
    active: true,
    run_config_id: 'cfg-1',
    url: 'http://127.0.0.1:3000/app',
    confirmed_at: '2026-11-27T12:00:00.000Z',
  };
  const validPassiveEmpty: RunDastRequest = {};
  const validPassiveFalse: RunDastRequest = { active: false };
  // @ts-expect-error bare active request is rejected by the server with HTTP 400
  const invalidBareActive: RunDastRequest = { active: true };
  // @ts-expect-error active request missing confirmed_at is rejected with HTTP 400
  const invalidPartialActive: RunDastRequest = {
    active: true,
    run_config_id: 'cfg-1',
    url: 'http://127.0.0.1:3000/app',
  };
  assert.equal(validActive.active, true);
  assert.equal(validPassiveEmpty.active, undefined);
  assert.equal(validPassiveFalse.active, false);
  assert.equal(invalidBareActive.active, true);
  assert.equal(invalidPartialActive.active, true);
});

test('scheduled active checks are allowed only with the exact offer the confirm showed', async () => {
  const offer = {
    run_config_id: 'cfg-1', url: 'http://localhost:3000/', confirmed_at: '2026-11-27T12:00:00.000Z',
    addresses: ['127.0.0.1:3000', '[::1]:3000'], cron: '0 9 * * *', timezone: 'UTC',
    armed_at: '2026-11-27T11:00:00.000Z', template_policy: 'exposures-test',
  };
  const calls: unknown[][] = [];
  const prompts: Array<{ message: string; title?: string }> = [];
  let accept = false;
  const state = componentFunctions(security, ['toggleScheduledActive', 'action'], {
    base: '/security', acting: false, error: '', loadErrorText: String, scheduledActivePrompt,
    overview: project(), when: (date: string) => date, day: (date: string) => date.slice(0, 10),
    passive: {
      confirmed: { run_config_id: 'cfg-1', url: offer.url, allow_public: false, scheduled: true, confirmed_at: offer.confirmed_at },
      candidates: [{ run_config_id: 'cfg-1', run_config_name: 'Dev', url: offer.url, public: false }],
      active_schedule: { grant: null, offer, blocked: null },
    },
    refreshPassive: async () => {},
    confirmer: {
      async ask(message: string, opts?: { title?: string }) {
        prompts.push({ message, title: opts?.title });
        return accept;
      },
    },
    api: {
      async put(path: string, body?: unknown) { calls.push(['put', path, body]); },
      async del(path: string) { calls.push(['del', path]); },
    },
  });

  // Declining sends nothing and leaves the switch off.
  const input = { checked: true };
  await state.toggleScheduledActive(input);
  assert.equal(input.checked, false);
  assert.equal(calls.length, 0);
  assert.equal(prompts[0].title, 'Allow scheduled active checks?');
  for (const shown of [/Target: http:\/\/localhost:3000\/ · run configuration “Dev”/, /127\.0\.0\.1:3000, \[::1\]:3000/,
    /0 9 \* \* \* \(UTC\), next 2026-11-28T09:00:00Z/, /Runs as you until \d{4}-\d\d-\d\d/, /test HTTP requests/]) {
    assert.match(prompts[0].message, shown);
  }

  // Accepting sends exactly the identity the confirm showed; turning off revokes.
  accept = true;
  input.checked = true;
  await state.toggleScheduledActive(input);
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [['put', '/security/dast/schedule', offer]]);
  input.checked = false;
  await state.toggleScheduledActive(input);
  assert.deepEqual(calls[1], ['del', '/security/dast/schedule']);
});

test('the audit URL form writes OTTO_SECURITY_URL into the chosen run configuration', async () => {
  const config = { id: 'cfg-1', name: 'Dev server', runner: 'npm', args: [], env_overrides: { PORT: '3000' } };
  const saves: unknown[] = [];
  const state: Record<string, any> = componentFunctions(security, ['saveAuditUrl'], {
    auditTarget: config, auditUrl: ' http://localhost:3000/ ', auditError: '', passive: null,
    passiveConfig: '', editingUrl: false,
    async action(run: () => Promise<void>) { await run(); },
    ide: { async saveRunConfig(cfg: unknown) { saves.push(cfg); return { ...config }; } },
    async refreshPassive() { state.passive = { candidates: [{ run_config_id: 'cfg-1' }] }; },
  });
  await state.saveAuditUrl();
  assert.deepEqual(JSON.parse(JSON.stringify(saves)), [
    { ...config, env_overrides: { PORT: '3000', OTTO_SECURITY_URL: 'http://localhost:3000/' } },
  ]);
  assert.equal(state.auditError, '');

  // A URL the audit refuses yields no candidate: the form says so in place.
  state.refreshPassive = async () => { state.passive = { candidates: [] }; };
  await state.saveAuditUrl();
  assert.match(state.auditError, /can’t audit this URL/);
});

test('a confirmation shows only for the selected configuration and the URL it saves', () => {
  const state: Record<string, any> = componentFunctions(new URL('../src/modules/ide/security/projectSecurityData.ts', import.meta.url), ['confirmationFor'], {});
  const confirmed = { run_config_id: 'cfg-1', url: 'http://localhost:3000/', confirmed_at: '2026-11-28T10:00:00Z' };
  const candidate = (id: string, url: string) => ({ run_config_id: id, run_config_name: id, url, public: false });
  const audit = { confirmed, candidates: [candidate('cfg-1', 'http://localhost:3000/'), candidate('cfg-2', 'http://localhost:4000/')] };
  assert.equal(state.confirmationFor(audit, 'cfg-1'), confirmed);
  assert.equal(state.confirmationFor(audit, 'cfg-2'), null);
  // The URL was changed or removed since: nothing confirmed for it.
  assert.equal(state.confirmationFor({ confirmed, candidates: [candidate('cfg-1', 'http://localhost:3001/')] }, 'cfg-1'), null);
  assert.equal(state.confirmationFor({ confirmed, candidates: [] }, 'cfg-1'), null);
  assert.equal(state.confirmationFor(null, 'cfg-1'), null);
});

test('Edit reopens the saved URL of the selected configuration and a valid save closes it', async () => {
  const config = { id: 'cfg-2', name: 'API', runner: 'npm', args: [], env_overrides: { OTTO_SECURITY_URL: 'http://localhost:4000/' } };
  const state: Record<string, any> = componentFunctions(security, ['editAuditUrl', 'saveAuditUrl'], {
    passiveConfig: 'cfg-2', passiveCandidate: { run_config_id: 'cfg-2', url: 'http://localhost:4000/' },
    auditConfig: '', auditUrl: '', auditError: 'old', editingUrl: false, passive: null,
    auditTarget: config,
    async action(run: () => Promise<void>) { await run(); },
    ide: { async saveRunConfig(cfg: typeof config) { return cfg; } },
    async refreshPassive() { state.passive = { candidates: [{ run_config_id: 'cfg-2' }] }; state.passiveConfig = 'cfg-1'; },
  });
  state.editAuditUrl();
  assert.equal(state.editingUrl, true);
  assert.equal(state.auditConfig, 'cfg-2');
  assert.equal(state.auditUrl, 'http://localhost:4000/');
  assert.equal(state.auditError, '');
  state.auditUrl = 'http://localhost:4001/';
  await state.saveAuditUrl();
  assert.equal(state.editingUrl, false);
  assert.equal(state.passiveConfig, 'cfg-2');
});
