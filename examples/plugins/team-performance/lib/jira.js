// Read-only Jira Cloud REST v3 client through Otto’s plugin-host broker.
//
// Pacing is a first-class concern: every call (after the first) waits
// `paceMs`, and any 429 doubles the effective pace for the rest of the client's
// life (capped). All calls are serial with retry/backoff for 429/5xx
// (honor Retry-After when provided, else 250ms×2ⁿ, 3 attempts). Shared counters
// report retries + the current pace for scan status.
//
// Notable API facts this client encodes (Jira Cloud, 2025+):
//   * /rest/api/3/search/jql paginates by nextPageToken/isLast, returns NO
//     `total`, ignores `startAt`, and defaults to id-only fields — pass an
//     explicit fields list.
//   * an issue's embedded changelog is capped; page /issue/{key}/changelog
//     when total > histories.length.
'use strict';

const http = require('node:http');
const https = require('node:https');
const { check, wait } = require('./cancellation.js');

// A hung socket must NEVER wedge a scan: without an explicit timeout a request
// whose connection dies silently (laptop sleep, VPN flip, a dropped NAT entry)
// leaves this promise pending forever, and the scan job stays `running` — which
// in turn makes the auto-scan cron bail on every tick, permanently.
const REQUEST_TIMEOUT_MS = Number(process.env.OTTO_TP_HTTP_TIMEOUT_MS) || 60000;

function request(urlStr, { method = 'GET', headers = {}, body = null, signal } = {}) {
  return new Promise((resolve, reject) => {
    const u = new URL(urlStr);
    const mod = u.protocol === 'https:' ? https : http;
    const data = body ? JSON.stringify(body) : null;
    const req = mod.request(
      {
        method,
        signal,
        hostname: u.hostname,
        port: u.port || (u.protocol === 'https:' ? 443 : 80),
        path: u.pathname + u.search,
        headers: {
          Accept: 'application/json',
          ...(data ? { 'Content-Type': 'application/json' } : {}),
          ...headers,
        },
      },
      (res) => {
        let buf = '';
        res.on('data', (c) => (buf += c));
        res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, body: buf }));
      },
    );
    req.setTimeout(REQUEST_TIMEOUT_MS, () => {
      req.destroy(new Error(`timeout after ${REQUEST_TIMEOUT_MS}ms: ${u.pathname}`));
    });
    req.on('error', reject);
    if (data) req.write(data);
    req.end();
  });
}

const MAX_PACE = 4000;

