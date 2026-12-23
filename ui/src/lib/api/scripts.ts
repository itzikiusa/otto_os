import { compileSafeRegExp } from '../regexCache.ts';
// Pre-request / post-response script runtime. Runs the user's JS with a
// Postman-compatible-ish `pm` object so requests can be mutated, variables set
// (request chaining), and tests asserted. Scripts are the user's own code run
// against their own endpoints, so this is a convenience runtime, not a security
// sandbox.

import type { ApiKeyVal } from './types';
import { evalScript } from './scriptEval.ts';
import { scriptCrypto } from './scriptCrypto.ts';
import { safeJsonParseResult } from '../safeJson.ts';

export interface PreRequestReq {
  method: string;
  url: string;
  headers: ApiKeyVal[];
  body: string;
}

export interface ResponseCtx {
  code: number;
  status: string;
  responseTime: number;
  headers: Record<string, string>;
  bodyText: string;
}

export interface TestResult {
  name: string;
  passed: boolean;
  error?: string;
}

export type VariableWrites = Record<string, string | null>;

/** Apply only explicit set/unset calls; last completed script wins per key. */
export function mergeVariableWrites(current: Record<string, string>, writes: VariableWrites): Record<string, string> {
  const next = { ...current };
  for (const [key, value] of Object.entries(writes)) {
    if (value === null) delete next[key];
    else Object.defineProperty(next, key, {value, enumerable:true, configurable:true, writable:true});
  }
  return next;
}

export interface ScriptRun {
  writes?: VariableWrites;
  logs: string[];
  error?: string;
  tests: TestResult[];
}

function expect(actual: unknown) {
  const make = (negated: boolean): Record<string, unknown> => {
    const assert = (cond: boolean, msg: string): void => {
      const ok = negated ? !cond : Boolean(cond);
      if (!ok) throw new Error(negated ? `not: ${msg}` : msg);
    };
    const deepEq = (e: unknown) =>
      assert(JSON.stringify(actual) === JSON.stringify(e), `expected ${JSON.stringify(actual)} to equal ${JSON.stringify(e)}`);
    const strictEq = (e: unknown) =>
      assert(actual === e, `expected ${JSON.stringify(actual)} to equal ${JSON.stringify(e)}`);
    const includes = (e: unknown) =>
      assert(
        (typeof actual === 'string' && actual.includes(String(e)))
          || (Array.isArray(actual) && actual.includes(e))
          || (actual !== null && typeof actual === 'object' && Object.prototype.hasOwnProperty.call(actual, String(e))),
        `expected ${JSON.stringify(actual)} to include ${JSON.stringify(e)}`,
      );
    const typeCheck = (t: unknown) => {
      const want = String(t).toLowerCase();
      const got = actual === null ? 'null' : Array.isArray(actual) ? 'array' : typeof actual;
      assert(got === want, `expected ${JSON.stringify(actual)} to be a ${want}`);
    };
    const api: Record<string, unknown> = {
      toBe: strictEq,
      toEqual: deepEq,
      equal: strictEq,
      equals: strictEq,
      eq: strictEq,
      eql: deepEq,
      toContain: includes,
      include: includes,
      includes,
      contain: includes,
      contains: includes,
      toBeTruthy: () => assert(!!actual, `expected ${JSON.stringify(actual)} to be truthy`),
      toBeFalsy: () => assert(!actual, `expected ${JSON.stringify(actual)} to be falsy`),
      above: (n: number) => assert(Number(actual) > n, `expected ${actual} to be above ${n}`),
      below: (n: number) => assert(Number(actual) < n, `expected ${actual} to be below ${n}`),
      least: (n: number) => assert(Number(actual) >= n, `expected ${actual} to be at least ${n}`),
      most: (n: number) => assert(Number(actual) <= n, `expected ${actual} to be at most ${n}`),
      a: typeCheck,
      an: typeCheck,
      status: (code: number) => {
        const got = actual && typeof actual === 'object' && 'code' in actual ? (actual as { code: unknown }).code : actual;
        assert(got === code, `expected status ${String(got)} to equal ${code}`);
      },
      header: (name: string, val?: string) => {
        const lower = String(name).toLowerCase();
        const hdrs = actual && typeof actual === 'object' && 'headers' in actual
          ? (actual as { headers: Record<string, unknown> }).headers
          : {};
        const got = typeof hdrs?.get === 'function'
          ? (hdrs.get as (k: string) => unknown)(lower)
          : hdrs?.[lower];
        if (val === undefined) assert(got !== undefined, `expected header ${name} to exist`);
        else assert(got === val, `expected header ${name} (${JSON.stringify(got)}) to equal ${JSON.stringify(val)}`);
      },
      property: (prop: string, val?: unknown) => {
        const has = actual !== null && actual !== undefined && Object.prototype.hasOwnProperty.call(actual, prop);
        assert(has, `expected ${JSON.stringify(actual)} to have property ${JSON.stringify(prop)}`);
        if (val !== undefined && !negated) {
          assert((actual as Record<string, unknown>)[prop] === val, `expected property ${prop} (${JSON.stringify((actual as Record<string, unknown>)[prop])}) to equal ${JSON.stringify(val)}`);
        }
      },
      lengthOf: (n: number) => {
        const len = actual && typeof (actual as { length?: unknown }).length === 'number'
          ? (actual as { length: number }).length
          : undefined;
        assert(len === n, `expected length ${String(len)} to equal ${n}`);
      },
      match: (re: RegExp | string) => assert(
        re instanceof RegExp ? re.test(String(actual)) : (compileSafeRegExp(String(re))?.test(String(actual)) ?? false),
        `expected ${JSON.stringify(actual)} to match ${String(re)}`,
      ),
    };
    const chain = () => api;
    for (const k of ['to', 'be', 'been', 'is', 'that', 'which', 'and', 'has', 'have', 'with', 'at', 'of', 'same', 'but', 'does', 'still']) {
      Object.defineProperty(api, k, { get: chain, enumerable: false });
    }
    Object.defineProperty(api, 'not', { get: () => make(!negated), enumerable: false });
    Object.defineProperty(api, 'deep', {
      get: () => Object.assign(Object.create(api), { equal: deepEq, equals: deepEq, eq: deepEq }),
      enumerable: false,
    });
    Object.defineProperty(api, 'ok', {
      get: () => { assert(!!actual, `expected ${JSON.stringify(actual)} to be truthy`); return api; },
      enumerable: false,
    });
    Object.defineProperty(api, 'true', {
      get: () => { assert(actual === true, `expected ${JSON.stringify(actual)} to be true`); return api; },
      enumerable: false,
    });
    Object.defineProperty(api, 'false', {
      get: () => { assert(actual === false, `expected ${JSON.stringify(actual)} to be false`); return api; },
      enumerable: false,
    });
    Object.defineProperty(api, 'null', {
      get: () => { assert(actual === null, `expected ${JSON.stringify(actual)} to be null`); return api; },
      enumerable: false,
    });
    Object.defineProperty(api, 'undefined', {
      get: () => { assert(actual === undefined, `expected ${JSON.stringify(actual)} to be undefined`); return api; },
      enumerable: false,
    });
    Object.defineProperty(api, 'exist', {
      get: () => { assert(actual !== null && actual !== undefined, 'expected value to exist'); return api; },
      enumerable: false,
    });
    return api;
  };
  return make(false);
}

