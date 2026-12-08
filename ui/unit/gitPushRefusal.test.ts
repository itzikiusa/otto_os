import { test } from 'node:test';
import assert from 'node:assert/strict';
import { pushRefusal } from '../src/modules/git/push-errors.ts';
import { isCommitSecretRefusal, isIdentityMissing, parseIdentity } from '../src/lib/gitCommit.ts';

test('a non-fast-forward 409 is a rejection the user can act on', () => {
  const msg =
    "conflict: push rejected: the remote branch has commits yours doesn't — pull to bring them in, then push again (! [rejected] main -> main (fetch first))";
  assert.equal(pushRefusal(409, msg), 'rejected');
});

test('a refused lease is told apart from a plain rejection', () => {
  const msg =
    'force push refused: the remote branch moved since you last fetched and integrated it — fetch, review the new commits, then try again (! [rejected] main -> main (stale info))';
  assert.equal(pushRefusal(409, msg), 'lease');
});

test('anything else — auth, network, other 409s — is not a push refusal', () => {
  assert.equal(pushRefusal(502, 'git exited 128: fatal: Authentication failed'), null);
  assert.equal(pushRefusal(502, 'push rejected: the remote branch'), null);
  assert.equal(pushRefusal(409, 'Please commit your changes or stash them'), null);
  assert.equal(pushRefusal(undefined, 'push rejected:'), null);
});

test('a staged-secret 409 can be committed anyway; other failures cannot (G-007)', () => {
  const msg = 'conflict: commit refused: 1 potential secret(s) in the staged changes (a.txt:2) — unstage them, or commit anyway';
  assert.equal(isCommitSecretRefusal({ status: 409, message: msg }), true);
  assert.equal(isCommitSecretRefusal({ status: 502, message: msg }), false);
  assert.equal(isCommitSecretRefusal({ status: 409, message: 'conflict: nothing to commit' }), false);
  assert.equal(isCommitSecretRefusal(null), false);
});

test('a missing identity is recognised and Name <email> parses (G-140)', () => {
  assert.equal(isIdentityMissing({ message: 'upstream: Author identity unknown\n*** Please tell me who you are.' }), true);
  assert.equal(isIdentityMissing({ message: 'nothing to commit' }), false);
  assert.deepEqual(parseIdentity(' Ada Lovelace <ada@example.com> '), { user_name: 'Ada Lovelace', user_email: 'ada@example.com' });
  assert.equal(parseIdentity('Ada Lovelace'), null);
  assert.equal(parseIdentity('<ada@example.com>'), null);
});
