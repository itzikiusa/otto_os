// Security Review set-up (modules/threads/flows/securityReview.ts +
// SecurityReviewSetup.svelte): the wizard cannot start with an unconfirmed
// (or expired) target or an account whose login failed; secrets are
// write-only (a draft built from a GET has empty secret fields, and saving it
// unchanged sends no secret); production targets are forced safe; the start
// payload rides config_override.security; the IDE page finds the runs; a
// target's repository may be in any of the person's workspaces.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { reviewsForRoots } from '../src/modules/ide/security/securityReviews.ts';

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
/** A fake localStorage the "reload" below shares with the first load. */
const disk = new Map<string, string>();
const storage = { lsGet: (k: string) => disk.get(k) ?? null, lsSet: (k: string, v: string) => void disk.set(k, v) };
const load = () => loadSource(new URL('../src/modules/threads/flows/securityReview.ts', import.meta.url), { '../../../lib/plural': plural, '../../../lib/storage': storage }, { structuredClone });
const sr = load();
const {
  defaultRunConfig, outwardLines, profileDraft, profileProblem, profileUpsert, repoFolders, runConfig, startBlock,
  targetUpsert, targetDraft, targetProblem, typedHostOk, parseExpected, setupSummary, keepSetup, keptSetup, launchSetup,
} = sr;
const plain = <V>(v: V): V => JSON.parse(JSON.stringify(v)); // vm-realm objects → this realm
const eq = (a: unknown, b: unknown, m?: string): void => assert.deepEqual(plain(a), plain(b), m ?? '');

const NOW = Date.parse('2026-12-09T12:00:00Z');
const later = '2027-01-08T12:00:00Z';

function profile(extra: Record<string, unknown> = {}) {
  return {
    id: 'p1', target_id: 't1', name: 'alice', role: 'primary', kind: 'login',
    login: { method: 'POST', path: '/login', content_type: 'application/json', body_template: '{"u":"{{username}}","p":"{{password}}"}', vars: { tenant: '12' }, extract: { from: 'json', name: '$.token' } },
    inject: { as: 'bearer', name: '' }, logout_paths: [], has_secret: true, username_hint: 'pl…@…',
    last_login: { at: 't', ok: true, status: 200, detail: '' }, created_at: 't', updated_at: 't', ...extra,
  } as never;
}
function target(extra: Record<string, unknown> = {}) {
  return {
    id: 't1', workspace_id: 'w', created_by: 'u', name: 'svc-gateway', base_url: 'https://gw.example.test', repo_path: '/src/gateway',
    environment: 'staging', allow_private: false, allowed_methods: ['GET', 'HEAD', 'OPTIONS'], unsafe_methods_ok: false,
    path_excludes: [], expected: [], rate_rps: 3, max_concurrency: 2, request_budget: 2000,
    confirmation: { confirmed_by: 'u', confirmed_at: 't', addresses: ['203.0.113.7'], expires_at: later },
    profiles: [profile()], created_at: 't', updated_at: 't', ...extra,
  } as never;
}
type RunTarget = { target_id: string; primary: string | null; secondary: string | null };
const cfg = (targets: RunTarget[] = [{ target_id: 't1', primary: 'p1', secondary: null }]) => ({ ...defaultRunConfig(), targets });

test('start gate: a confirmed target with a working account starts', () => {
  assert.equal(startBlock(cfg(), [target()], NOW), null);
});

test('start gate: an unconfirmed or expired target blocks the start', () => {
  assert.match(startBlock(cfg(), [target({ confirmation: null })], NOW) ?? '', /svc-gateway is not confirmed/);
  const expired = { confirmed_by: 'u', confirmed_at: 't', addresses: ['203.0.113.7'], expires_at: '2026-12-01T00:00:00Z' };
  assert.match(startBlock(cfg(), [target({ confirmation: expired })], NOW) ?? '', /expired/);
  assert.match(startBlock(cfg(), [], NOW) ?? '', /deleted/);
});

test('start gate: a failed login or a missing secret blocks the start', () => {
  assert.match(startBlock(cfg(), [target({ profiles: [profile({ last_login: { at: 't', ok: false } })] })], NOW) ?? '', /Login failed for alice/);
  assert.match(startBlock(cfg(), [target({ profiles: [profile({ has_secret: false })] })], NOW) ?? '', /no secret/);
  assert.match(startBlock(cfg([{ target_id: 't1', primary: 'p1', secondary: 'p1' }]), [target()], NOW) ?? '', /different/);
  // A failed SECOND account blocks too.
  const b = profile({ id: 'p2', name: 'bob', role: 'secondary', last_login: { at: 't', ok: false } });
  assert.match(startBlock(cfg([{ target_id: 't1', primary: 'p1', secondary: 'p2' }]), [target({ profiles: [profile(), b] })], NOW) ?? '', /bob/);
});

