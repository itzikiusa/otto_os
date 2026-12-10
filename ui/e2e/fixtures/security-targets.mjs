// The Security Review's two loopback origins for e2e: a Node twin of
// crates/otto-security/src/review/fixture.rs (same accounts, routes, tokens).
//
// * api: POST /api/login (JSON {username, password} for ALICE or BOB) answers
//   a JWT-shaped token in $.data.token, the x-auth-token header and the
//   SESSION cookie; a token is accepted as a bearer, an x-auth header or that
//   cookie. GET /api/orders/{id} has an IDOR (any account reads any order),
//   /api/public/orders needs no login, /api/legacy/me accepts alg none.
//   The spec mirrors the accounts below.
// * partner: every route needs the static header `x-partner-key: PARTNER_TOKEN`; HEAD is
//   405 by design; GET /v1/me.
import { createServer } from 'node:http';

const ALICE = ['alice', 'alice-Pa55-7f3c9e'];
const BOB = ['bob', 'bob-Pa55-2a81d4'];
const PARTNER_TOKEN = 'partner-static-4b1e2f90aa';
/** Order id → owner (1 = alice, 2 = bob). */
const ORDERS = [[1, 1], [2, 2], [3, 1]];

const b64 = (s) => Buffer.from(s).toString('base64url');
const unb64 = (s) => {
  try {
    return JSON.parse(Buffer.from(s, 'base64url').toString('utf8'));
  } catch {
    return null;
  }
};

function listen(handler) {
  const server = createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const [status, headers, json] = handler(req, body);
      const text = JSON.stringify(json);
      res.writeHead(status, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text), connection: 'close', ...headers });
      res.end(req.method === 'HEAD' ? undefined : text);
    });
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)));
}

/** Starts both origins; `onIssue` hears every token the api hands out. */
async function startSecurityTargets(onIssue) {
  const tokens = new Map();
  const issued = [];
  const issue = (user) => {
    const exp = Math.floor(Date.now() / 1000) + 3600;
    const token = `${b64('{"alg":"HS256","typ":"JWT"}')}.${b64(JSON.stringify({ sub: user, exp, n: issued.length }))}.sig${String(issued.length).padStart(4, '0')}`;
    issued.push(token);
    tokens.set(token, user);
    onIssue(token);
    return token;
  };
  const orders = (owner) => ORDERS.filter(([, o]) => owner == null || o === owner).map(([id, o]) => ({ id, owner: o }));
  const auth = (h) => {
    const bearer = h.authorization?.startsWith('Bearer ') ? h.authorization.slice(7) : null;
    const cookie = h.cookie?.split(';').map((c) => c.trim()).find((c) => c.startsWith('SESSION='))?.slice(8);
    const token = bearer ?? h['x-auth'] ?? cookie;
    return token && tokens.has(token) ? tokens.get(token) : null;
  };
  const api = await listen((req, body) => {
    const path = req.url.split('?')[0];
    if (req.method === 'POST' && path === '/api/login') {
      let creds = {};
      try {
        creds = JSON.parse(body);
      } catch {}
      const user = [ALICE, BOB].findIndex(([u, p]) => creds.username === u && creds.password === p);
      if (user < 0) return [401, {}, { error: 'bad credentials' }];
      const token = issue(user + 1);
      return [200, { 'x-auth-token': token, 'set-cookie': `SESSION=${token}; HttpOnly; Path=/` }, { data: { token, user: user + 1 } }];
    }
    if (req.method === 'GET' && path === '/api/public/orders') return [200, {}, orders(null)];
    if (req.method === 'GET' && path === '/api/legacy/me') {
      const t = req.headers.authorization?.startsWith('Bearer ') ? req.headers.authorization.slice(7) : '';
      const [head, claims] = t.split('.').map(unb64);
      return head && claims && (head.alg === 'none' || tokens.has(t)) ? [200, {}, { id: claims.sub }] : [401, {}, { error: 'unauthorized' }];
    }
    const user = auth(req.headers);
    if (!user) return [401, {}, { error: 'unauthorized' }];
    if (path === '/api/me') return [200, {}, { id: user }];
    if (path === '/api/my/orders') return [200, {}, orders(user)];
    const id = /^\/api\/orders\/(\d+)$/.exec(path)?.[1];
    // The IDOR: no owner check.
    const order = id && ORDERS.find(([o]) => o === Number(id));
    return order ? [200, {}, { id: order[0], owner: order[1] }] : [404, {}, { error: 'not found' }];
  });
  const partner = await listen((req) => {
    if (req.method === 'HEAD') return [405, {}, {}];
    if (req.headers['x-partner-key'] !== PARTNER_TOKEN) return [401, {}, { error: 'unauthorized' }];
    return req.url === '/v1/me' ? [200, {}, { operator: 'ops' }] : [404, {}, { error: 'not found' }];
  });
  const url = (s) => `http://127.0.0.1:${s.address().port}`;
  return { apiUrl: url(api), partnerUrl: url(partner) };
}

// Run as a child of the spec (`node security-targets.mjs`): one JSON line
// with both URLs, then one per issued token; it exits with its parent.
const { apiUrl, partnerUrl } = await startSecurityTargets((token) => console.log(JSON.stringify({ token })));
console.log(JSON.stringify({ apiUrl, partnerUrl }));
process.stdin.resume();
process.stdin.on('end', () => process.exit(0));
