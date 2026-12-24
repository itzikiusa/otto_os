import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { hmacSha256, signJwt, type JwtSignOptions } from '../src/lib/api/scriptCrypto.ts';
import { runPostResponse, runPreRequest } from '../src/lib/api/scripts.ts';

interface Vectors {
  now_unix: number;
  jwt: { name: string; claims: unknown; key: string; options?: JwtSignOptions; token: string }[];
  hmac_sha256: { text: string; key: string; encoding: 'hex' | 'base64'; digest: string }[];
}
const vectors = JSON.parse(readFileSync(new URL('../src/lib/api/scriptCryptoVectors.json', import.meta.url), 'utf8')) as Vectors;
const now = vectors.now_unix * 1000 + 999;
const request = () => ({ method: 'GET', url: 'https://example.test', headers: [], body: '' });

for (const v of vectors.jwt) {
  test(`pm.jwt.sign: ${v.name}`, () => {
    assert.equal(signJwt(v.claims, v.key, v.options, now), v.token);
  });
}

test('pm.crypto.hmacSha256 gives the fixed digests', () => {
  assert.ok(vectors.hmac_sha256.length > 2);
  for (const v of vectors.hmac_sha256) assert.equal(hmacSha256(v.text, v.key, v.encoding), v.digest);
});

test('hashes are right at every length around a block', async () => {
  const { createHmac } = await import('node:crypto');
  for (let n = 0; n < 260; n += 1) {
    const text = 'x'.repeat(n);
    assert.equal(hmacSha256(text, 'k', 'hex'), createHmac('sha256', 'k').update(text).digest('hex'), `length ${n}`);
  }
  for (const [alg, name] of [['HS384', 'sha384'], ['HS512', 'sha512']] as const) {
    for (let n = 1; n < 260; n += 7) {
      const [head, body, mac] = signJwt({ x: 'y'.repeat(n) }, 'k'.repeat(n), { algorithm: alg }).split('.');
      assert.equal(mac, createHmac(name, 'k'.repeat(n)).update(`${head}.${body}`).digest('base64url'), `${alg} ${n}`);
    }
  }
});

test('a script signs a token before sending, with the clock of the run', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now });
  const [platform] = vectors.jwt;
  const code = `const token = pm.jwt.sign({ sub: 'internal' }, pm.environment.get('jwt_key'), { expiresInMinutes: 5, keyEncoding: 'base64' });
    pm.request.headers.upsert({ key: 'jwt-auth', value: token });`;
  const req = request();
  const run = runPreRequest(code, req, { jwt_key: platform.key });
  assert.equal(run.error, undefined);
  assert.deepEqual(req.headers, [{ key: 'jwt-auth', value: platform.token, enabled: true }]);
});

test('scripts after the response have them too', () => {
  const vars: Record<string, string> = {};
  const run = runPostResponse("pm.environment.set('d', pm.crypto.hmacSha256('what do ya want for nothing?', 'Jefe'))",
    { code: 200, status: 'OK', responseTime: 1, headers: {}, bodyText: '' }, vars);
  assert.equal(run.error, undefined);
  assert.equal(vars.d, vectors.hmac_sha256[0].digest);
});

test('no key, or the placeholder of a Keychain key, points to the login type', () => {
  for (const key of [undefined, '', '{{jwt_key}}', 7]) {
    assert.throws(() => signJwt({ sub: 'a' }, key), /never sees a key from the Keychain: use the login type "Signed token \(JWT\)"/);
    assert.throws(() => hmacSha256('a', key), /^TypeError: pm\.crypto\.hmacSha256 has no key/);
  }
  const run = runPreRequest("pm.jwt.sign({ sub: 'a' }, pm.environment.get('SECRET'))", request(), {});
  assert.match(run.error ?? '', /Signed token \(JWT\)/);
});

test('wrong arguments say what is right', () => {
  assert.throws(() => signJwt('sub', 'k'), /the claims are an object/);
  assert.throws(() => signJwt([], 'k'), /the claims are an object/);
  assert.throws(() => signJwt({}, 'k', { algorithm: 'RS256' as never }), /RS256 and ES256 use the login type/);
  assert.throws(() => signJwt({}, 'k', { expiresInMinutes: 0 }), /above 0/);
  assert.throws(() => signJwt({}, 'k', { keyEncoding: 'hex' as never }), /keyEncoding is/);
  assert.throws(() => signJwt({}, '%%%', { keyEncoding: 'base64-decoded' }), /not base64/);
  assert.throws(() => hmacSha256('a', 'k', 'latin1'), /'hex' or 'base64'/);
});
