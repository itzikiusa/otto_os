// Sign-ins (lib/signinModel.ts): the word for each state, the way forward the
// card offers, and the checks that keep the password off the wrong host.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  hostProblem, hostsProblem, isRunning, mismatch, nextSteps, parseHosts, signinWord, sortSignins, urlProblem, waitsForPerson,
} from '../src/lib/signinModel.ts';
import { plainError, signedOut } from '../src/lib/signedOut.ts';
import type { Signin, SigninState } from '../src/lib/api/types/signins.ts';

const signin = (over: Partial<Signin> = {}): Signin => ({
  id: 's1', name: 'Jenkins', url: 'https://jenkins.example.com/', credential: null, hosts: ['login.example.com'], provider: null,
  state: 'signed_out', two_factor: null, reason: null, message: null, at_host: null, error_code: null, options: [], page_id: null,
  renewing: false, last_success_at: null, expires_at: null, used_by: [], created_at: '', updated_at: '', ...over,
});

test('every state has a word, and only a live one pulses', () => {
  const words = (['signed_out', 'signing_in', 'waiting_2fa', 'needs_you', 'signed_in', 'failed'] as SigninState[]).map((state) => signinWord({ state }));
  assert.equal(new Set(words.map((w) => w.label)).size, 6);
  assert.deepEqual(words.map((w) => w.live), [false, true, true, false, false, false]);
  assert.equal(signinWord({ state: 'signed_out', renewing: true }).label, 'Renewing…');
});

test('those that wait for the person come first', () => {
  const list = [signin({ id: 'a', name: 'A' }), signin({ id: 'z', name: 'Z', state: 'waiting_2fa' }), signin({ id: 'm', name: 'M', state: 'signing_in' }), signin({ id: 'b', name: 'B', state: 'needs_you' })];
  assert.deepEqual(sortSignins(list).map((s) => s.id), ['b', 'z', 'm', 'a']);
  assert.ok(waitsForPerson(list[1]) && isRunning(list[1]) && !isRunning(list[3]));
});

test('the second factor is never something Otto offers to do: only a code box, the page, or cancel', () => {
  for (const kind of ['push', 'number', 'code'] as const) {
    const steps = nextSteps(signin({ state: 'waiting_2fa', page_id: 'p', two_factor: { kind, number: '42', refused: false } }));
    assert.deepEqual(steps, kind === 'code' ? ['code', 'open_page', 'cancel'] : ['open_page', 'cancel']);
  }
});

test('a refused password asks for a new one first', () => {
  assert.equal(nextSteps(signin({ state: 'failed', reason: 'wrong_password' }))[0], 'update_password');
  assert.equal(nextSteps(signin({ state: 'failed', reason: 'username_refused' }))[0], 'edit');
  assert.deepEqual(nextSteps(signin({ state: 'failed', reason: 'timed_out' })), ['sign_in']);
  assert.deepEqual(nextSteps(signin({ state: 'signed_out', reason: 'credential_missing' })), ['edit', 'sign_in']);
});

test('a check only a person can pass opens the page; without a page it starts over', () => {
  assert.deepEqual(nextSteps(signin({ state: 'needs_you', reason: 'bot_check', page_id: 'p' })), ['open_page', 'cancel']);
  assert.deepEqual(nextSteps(signin({ state: 'needs_you', reason: 'bot_check' })), ['sign_in']);
  assert.equal(nextSteps(signin({ state: 'needs_you', reason: 'choose_provider', options: ['A', 'B'], page_id: 'p' }))[0], 'choose_provider');
  assert.equal(nextSteps(signin({ state: 'needs_you', reason: 'host_not_allowed', at_host: 'sts.example.com', page_id: 'p' }))[0], 'allow_host');
});

test('hosts are exact names: no pattern, port, address, scheme or Cloudflare Access', () => {
  assert.equal(hostProblem('login.microsoftonline.com'), '');
  for (const bad of ['*.example.com', 'login.example.com:8443', 'https://login.example.com', '10.0.0.1', 'localhost', 'a@b.example.com', '-x.example.com', 'team.cloudflareaccess.com', 'cloudflareaccess.com']) {
    assert.notEqual(hostProblem(bad), '', bad);
  }
  // A name that only ends the same way is not Cloudflare's.
  assert.equal(hostProblem('notcloudflareaccess.com'), '');
  assert.deepEqual(parseHosts(' Login.Example.com, sts.example.com\nlogin.example.com '), ['login.example.com', 'sts.example.com']);
  assert.notEqual(hostsProblem([]), '');
  assert.notEqual(hostsProblem(Array.from({ length: 9 }, (_, i) => `h${i}.example.com`)), '');
});

test('the address is https, a host name, and carries no password', () => {
  assert.equal(urlProblem('https://jenkins.example.com/ci'), '');
  for (const bad of ['', 'jenkins.example.com', 'http://jenkins.example.com', 'https://me:pw@jenkins.example.com', 'https://10.0.0.1/', 'https://localhost/']) {
    assert.notEqual(urlProblem(bad), '', bad);
  }
});

test('a Jenkins or Argo CD connection only takes a sign-in for its own origin', () => {
  const s = signin();
  assert.equal(mismatch('jenkins', 'https://jenkins.example.com', s), '');
  for (const other of ['https://jenkins.example.com:8443/', 'http://jenkins.example.com/', 'https://jenkins.example.com.evil.test/']) {
    assert.notEqual(mismatch('argocd', other, s), '', other);
  }
  assert.equal(mismatch('k8s', 'https://other.example.com', s), '');
});

test('the signed-out sentence is the daemon’s own, also inside a tool’s output', () => {
  const rust = readFileSync(new URL('../../crates/otto-core/src/signin.rs', import.meta.url), 'utf8');
  assert.match(rust, /SIGNED_OUT_PREFIX: &str = "Signed out of "/);
  assert.match(rust, /\{SIGNED_OUT_PREFIX\}“\{name\}” \(\{\}\)\. Sign in again to continue\./);
  assert.deepEqual(signedOut('Signed out of “Prod K8s” (12ab9f). Sign in again to continue.'), { name: 'Prod K8s', ref: '12ab9f' });
  const kubectl = 'Error from server (Forbidden): Signed out of “K8s” (s1). Sign in again to continue.\n';
  assert.deepEqual(signedOut(kubectl), { name: 'K8s', ref: 's1' });
  // A name with quotes and brackets of its own.
  assert.deepEqual(signedOut('Signed out of “Prod “EU” (new)” (12ab9f). Sign in again to continue.'), { name: 'Prod “EU” (new)', ref: '12ab9f' });
  assert.equal(signedOut('Signed out of everything'), null);
  assert.equal(signedOut(null), null);
  // A person reads the name only.
  assert.equal(plainError(kubectl), 'Error from server (Forbidden): Signed out of “K8s”. Sign in again to continue.\n');
  assert.equal(plainError('$& is untouched'), '$& is untouched');
});

test('every reason the daemon can send is known here', () => {
  const rust = readFileSync(new URL('../../crates/otto-signin/src/types.rs', import.meta.url), 'utf8');
  const body = /pub enum Reason \{([\s\S]*?)\n\}/.exec(rust)![1];
  const codes = [...body.matchAll(/^ {4}([A-Z][A-Za-z]+),/gm)].map((m) => m[1].replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase());
  assert.ok(codes.length > 20);
  const ts = readFileSync(new URL('../src/lib/api/types/signins.ts', import.meta.url), 'utf8');
  for (const code of codes) assert.ok(ts.includes(`'${code}'`), code);
});