function varApi(vars: Record<string, string>, writes: VariableWrites) {
  return {
    get: (k: string): string | undefined => vars[k],
    set: (k: string, v: unknown): void => {
      const value = typeof v === 'string' ? v : JSON.stringify(v);
      Object.defineProperty(vars, k, {value, enumerable:true, configurable:true, writable:true});
      writes[k] = value;
    },
    unset: (k: string): void => { delete vars[k]; writes[k] = null; },
    has: (k: string): boolean => k in vars,
    toObject: (): Record<string, string> => ({ ...vars }),
  };
}

export const SCRIPT_OUTPUT_ENTRIES = 1000;
export const SCRIPT_OUTPUT_BYTES = 256 * 1024;

class ScriptBudgetError extends Error {
  constructor() { super('Script output budget exceeded (1000 entries / 256 KiB).'); this.name = 'ScriptBudgetError'; }
}

function run(code: string, pm: unknown): ScriptRun {
  const logs: string[] = [];
  const tests: TestResult[] = [];
  let entries = 0, bytes = 0;
  const charge = (text: string) => {
    // UTF-16 size is a conservative retained-text budget, without allocating an
    // encoded copy of an arbitrarily large console argument.
    const size = text.length * 2;
    if (entries >= SCRIPT_OUTPUT_ENTRIES || size > SCRIPT_OUTPUT_BYTES - bytes) throw new ScriptBudgetError();
    entries++; bytes += size;
  };
  const log = (text: string) => { charge(text); logs.push(text); };
  const consoleProxy = {
    log: (...a: unknown[]) => log(a.map((x) => typeof x === 'string' ? x : JSON.stringify(x)).join(' ')),
    error: (...a: unknown[]) => log('ERROR: ' + a.map(String).join(' ')),
    warn: (...a: unknown[]) => log('WARN: ' + a.map(String).join(' ')),
    info: (...a: unknown[]) => log(a.map(String).join(' ')),
  };
  (pm as { __recordTest: (test: TestResult) => void }).__recordTest = (test) => {
    charge(test.name + (test.error ?? '')); tests.push(test);
  };
  try {
    // Executed in a dedicated Worker by interactive callers via our CSP-safe
    // AST evaluator (zero `eval` / `new Function`, allowing strict Rune CSP).
    evalScript(code, { pm, console: consoleProxy });
    return { logs, tests };
  } catch (e) {
    return { logs, tests, error: e instanceof Error ? `${e.name}: ${e.message}` : String(e) };
  }
}