test('live checks need a target; without targets the run is a static review', () => {
  assert.match(startBlock(cfg([]), [], NOW) ?? '', /Live checks need a target/);
  const stat = runConfig(cfg([]), [], false);
  eq(stat.checks, ['sast', 'deps', 'secrets', 'iac']);
  eq(stat.lanes, []);
  assert.equal(startBlock(stat, [], NOW), null);
  eq(runConfig(cfg(), [target()], true).repos, ['/src/gateway']);
});

test('the outward summary names host, addresses, methods, rate and accounts — never a secret', () => {
  const [line] = outwardLines(cfg(), [target()]);
  assert.match(line, /svc-gateway: https:\/\/gw\.example\.test · → 203\.0\.113\.7 · GET\/HEAD\/OPTIONS · 3 req\/s, ≤ 2000 requests · as alice/);
});

test('secrets are write-only: a draft from a GET has empty secret fields, saving it unchanged sends no secret', () => {
  const d = profileDraft(profile());
  assert.equal(d.username, '');
  assert.equal(d.password, '');
  assert.equal(d.value, '');
  assert.equal(d.username_hint, 'pl…@…', 'the hint is shown as a label, not put in a field');
  assert.equal(profileProblem(d), null, 'a saved account can be re-saved without re-entering its secret');
  const req = profileUpsert(d);
  assert.ok(!('secret' in req), 'no secret key: the stored one is kept');
  eq(req.login?.vars, { tenant: '12' });
  // Replacing needs both halves of a login; a static token sends only the value.
  assert.match(profileProblem({ ...d, password: 'x' }) ?? '', /username and the password/);
  eq(profileUpsert({ ...d, username: 'a', password: 'b' }).secret, { username: 'a', password: 'b' });
  const s = profileDraft(profile({ kind: 'static', login: null, inject: { as: 'header', name: 'x-auth-token' } }));
  assert.equal(s.value, '');
  eq(profileUpsert({ ...s, value: 'tok' }).secret, { value: 'tok' });
  // A new account has no secret yet: it must be entered.
  assert.match(profileProblem({ ...profileDraft(null), name: 'n' }) ?? '', /username and the password/);
});

test('targets: production is forced safe at 1 req/s and confirmed by typing the host', () => {
  const d = { ...targetDraft(), name: 'ops', base_url: 'https://ops.example.test/', repo_path: '/src/ops', environment: 'production' as const, unsafe_methods_ok: true, rate_rps: 10, expected: 'head 405 SessionGuard\nnot a rule' };
  const up = targetUpsert(d);
  assert.equal(up.unsafe_methods_ok, false);
  assert.equal(up.rate_rps, 1);
  assert.equal(up.base_url, 'https://ops.example.test');
  eq(up.expected, [{ method: 'HEAD', status: 405, note: 'SessionGuard' }]);
  eq(up.path_excludes, ['*/logout*', '*/delete*', '*/password*', '*/reset*']);
  assert.equal(typedHostOk({ base_url: 'https://ops.example.test', environment: 'production' }, 'ops.example.test'), true);
  assert.equal(typedHostOk({ base_url: 'https://ops.example.test', environment: 'production' }, ''), false);
  assert.equal(typedHostOk({ base_url: 'https://ops.example.test', environment: 'staging' }, ''), true);
  eq(parseExpected('GET 200'), [{ method: 'GET', status: 200 }]);
});

test('targets: the repository field suggests every workspace folder, this one first, none archived', () => {
  const w = (root_path: string, archived = false) => ({ root_path, archived });
  eq(repoFolders('/src/shop', [w('/src/billing'), w('/src/shop'), w('/src/old', true)]), ['/src/shop', '/src/billing']);
  eq(repoFolders('', [w('/src/billing')]), ['/src/billing'], 'no current folder: the others still');
});

