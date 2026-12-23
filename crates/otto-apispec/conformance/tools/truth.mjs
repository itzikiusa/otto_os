// Shared by the JavaScript projects: turns a framework's own route list into truth.json and
// calls every route once without and once with a login.
import { writeFileSync } from 'node:fs';
import http from 'node:http';
import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { promisify } from 'node:util';

let port_ = 0;

/** Sends the full requests of truth_calls.json; $OBSERVE is tools/observe.py. */
export async function observe(file) {
  if (process.env.OBSERVE && port_ && existsSync('truth_calls.json'))
    await promisify(execFile)('python3', [process.env.OBSERVE, file, 'truth_calls.json', `http://127.0.0.1:${port_}`]);
}

export const param = (name, more = {}) => ({ name, in: 'path', required: true, ...more });

/** Colon paths: ":id", ":id(\\d+)", ":id<int>", ":id?", "*", "*rest", ":rest*", "{/:ext}". Returns one entry per optional form. */
export function openApiPaths(raw) {
  const out = [];
  const group = /\{([^{}]*)\}/.exec(raw);
  if (group) {
    const with_ = openApiPaths(raw.replace(group[0], group[1]));
    const without = openApiPaths(raw.replace(group[0], ''));
    return [...with_, ...without].map((x) => ({ ...x, optional: true }));
  }
  const opt = /\/?:(\w+)(\([^)]*\))?\?/.exec(raw);
  if (opt) {
    const with_ = openApiPaths(raw.replace(opt[0], opt[0].slice(0, -1)));
    const without = openApiPaths(raw.replace(opt[0], '') || '/');
    return [...with_, ...without].map((x) => ({ ...x, optional: true }));
  }
  const parameters = [];
  const path = raw.replace(/:(\w+)(\((?:[^()]|\([^()]*\))*\)|\{[^}]*\}|<[^>]*>)?([*+])?|\*(\w*)/g, (m, name, pattern, many, wild) => {
    const p = name ? param(name) : param(wild || 'path', { wildcard: true, ...(wild ? {} : { unnamed: true }) });
    if (pattern) p.pattern = pattern.slice(1, -1);
    if (many) p.wildcard = true;
    parameters.push(p);
    return `{${p.name}}`;
  });
  out.push({ path, parameters });
  return out;
}

/**
 * A regular expression that is plain text and groups without a name, each inside one segment, from the start to the
 * end of the path: /^\/a\/(\d+)$/ is "/a/{path}". Anything else has no OpenAPI form and gives null.
 */
export function regexPath(re) {
  if (re.flags || !/^\^.*\$$/.test(re.source)) return null;
  const parameters = [];
  let path = '';
  let rest = re.source.slice(1, -1);
  while (rest) {
    const text = /^(?:\\([/.-])|([\w/~-]))/.exec(rest);
    const group = /^\(((?:\\[dw]|\[[^\][/]+\])\+)\)/.exec(rest);
    if (text) path += text[1] ?? text[2];
    else if (group && !path.endsWith('}')) {
      const p = param(`path${parameters.length ? parameters.length + 1 : ''}`, { unnamed: true, pattern: group[1] });
      parameters.push(p);
      path += `{${p.name}}`;
    } else return null;
    rest = rest.slice((text ?? group)[0].length);
  }
  return { path, parameters };
}

export function sample(op) {
  return op.sample ?? op.path.replace(/\{(\w+)\}/g, '7');
}

export function httpCall(port, { headers = {} } = {}) {
  port_ = port;
  return (op, withLogin) =>
    new Promise((done, fail) => {
      const req = http.request({ host: '127.0.0.1', port, method: op.method === 'ANY' ? 'GET' : op.method, path: sample(op),
        headers: { connection: 'close', ...headers, ...(op.host ? { host: op.host } : {}), ...op.headers, ...(withLogin ? { authorization: 'Bearer letmein', 'x-api-key': 'letmein' } : {}) } }, (res) => {
        res.on('error', () => {});
        done({ status: res.statusCode, challenge: res.headers['www-authenticate'], mime: res.headers['content-type'] });
        res.destroy();
      });
      req.on('upgrade', (res, s) => (s.destroy(), done({ status: res.statusCode })));
      req.on('connect', (res, s) => (s.destroy(), done({ status: res.statusCode })));
      req.on('error', (e) => fail(new Error(`${op.method} ${op.path}: ${e.message}`)));
      req.setTimeout(8000, () => req.destroy(new Error('no answer: ' + op.method + ' ' + op.path)));
      req.end();
    });
}

/** ops: [{method, path, parameters, raw_path?, kind?}]; kind "implicit" and "runtime" go to their own lists. */
export async function writeTruth({ framework, version, how, ops, call, notes = '', ...more }) {
  const rows = { operations: [], runtime_only: [], implicit: [] };
  const seen = new Set();
  for (const op of ops) {
    const key = `${op.method} ${op.path} ${op.host ?? ''}`;
    if (seen.has(key)) continue;
    seen.add(key);
    if (call && op.kind !== 'regex') {
      const plain = await call(op, false);
      op.auth ??= { required: plain.status === 401, ...(plain.challenge ? { challenge: plain.challenge } : {}) };
      op.status_without_login = plain.status;
      const login = await call(op, true);
      op.status_with_login = login.status;
      op.content_type = login.mime;
    }
    const where = ['implicit', 'websocket'].includes(op.kind) ? 'implicit' : op.kind === 'regex' || op.path.includes('/from-env') ? 'runtime_only' : 'operations';
    rows[where].push(op);
  }
  // Some frameworks list a route for any method once per method; that is one ANY operation.
  const usual = ['GET', 'POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS'];
  for (const [name, list] of Object.entries(rows)) {
    const byPath = Object.groupBy(list, (o) => `${o.path} ${o.host ?? ''}`);
    rows[name] = Object.values(byPath).flatMap((same) => {
      const methods = same.map((o) => o.method);
      if (!usual.every((m) => methods.includes(m))) return same;
      return [{ ...same[methods.indexOf('GET')], method: 'ANY', any_methods: methods.sort() }];
    });
  }
  const order = (a, b) => (a.path + ' ' + a.method < b.path + ' ' + b.method ? -1 : 1);
  for (const list of Object.values(rows)) list.sort(order);
  writeFileSync('truth.json', JSON.stringify({ framework, version, how_obtained: how, verified_by_running: true, notes, ...rows, ...more }, null, 1) + '\n');
  await observe('truth.json');
}