/** Run a pre-request script. Mutates `req` (headers/url/body) and `vars` in place. */
export function runPreRequest(code: string, req: PreRequestReq, vars: Record<string, string>): ScriptRun {
  if (!code.trim()) return { logs: [], tests: [] };
  const headers = {
    add: (h: { key: string; value: string }) => req.headers.push({ key: h.key, value: h.value, enabled: true }),
    upsert: (h: { key: string; value: string }) => {
      const i = req.headers.findIndex((x) => x.key.toLowerCase() === h.key.toLowerCase());
      if (i >= 0) req.headers[i] = { ...req.headers[i], value: h.value };
      else req.headers.push({ key: h.key, value: h.value, enabled: true });
    },
    remove: (k: string) => { req.headers = req.headers.filter((x) => x.key.toLowerCase() !== k.toLowerCase()); },
    get: (k: string) => req.headers.find((x) => x.key.toLowerCase() === k.toLowerCase())?.value,
  };
  const writes: VariableWrites = Object.create(null);
  const v = varApi(vars, writes);
  const pm = {
    environment: v,
    variables: v,
    globals: v,
    expect,
    ...scriptCrypto,
    request: {
      get method() { return req.method; },
      set method(m: string) { req.method = m; },
      get url() { return req.url; },
      set url(u: string) { req.url = u; },
      get body() { return req.body; },
      set body(b: string) { req.body = b; },
      headers,
      addHeader: headers.add,
    },
  };
  return { ...run(code, pm), writes };
}

/** Run a post-response (test) script. Reads the response, may set `vars`. */
export function runPostResponse(code: string, resp: ResponseCtx, vars: Record<string, string>): ScriptRun {
  if (!code.trim()) return { logs: [], tests: [] };
  const writes: VariableWrites = Object.create(null);
  const v = varApi(vars, writes);
  const headers: Record<string, string> & { get?: (k: string) => string | undefined; has?: (k: string) => boolean } = { ...resp.headers };
  Object.defineProperties(headers, {
    get: {
      value: (k: string) => headers[String(k).toLowerCase()],
      enumerable: false,
    },
    has: {
      value: (k: string) => String(k).toLowerCase() in headers,
      enumerable: false,
    },
  });
  let jsonMemoInit = false;
  let jsonMemoVal: unknown;
  let jsonMemoErr: unknown;
  const response: Record<string, unknown> = {
    code: resp.code,
    status: resp.status,
    responseTime: resp.responseTime,
    headers,
    text: () => resp.bodyText,
    json: () => {
      if (!jsonMemoInit) {
        jsonMemoInit = true;
        const parsed = safeJsonParseResult<unknown>(resp.bodyText);
        if (parsed.ok) jsonMemoVal = parsed.value;
        else jsonMemoErr = parsed.error;
      }
      if (jsonMemoErr !== undefined) throw jsonMemoErr;
      return jsonMemoVal;
    },
  };
  Object.defineProperty(response, 'to', {
    get: () => expect(response).to,
    enumerable: false,
  });
  const pm: { __recordTest: (test: TestResult) => void; [k: string]: unknown } = {
    __recordTest: () => {},
    environment: v,
    variables: v,
    globals: v,
    expect,
    ...scriptCrypto,
    response,
    test: (name: string, fn: () => void) => {
      let result: TestResult = { name: String(name), passed: true };
      try { fn(); } catch (e) {
        if (e instanceof ScriptBudgetError) throw e;
        result = { name: String(name), passed: false, error: e instanceof Error ? e.message : String(e) };
      }
      pm.__recordTest(result);
    },
  };
  return { ...run(code, pm), writes };
}

/** Network entry points a script must never reach. Interactive scripts run
 *  in a Worker of the app's own webview, so a call from there would leave
 *  from the app itself — around the daemon's private-address guard, to
 *  localhost or the LAN. Requests go through the API client, never a script. */
export const SCRIPT_BLOCKED_GLOBALS = [
  'fetch', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'importScripts', 'Worker', 'SharedWorker', 'WebTransport',
] as const;

/** Replace every {@link SCRIPT_BLOCKED_GLOBALS} entry on `scope` — its own
 *  property and the one on each prototype up its chain, so
 *  `Object.getPrototypeOf(self).fetch` is no way around it — and
 *  `navigator.sendBeacon` with a function that throws. Called once in the
 *  script Worker before any script runs. */
export function blockScriptNetwork(scope: object): void {
  const lock = (target: object, name: string) => {
    const blocked = function blockedNetworkApi(): never {
      throw new Error(`${name} is not available in API-client scripts — send requests with the API client`);
    };
    try {
      Object.defineProperty(target, name, { value: blocked, writable: false, configurable: false });
    } catch {
      // Already non-configurable (locked earlier): nothing to replace.
    }
  };
  const lockEverywhere = (target: object, name: string) => {
    lock(target, name);
    for (let proto = Object.getPrototypeOf(target); proto && proto !== Object.prototype; proto = Object.getPrototypeOf(proto)) {
      if (Object.prototype.hasOwnProperty.call(proto, name)) lock(proto, name);
    }
  };
  for (const name of SCRIPT_BLOCKED_GLOBALS) lockEverywhere(scope, name);
  const nav = (scope as { navigator?: unknown }).navigator;
  if (nav && typeof nav === 'object') lockEverywhere(nav, 'sendBeacon');
}