test('targets: credentials, query strings and plain http on a remote host are refused', () => {
  const ok = { ...targetDraft(), name: 'x', repo_path: '/r', base_url: 'https://api.example.test' };
  assert.equal(targetProblem(ok), null);
  assert.match(targetProblem({ ...ok, base_url: 'https://u:p@api.example.test' }) ?? '', /credentials/);
  assert.match(targetProblem({ ...ok, base_url: 'https://api.example.test/?a=1' }) ?? '', /query/);
  assert.match(targetProblem({ ...ok, base_url: 'http://api.example.test' }) ?? '', /https/);
  assert.equal(targetProblem({ ...ok, base_url: 'http://127.0.0.1:8080', environment: 'local' }), null);
});

test('the strip launches with config_override.security', () => {
  const model = loadSource(new URL('../src/modules/threads/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });
  const preset = { max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: false, pause_after_planning: false, skills: [] };
  const security = cfg();
  const out = JSON.parse(JSON.stringify(model.quickOverride(preset, { ...preset, skills: '', security })));
  eq(out, { security });
  assert.equal(setupSummary(security), '1 target · 5 checks · report only');
  assert.equal(setupSummary(null), 'Static source review: no live targets');
  assert.equal(model.quickOverride(preset, { ...preset, skills: '' }), undefined, 'no set-up: no override');
});

test('IDE Security page: the reviews whose targets or roots map to the project', () => {
  const run = (id: string, security: unknown, created_at: string) => ({ id, created_at, config: { security } }) as never;
  const runs = [
    run('a', cfg(), '2026-12-08'),
    run('b', { ...cfg([]), repos: ['/src/gateway/svc'] }, '2026-12-09'),
    run('c', { ...cfg([]), repos: ['/elsewhere'] }, '2026-12-09'),
    run('d', null, '2026-12-09'),
  ];
  eq(reviewsForRoots(runs, [target()], ['/src/gateway']).map((r: { id: string }) => r.id), ['b', 'a']);
  eq(reviewsForRoots(runs, [target()], ['/src/gate']), [], 'a sibling prefix is not a parent');
});

test('a production host with a port is confirmed by its name, as the daemon compares it', () => {
  const t = { base_url: 'https://staging.example.com:8443', environment: 'production' as const };
  assert.equal(typedHostOk(t, 'staging.example.com'), true);
  assert.equal(typedHostOk(t, 'staging.example.com:8443'), false);
});

test('kept set-up: the wizard left half-filled comes back on reopen, and after a reload without its secrets', () => {
  assert.equal(keptSetup('w1'), null, 'nothing kept yet: the strip says static review');
  const draft = { ...profileDraft(null), name: 'alice', username: 'alice', password: 's3cret-pw' };
  const left = {
    step: 2,
    cfg: cfg(),
    reposFromTargets: true,
    targetForm: { ...targetDraft(), name: 'shop', base_url: 'https://staging.example.com', environment: 'production', repo_path: '/w/shop', path_excludes: '' },
    profileForm: { targetId: 't1', draft },
  };
  keepSetup('w1', left);
  eq(keptSetup('w1'), left, 'reopened in the same window: everything, the typed password included');
  assert.equal(keptSetup('w2'), null, 'per workspace');
  assert.equal(setupSummary(keptSetup('w1')?.cfg), '1 target · 5 checks · report only', 'the strip counts the kept targets');
  assert.ok(![...disk.values()].some((v) => v.includes('s3cret-pw')), 'no secret on disk');

  const reloaded = load().keptSetup('w1');
  eq(reloaded.targetForm, left.targetForm, 'after a reload the half-filled target form is back');
  eq({ ...reloaded, profileForm: null }, { ...left, profileForm: null });
  assert.equal(reloaded.profileForm.draft.name, 'alice');
  assert.equal(reloaded.profileForm.draft.password, '', 'secrets are re-entered after a reload');
  assert.equal(reloaded.profileForm.draft.username, '');
});

test('Launch outside the wizard: a static kept set-up runs as kept, one with targets must be confirmed first', () => {
  assert.equal(launchSetup(null), null, 'never opened: the preset as it is');
  assert.equal(launchSetup({ step: 3, cfg: cfg(), reposFromTargets: false, targetForm: null, profileForm: null }), null, 'targets: Start review from Confirm');
  const stat = launchSetup({ step: 0, cfg: { ...cfg([]), fix: true }, reposFromTargets: true, targetForm: null, profileForm: null });
  eq(stat.checks, ['sast', 'deps', 'secrets', 'iac'], 'no live checks without a target');
  eq(stat.repos, []);
  assert.equal(stat.fix, true);
});
