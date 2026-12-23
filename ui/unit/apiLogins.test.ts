import { test } from 'node:test';
import assert from 'node:assert/strict';
import { blankAuth, claimsProblem, loginFilled, typeLabel } from '../src/modules/api/saved/logins.ts';

test('a signed token starts with what most services expect', () => {
  const jwt = blankAuth('jwt') as any;
  assert.deepEqual([jwt.algorithm, jwt.key_encoding, jwt.expires_in_minutes, jwt.signing_key], ['HS256', 'text', 5, '']);
  assert.equal(loginFilled(jwt), false);
  assert.equal(loginFilled({ ...jwt, signing_key: { $secret: 'x' } }), true);
  assert.match(typeLabel(jwt), /JWT/);
});

test('claims are a JSON object, with variables inside or outside of quotes', () => {
  assert.equal(claimsProblem(''), '');
  assert.equal(claimsProblem('{"role": "{{role}}", "tenant": {{tenant}}}'), '');
  assert.match(claimsProblem('["a"]'), /JSON object/);
  assert.match(claimsProblem('{role: 1'), /JSON object/);
});
