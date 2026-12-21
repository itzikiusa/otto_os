import { test } from 'node:test';
import assert from 'node:assert/strict';
import { attachLinks, cleanTaskLink, linkIdentity, readTasks, taskRoute, writeTasks, type TaskLink, type WorkspaceTask } from '../src/lib/workspaceTasks.ts';
import { changedParts, importLinks, issuesOf, lastActive, matchesIssue, mergedTask, personalNote, rememberActive, reminderDue, remoteIdentity, repoMatches, savePersonalNote, shareLinks } from '../src/lib/workspaceTasksActions.ts';
import { cleanDetails, cursorMark, planMark, progress, resolveLine, targetChanges, tools, validBranch, type Criterion, type Target } from '../src/lib/workspaceTasksDetails.ts';

const a = { user: 'user', workspace: 'a' }, b = { ...a, workspace: 'b' };
const empty = (id = 'one'): WorkspaceTask => ({ id, name: 'OTTO-42', links: [] });
const file = { kind: 'ide', project: null, root: '/users/private', file: '/users/private/sample.txt', line: 2, col: 1, label: 'File' } as const;
const draft = { kind: 'api', id: 'tab', label: 'API', draft: true } as const;
const git = { kind: 'git', repo: 'repo', path: '/users/private', tab: 'pr', ref: '42', label: 'Private' } as const;
const conn = { kind: 'database', id: 'tab', label: 'SQL', connection: 'db', environment: 'staging', draft: true } as const;
const gh = { kind: 'ci', controller: 'gh', job: 'team/repo', number: 45, label: 'Actions', github: { workflow: 8, attempt: 2 } } as const;

