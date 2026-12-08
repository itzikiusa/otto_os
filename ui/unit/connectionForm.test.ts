import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { parseConnectionUri } from '../src/modules/connections/connectionUri.ts';
import { componentFunctions } from './componentFunctions.ts';
function form(overrides: Record<string, unknown> = {}) {
  const text = readFileSync(new URL('../src/modules/connections/ConnectionForm.svelte', import.meta.url), 'utf8');
  const functions = text.slice(text.indexOf('  function buildParams()'), text.indexOf("  let dsnValue"));
  const ctx: Record<string, any> = {
    existing: null, kind: 'mysql', fHost: 'db', fPort: '', fUser: '', fDb: '', fTimezone: 'UTC', fConnString: '',
    fTemplate: '', fJump: '', fIdentity: '', sshEnabled: false, tlsMode: 'disabled', tlsVerify: true,
    tlsCaCert: '', tlsClientCert: '', tlsClientKey: '', tlsServerName: '', tunnelOpen: false,
    tunHost: '', tunPort: '', tunUser: '', tunIdentity: '', tunJump: '', secret: '', name: '',
    hasDatabaseField: new Set(['mysql','postgres','redis','mongodb','clickhouse']),
    tzKinds: new Set(['mysql','postgres','clickhouse']), tlsKinds: new Set(['mysql','postgres','redis','mongodb','clickhouse']),
    kindLabels: { ssh: 'SSH', mysql: 'MySQL', postgres: 'PostgreSQL', redis: 'Redis', mongodb: 'MongoDB', clickhouse: 'ClickHouse', custom: 'Custom' },
    URL, parseConnectionUri, toasts: { error: () => {}, success: () => {}, warn: () => {} }, ...overrides,
  };
  ctx.setKind = (kind: string) => { ctx.kind = kind; };
  runInNewContext(ts.transpileModule(functions, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx;
}
test('a cleared Port (Svelte binds null) is omitted, not saved as 0 (C-551)', () => {
  const c = form({ fPort: null, tunnelOpen: true, tunHost: 'bastion', tunPort: null });
  const result = c.buildParams();
  assert.equal(result.port, undefined);
  assert.equal(result.ssh.port, undefined);
});
test('renaming retains unknown parameters and TLS shorthand', () => {
  const c = form({ existing: { kind: 'mysql', params: { host: 'db', secure: true, custom_option: 'keep' } }, tlsMode: 'required' });
  const result = c.buildParams();
  assert.equal(result.custom_option, 'keep');
  assert.equal(result.tls.mode, 'required');
});
test('secure URI schemes enable TLS and Mongo passwords leave URI fields', () => {
  for (const scheme of ['rediss', 'clickhouse+https']) {
    const c = form(); c.parseDsn(`${scheme}://alice:secret@db:1234/app`);
    assert.equal(c.tlsMode, 'required');
  }
  const c = form(); c.parseDsn('mongodb://alice:p%40ss@db/app?authSource=admin');
  assert.equal(c.secret, 'p@ss');
  assert.equal(c.fConnString, 'mongodb://alice:{secret}@db/app?authSource=admin');
});
test('explicit field clears preserve unrelated advanced TLS and tunnel settings', () => {
  const c = form({ existing: { kind: 'mysql', params: { host: 'old', jump: 'clear-me', database: 'legacy', secure: true, custom: 'retain', tls: { mode: 'required', ca_cert: 'clear-me', advanced_tls: true }, ssh: { host: 'bastion', advanced_ssh: 'retain' } } }, tlsMode: 'required', tunnelOpen: true, tunHost: 'bastion', fDb: 'legacy' });
  const result = c.buildParams();
  assert.equal(result.custom, 'retain');
  assert.equal(result.jump, undefined);
  assert.equal(result.database, undefined);
  assert.equal(result.db, 'legacy');
  assert.equal(result.tls.ca_cert, undefined);
  assert.equal(result.tls.advanced_tls, true);
  assert.equal(result.ssh.advanced_ssh, 'retain');
  c.tlsMode = 'disabled';
  assert.equal(c.buildParams().secure, undefined);
});
test('Mongo URI: an encodable-character password never stays in the visible string (S16-15)', () => {
  // `^`, `{`, `|` and a space are re-encoded by WHATWG URL — the old replace on
  // `url.password` missed them and left the cleartext in fConnString.
  const c = form(); c.parseDsn('mongodb://alice:p^a{s|s w@h1:27017/app?authSource=admin');
  assert.equal(c.secret, 'p^a{s|s w');
  assert.equal(c.fConnString, 'mongodb://alice:{secret}@h1:27017/app?authSource=admin');
  assert.ok(!c.fConnString.includes('p^a'));
  // A malformed escape is kept raw instead of throwing out of the import.
  const m = form(); m.parseDsn('mongodb://bob:bad%zz@db/app');
  assert.equal(m.secret, 'bad%zz');
  assert.equal(m.fConnString, 'mongodb://bob:{secret}@db/app');
  // No password: unchanged.
  const n = form(); n.parseDsn('mongodb://db/app');
  assert.equal(n.secret, '');
  assert.equal(n.fConnString, 'mongodb://db/app');
  const p = form(); assert.doesNotThrow(() => p.parseDsn('postgres://u%zz:pw%zz@db/a%zz'));
  assert.equal(p.fUser, 'u%zz');
});
test('Mongo URI: an unencoded `/` in the password never stays visible (S16-307)', () => {
  const c = form(); c.parseDsn('mongodb://app:12/ss@h1:27017/db?authSource=admin');
  assert.equal(c.secret, '12/ss');
  assert.equal(c.fConnString, 'mongodb://app:{secret}@h1:27017/db?authSource=admin');
  // An `@` inside the query is an option value, not credentials.
  const q = form(); q.parseDsn('mongodb://h1:27017/db?appName=a@b');
  assert.equal(q.secret, '');
  assert.equal(q.fConnString, 'mongodb://h1:27017/db?appName=a@b');
  // An unparsable URI with credentials says how to fix it (inline, ux-design-4-06).
  const r = form();
  assert.match(r.parseDsn('mongodb://app:pa/ss@h/db'), /Percent-encode/);
  assert.equal(r.fConnString, '');
});
// ux-design-4-06: a URI that can't be read is an inline field error (the
// caller keeps the pasted value open beside it), never a toast-then-clear.
test('an unreadable or unknown-scheme URI returns an inline error and toasts nothing', () => {
  const toasted: string[] = [];
  const c = form({ toasts: { error: (t: string) => toasted.push(t), success: () => {} } });
  assert.match(c.parseDsn('mysql://app:pa/ss@db:3306/x'), /^Couldn’t read this connection URL\. Percent-encode/);
  assert.match(c.parseDsn('just some text'), /^Couldn’t read this connection URL\./);
  assert.match(c.parseDsn('ftp://host/x'), /“ftp:\/\/” isn’t a scheme Otto knows/);
  assert.deepEqual(toasted, []);
  assert.equal(c.parseDsn('mysql://app@db:3306/x'), null);
  assert.equal(c.parseDsn('   '), null);
});

test('the tunnel jump host is saved as params.ssh.proxy_jump and cleared when emptied', () => {
  const c = form({ existing: { kind: 'mysql', params: { host: 'db', ssh: { host: 'bastion', proxy_jump: 'old@hop:22' } } }, tunnelOpen: true, tunHost: 'bastion', tunJump: ' ops@hop1:22,hop2 ' });
  assert.equal(c.buildParams().ssh.proxy_jump, 'ops@hop1:22,hop2');
  c.tunJump = '';
  assert.equal(c.buildParams().ssh.proxy_jump, undefined);
});

test('a pasted IPv6 URI fills Host without its brackets', () => {
  const p = parseConnectionUri('postgres://u:p@[::1]:5432/db') as { host?: string; port?: string };
  assert.equal(p.host, '::1');
  assert.equal(p.port, '5432');
});

// Chrome before 130 (the Android emulator's Chrome 124) parses a non-special
// scheme such as mysql: or redis: as an opaque path: no host, port or user.
// A pasted URI must still fill the fields there.
test('a pasted URI fills the fields where URL leaves non-special schemes opaque', () => {
  const Real = URL;
  const special = new Set(['http:', 'https:', 'ws:', 'wss:', 'ftp:', 'file:']);
  class OpaqueURL extends Real {
    #opaque: boolean;
    #path: string;
    constructor(s: string | URL, base?: string | URL) {
      super(s, base);
      this.#opaque = !special.has(super.protocol);
      this.#path = String(s).slice(super.protocol.length).split(/[?#]/)[0];
    }
    get hostname() { return this.#opaque ? '' : super.hostname; }
    get port() { return this.#opaque ? '' : super.port; }
    get username() { return this.#opaque ? '' : super.username; }
    get password() { return this.#opaque ? '' : super.password; }
    get pathname() { return this.#opaque ? this.#path : super.pathname; }
  }
  globalThis.URL = OpaqueURL as typeof URL;
  try {
    const p = parseConnectionUri('clickhouse://default:pw@127.0.0.1:8399/shop?tls=true') as Record<string, unknown>;
    assert.equal(p.kind, 'clickhouse');
    assert.equal(p.host, '127.0.0.1');
    assert.equal(p.port, '8399');
    assert.equal(p.user, 'default');
    assert.equal(p.secret, 'pw');
    assert.equal(p.db, 'shop');
    assert.equal(p.tlsMode, 'required');
    assert.equal(p.name, '127.0.0.1/shop');
  } finally {
    globalThis.URL = Real;
  }
});

test('re-pasting a URI replaces every field the first one filled (R1-007)', () => {
  const c = form();
  c.parseDsn('mysql://admin:prod-secret@prod.internal:3307/billing');
  assert.equal(c.secret, 'prod-secret');
  c.parseDsn('mysql://staging.internal/test');
  assert.equal(c.fHost, 'staging.internal');
  assert.equal(c.secret, '');
  assert.equal(c.fUser, '');
  assert.equal(c.fPort, '');
  assert.equal(c.fDb, 'test');
});

test('a Test answer for values edited while it ran is dropped (R1-051)', async () => {
  let resolve!: (v: unknown) => void;
  const ctx = componentFunctions(new URL('../src/modules/connections/ConnectionForm.svelte', import.meta.url), ['testUnsaved'], {
    testing: false, testResult: null, testedSig: '', testSeq: 0, formSig: 'sig1', kind: 'mysql', existing: null, secret: '',
    auth: { isRoot: true }, ws: { currentId: 'w' }, buildParams: () => ({}), loadErrorText: String, queueMicrotask, testPanel: null,
    api: { post: () => new Promise((r) => { resolve = r; }) },
  });
  const run = ctx.testUnsaved();
  ctx.formSig = 'sig2'; // the host was edited while the probe ran
  resolve({ ok: true, message: 'Connected' });
  await run;
  assert.equal(ctx.testing, false);
  assert.equal(ctx.testResult, null, 'no green Connected for untested values');
});