function makeClient({ hostApi, token, account }, opts = {}) {
  if (!hostApi || !token || !account) throw new Error('Missing Otto Jira broker configuration');
  const broker = String(hostApi).replace(/\/$/, '') + '/jira/proxy';
  const state = { retries: 0, paceMs: Math.max(0, Number(opts.paceMs) || 0), calls: 0 };

  async function call(pathname) {
    const [path, params] = pathname.split('?');
    const query = Object.fromEntries(new URLSearchParams(params));
    let lastErr = null;
    for (let attempt = 0; attempt < 3; attempt++) {
      check(opts.signal);
      if (state.calls++ > 0 && state.paceMs > 0) await wait(state.paceMs, opts.signal);
      let res;
      try {
        res = await request(broker, {
          method: 'POST',
          signal: opts.signal,
          headers: { Authorization: `Bearer ${token}` },
          body: { account, method: 'GET', path, query },
        });
      } catch (e) {
        check(opts.signal);
        lastErr = e;
        state.retries++;
        await wait(250 * 2 ** attempt, opts.signal);
        continue;
      }
      check(opts.signal);
      if (res.status >= 200 && res.status < 300) {
        // The outer status belongs to Otto. Preserve Jira's own rate limits,
        // transient errors and pagination inside the JSON envelope.
        const upstream = JSON.parse(res.body);
        if (!Number.isInteger(upstream?.status) || !Object.hasOwn(upstream, 'body')) {
          throw new Error('Invalid Otto Jira broker response');
        }
        res = { ...upstream, headers: upstream.headers || {} };
      } else if (res.status !== 429 && res.status < 500) {
        // Revocation during a scan must stop the scan, even mid-changelog.
        throw Object.assign(new Error(`${res.status} from Otto Jira broker`), { brokerDenied: true });
      }
      if (res.status === 429 || res.status >= 500) {
        state.retries++;
        // Getting throttled means our pace is too hot — back off permanently.
        if (res.status === 429) state.paceMs = Math.min(MAX_PACE, Math.max(500, state.paceMs * 2));
        const ra = parseFloat(res.headers['retry-after']);
        await wait(Number.isFinite(ra) ? Math.min(ra * 1000, 30000) : 250 * 2 ** attempt, opts.signal);
        lastErr = new Error(`${res.status} from ${path}`);
        continue;
      }
      if (res.status >= 200 && res.status < 300) {
        if (res.body === null || typeof res.body !== 'object') throw new Error(`bad JSON from ${path}`);
        return res.body;
      }
      throw new Error(`${res.status} from ${path}`);
    }
    throw lastErr || new Error(`request failed: ${path}`);
  }

  return {
    get retries() {
      return state.retries;
    },
    get paceMs() {
      return state.paceMs;
    },

    /** Paginated enhanced-JQL search. onPage(count) per page; maxIssues 0 = unlimited. */
    async searchAll(jql, fields, { maxIssues = 0, onPage } = {}) {
      const cap = maxIssues > 0 ? maxIssues : Infinity;
      const out = [];
      let token = null;
      while (out.length < cap) {
        const params = new URLSearchParams({
          jql,
          maxResults: '100',
          fields: fields.join(','),
        });
        if (token) params.set('nextPageToken', token);
        const page = await call(`/rest/api/3/search/jql?${params}`);
        const issues = (page && page.issues) || [];
        out.push(...(cap === Infinity ? issues : issues.slice(0, cap - out.length)));
        if (onPage) onPage(out.length);
        token = page && page.nextPageToken;
        if (!token || page.isLast || issues.length === 0) break;
      }
      return out;
    },

    /** Full issue incl. complete changelog (pages the tail when capped). */
    async issueWithChangelog(key, fields) {
      const issue = await call(
        `/rest/api/3/issue/${encodeURIComponent(key)}?expand=changelog&fields=${encodeURIComponent(fields.join(','))}`,
      );
      const cl = issue.changelog || { histories: [] };
      if (typeof cl.total === 'number' && cl.total > (cl.histories || []).length) {
        const histories = [];
        let startAt = 0;
        for (;;) {
          const page = await call(`/rest/api/3/issue/${encodeURIComponent(key)}/changelog?startAt=${startAt}&maxResults=100`);
          histories.push(...((page && page.values) || []));
          startAt = (page.startAt || 0) + ((page.values && page.values.length) || 0);
          if (page.isLast || !page.values || page.values.length === 0) break;
        }
        issue.changelog = { histories };
      }
      return issue;
    },

    /** All fields (for story-points autodetect). */
    fields() {
      return call('/rest/api/3/field');
    },

    /** Project statuses, deduped by name (statusCategory kept when present). */
    async projectStatuses(projectKey) {
      const types = await call(`/rest/api/3/project/${encodeURIComponent(projectKey)}/statuses`);
      const byName = new Map();
      for (const t of types || []) {
        for (const s of t.statuses || []) {
          if (!byName.has(s.name)) {
            byName.set(s.name, {
              name: s.name,
              category: s.statusCategory ? s.statusCategory.key : null,
            });
          }
        }
      }
      return [...byName.values()];
    },

    /** Project list for the picker. */
    async searchProjects(query = '') {
      const page = await call(`/rest/api/3/project/search?maxResults=50&query=${encodeURIComponent(query)}`);
      return ((page && page.values) || []).map((p) => ({ key: p.key, name: p.name }));
    },

    /** Assignable users of a project (people picker before the first scan). */
    async assignableUsers(projectKey) {
      const out = [];
      let startAt = 0;
      for (;;) {
        const page = await call(
          `/rest/api/3/user/assignable/search?project=${encodeURIComponent(projectKey)}&startAt=${startAt}&maxResults=100`,
        );
        const users = Array.isArray(page) ? page : [];
        out.push(...users.filter((u) => u.accountType !== 'app').map((u) => ({ id: u.accountId, name: u.displayName })));
        if (users.length < 100) break;
        startAt += users.length;
      }
      return out;
    },
  };
}

/** Find the story-points field id by conventional names (fallback 10016). */
function detectPointsField(fields) {
  const names = ['story points', 'story point estimate'];
  for (const f of fields || []) {
    if (f && f.name && names.includes(String(f.name).toLowerCase())) return f.id;
  }
  return 'customfield_10016';
}

/** Flatten an ADF document (Jira v3 rich text) to plain text. */
function adfToText(node) {
  if (node == null) return '';
  if (typeof node === 'string') return node;
  if (Array.isArray(node)) return node.map(adfToText).join('');
  let out = '';
  if (node.type === 'text') out += node.text || '';
  if (node.type === 'hardBreak') out += '\n';
  if (node.content) out += adfToText(node.content);
  if (['paragraph', 'heading', 'listItem', 'codeBlock', 'blockquote'].includes(node.type)) out += '\n';
  return out;
}

module.exports = { makeClient, detectPointsField, adfToText };