function device(run: (data: Map<string, string>) => void) {
  const data = new Map<string, string>();
  const old = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  } });
  try { run(data); } finally {
    if (old) Object.defineProperty(globalThis, 'localStorage', old);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('interrupted tasks retain distinct private draft references, inspector and last pane across workspaces', () => device(data => {
  const links: TaskLink[] = [file, draft, conn, { kind: 'threads', id: 'session', label: 'Thread', runtime: true }];
  const task = attachLinks(empty(), [...links, ...links].map(l => ({ ...l, body: 'SECRET', statement: 'SECRET', command: 'SECRET' })));
  task.details = { inspector: task.links[3].uid, detached: true };
  const other = attachLinks(empty('two'), [{ ...draft, id: 'different' }]);
  const saved = writeTasks(a, readTasks(a)!, [task, other])!;
  assert.ok(saved);
  assert.ok(writeTasks(b, readTasks(b)!, [other]));
  const current = readTasks(a)!.tasks[0];
  assert.equal(current.links.length, 4);
  assert.equal(current.links[3].kind === 'threads' && current.links[3].runtime, true);
  assert.equal(taskRoute(current.links[3]), 'threads/session');
  assert.equal(current.details?.inspector, current.links[3].uid);
  assert.equal(current.details?.detached, true);
  rememberActive(a, current, current.links[2].uid!);
  assert.equal(lastActive(a, current), current.links[2]);
  assert.equal(lastActive(b, current), current.links[0]);
  assert.equal(taskRoute(current.links[1]), 'api');
  assert.equal(taskRoute(current.links[2]), 'database');
  assert.equal(data.get(saved.key)!.includes('SECRET'), false);
  assert.equal(data.get(saved.key), saved.raw);
  assert.equal(writeTasks(b, saved, []), null);
}));

test('staging to production change reports only SQL, plus missing selectors when unavailable', () => {
  const saved: Target[] = tools.map(tool => ({ tool, id: tool, name: 'Staging', environment: 'staging' }));
  const live = saved.map(t => t.tool === 'database' ? { ...t, environment: 'prod' } : t);
  assert.deepEqual(targetChanges(saved, live), [{ expected: saved[1], actual: live[1] }]);
  assert.equal(targetChanges(saved, live.slice(1)).length, 2);
  assert.equal(saved[1].environment, 'staging');
  assert.equal(cleanDetails({targets: [...saved, saved[0]]}), null);
});

test('three criteria keep a missing check distinct from a verified build and a partial deployment', () => {
  const row: Criterion = { text: 'Queue recovery', code: 'code', pr: 'pr', check: 'Integration', passed: true,
    build: 'build', revision: 'abc1234', deployed: 'abc1234', ready: 1, total: 2 };
  const links = [{ ...file, uid: 'code' }, { ...git, uid: 'pr' }, { ...gh, uid: 'build' }];
  const details = cleanDetails({ criteria: [row, { ...row, check: '' }, { ...row, ready: 2 }] })!;
  const states = details.criteria!.map(r => progress(r, links));
  assert.equal(states.filter(s => !s.checked).length, 1);
  assert.equal(states[0].verified, true);
  assert.equal(states[0].deployed, 'Partially deployed');
  assert.equal(states[2].deployed, 'Deployed');
  assert.equal(progress(row, links.slice(1)).verified, false);
  assert.equal(progress({ ...row, deployed: '' }, links).deployed, 'Deployment unknown');
  assert.equal(progress({ ...row, deployed: 'abcd456' }, links).deployed, 'Different revision');
  assert.equal(cleanDetails({ criteria: [{ ...row, revision: 'main' }] }), null);
});

test('relative context follows moved text, keeping original coordinate if two matches are ambiguous', async () => {
  const text = 'alpha\nbeta\ngamma';
  const mark = await cursorMark(text, 2);
  assert.equal(await resolveLine('intro\n' + text, 2, mark), 3);
  assert.equal(await resolveLine('intro\n' + text + '\n' + text, 2, mark), 2);
  assert.equal(await resolveLine('changed', 2, mark), 2);
  assert.equal(mark.includes('beta'), false);
});

test('private SSH location, plan and GitHub Actions run omit arbitrary fields', () => device(data => {
  const ssh = { connection: 'remote', root: '/project', path: '/project/src/file', fingerprint: 'SHA256:' + 'X'.repeat(43), line: 3, secret: 'SECRET' };
  assert.equal(cleanDetails({ssh: {...ssh, path: '/project/../foo'}}), null);
  assert.equal(cleanDetails({ssh: {...ssh, fingerprint: 'invalid'}}), null);
  assert.equal(cleanTaskLink({ ...gh, job: '../repo' }), null);
  const query = { ...conn, plan: { digest: '0'.repeat(64), nodes: 4, engine: 'mysql', raw: 'SECRET' } };
  const jenkins = { ...gh, github: undefined };
  const saved = writeTasks(a, readTasks(a)!, [{ ...empty(), details: { ssh }, links: [gh, jenkins, query, conn] }])!;
  assert.equal(saved.tasks[0].links.length, 4);
  assert.notEqual(linkIdentity(gh), linkIdentity(jenkins));
  assert.notEqual(linkIdentity(query), linkIdentity(conn));
  assert.equal(data.get(saved.key)?.includes('SECRET'), false);
}));

test('matching exact issue keys retains archived references and merge preview keeps conflicting cursors explicit', () => device(() => {
  const first = attachLinks(empty(), [file, git]);
  const second = attachLinks(empty('other'), [{ ...file, line: 8 }, { ...git, ref: '43' }]);
  second.name = 'TWO-42';
  const { merged, conflicts } = mergedTask(first, second);
  assert.equal(conflicts.length, 2);
  assert.equal(merged.links.length, 3);
  assert.equal(merged.links.find(l => l.kind === 'ide')?.line, 2);
  const renamed = { ...merged, name: 'New project', details: { archived: true, issues: issuesOf(merged), reason: 'Superseded' } };
  const saved = writeTasks(a, readTasks(a)!, [renamed, second])!;
  assert.ok(matchesIssue(saved.tasks[0], 'https://example.invalid/otto-42'));
  assert.ok(matchesIssue(saved.tasks[0], 'two-42'));
  assert.equal(matchesIssue(saved.tasks[0], 'OTTO-421'), false);
  assert.ok(saved.tasks[0].details?.archived);
  assert.equal(saved.tasks[0].details?.reason, 'Superseded');
}));

test('export omits credentials and paths, import rejects ambiguity, wrong scope and unsupported views', async () => {
  const remote = await remoteIdentity('git@example.invalid:org/app.git');
  assert.ok(remote);
  const repo = { id: 'new', name: 'new', workspace_id: 'a', path: '/local', remote_url: 'https://example.invalid/org/app.git' };
  const elsewhere = { ...repo, workspace_id: 'b' };
  assert.equal(await remoteIdentity(repo.remote_url), remote);
  const shared = shareLinks([file, draft, conn, { ...git, remote }]);
  assert.doesNotMatch(shared, /users|private|example|org|app|Private|SQL/);
  const imported = await importLinks(shared, a, [repo, elsewhere]);
  assert.equal(imported.length, 1);
  assert.equal(imported[0].kind === 'git' && imported[0].path, '/local');
  assert.deepEqual(await importLinks(shared, a, [elsewhere]), []);
  assert.deepEqual(await importLinks(shared, a, [repo, repo]), []);
  assert.deepEqual(await importLinks(shared.replace('"pr"', '"delete"'), a, [repo]), []);
  assert.deepEqual(await repoMatches({ remote }, a, [{ ...repo, remote_url: 'https://other.invalid/org/app' }]), []);
  assert.ok(validBranch('feat/ticket-42'));
  for (const bad of ['/tmp/secret', 'main..alt', 'a b', 'fix?run', 'bad\\path']) assert.equal(validBranch(bad), false);
});

test('stale edits blocked, local next step and due reminders independent from shared task metadata', () => device(data => {
  const original = { ...empty(), details: { branch: 'main', reminder: 100 } };
  const first = writeTasks(a, readTasks(a)!, [original])!;
  const changed = { ...original, details: { ...original.details, branch: 'release' } };
  assert.deepEqual(changedParts(original, changed), ['branch']);
  const latest = writeTasks(a, first, [changed])!;
  assert.equal(writeTasks(a, first, [attachLinks(original, [draft])]), null);
  assert.ok(savePersonalNote(a, original.id, '', 'local note'));
  assert.equal(savePersonalNote(a, original.id, '', 'stale note'), false);
  assert.equal(personalNote(b, original.id), '');
  assert.equal(reminderDue(a, original, 99), false);
  assert.equal(reminderDue(a, original, 100), true);
  assert.equal(reminderDue(a, original, 101), false);
  assert.equal(data.get(first.key), latest.raw);
  assert.equal(data.get(first.key)!.includes('local note'), false);
}));

test('plan inventory keeps bounded, allowlisted operations and no rows or predicates', async () => {
  const child = { op: 'Seq Scan', object: 'SECRET', detail: 'SECRET', warnings: ['SECRET'], rows: ['SECRET'] };
  const mark = await planMark('postgres', { op: 'Hash Join', children: [child, { op: 'SECRET' }] });
  assert.deepEqual(mark.outline, [
    { depth: 0, op: 'Hash Join', warning: false },
    { depth: 1, op: 'Seq Scan', warning: true },
    { depth: 1, op: 'Other', warning: false },
  ]);
  const link = cleanTaskLink({ ...conn, plan: mark });
  assert.doesNotMatch(JSON.stringify(link), /SECRET/);
  const forged = cleanTaskLink({ ...conn, plan: { ...mark, outline: [{depth: 0, op: 'SECRET'}] } });
  assert.doesNotMatch(JSON.stringify(forged), /SECRET/);
  const large = await planMark('postgres', { op: 'Append', children: Array(200).fill(child) });
  assert.equal(large.nodes, 201);
  assert.equal(large.outline?.length, 128);
});

test('the same checkout keeps different default branches per task through a workspace switch', () => device(() => {
  const first = { ...attachLinks(empty('one'), [git, draft]), details: { branch: 'main' } };
  const second = { ...attachLinks(empty('two'), [git]), details: { branch: 'release/42' } };
  const before = writeTasks(a, readTasks(a)!, [first, second])!;
  assert.ok(writeTasks(b, readTasks(b)!, [{ ...first, details: { branch: 'other' } }]));
  const again = readTasks(a)!;
  assert.equal(again.raw, before.raw);
  assert.deepEqual(again.tasks.map(t => t.details?.branch), ['main', 'release/42']);
  assert.equal(again.tasks[0].links[1].uid, first.links[1].uid);
  assert.equal(readTasks(b)!.tasks[0].details?.branch, 'other');
}));
