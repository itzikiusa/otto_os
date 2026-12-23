import { safeJsonParse, safeJsonParseArray } from '../safeJson.ts';
// Code-snippet generation for the API client. Turns the current draft into a
// ready-to-run request in several languages. Variables ({{var}}) are left
// as-is (the user can paste real values).

import type { ApiDraft } from '../stores/apiClient.svelte';
import type { ApiKeyVal } from './types';
import { signedTokenHeader } from './apiSecretShapes.ts';

export type CodeLang = 'curl' | 'javascript' | 'typescript' | 'python' | 'go';

export const CODE_LANGS: { id: CodeLang; label: string }[] = [
  { id: 'curl', label: 'cURL' },
  { id: 'javascript', label: 'JavaScript (fetch)' },
  { id: 'typescript', label: 'TypeScript (fetch)' },
  { id: 'python', label: 'Python (requests)' },
  { id: 'go', label: 'Go (net/http)' },
];

interface MultipartRow {
  key: string;
  type?: 'text' | 'file';
  value: string;
  filename?: string;
}

interface Effective {
  method: string;
  url: string;
  headers: [string, string][];
  body: string | null;
  multipart: MultipartRow[] | null;
  verifySsl: boolean;
  followRedirects: boolean;
  timeoutSec: number | null;
}

const SENSITIVE_HEADER_RE = /^(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|x-auth-token)$/i;

function live(rows: ApiKeyVal[]): ApiKeyVal[] {
  return rows.filter((r) => r.enabled !== false && r.key.trim() !== '');
}

/** Resolve the draft into a concrete request (url+query, headers+auth, body). */
function effective(d: ApiDraft): Effective {
  let url = d.url;
  const qs = live(d.query)
    .map((q) => `${encodeURIComponent(q.key)}=${encodeURIComponent(q.value)}`)
    .join('&');
  if (qs) url += (url.includes('?') ? '&' : '?') + qs;

  const headers: [string, string][] = live(d.headers).map((h) => [
    h.key,
    SENSITIVE_HEADER_RE.test(h.key.trim()) && h.value && !h.value.includes('{{') ? '***' : h.value,
  ]);
  const hasCt = headers.some(([k]) => k.toLowerCase() === 'content-type');
  if ((d.body_mode === 'json' || d.body_mode === 'graphql') && d.body.trim() && !hasCt) {
    headers.push(['Content-Type', 'application/json']);
  }
  if (d.body_mode === 'form' && d.body.trim() && !hasCt) {
    headers.push(['Content-Type', 'application/x-www-form-urlencoded']);
  }

  // Auth → header / query (api_key in query handled inline below).
  // Keychain-backed and literal secret members render as *** unless templated.
  const sv = (v: unknown): string => {
    if (typeof v !== 'string') return '***';
    return v.includes('{{') ? v : '***';
  };
  const a = d.auth;
  if (a.type === 'bearer' && a.token) headers.push(['Authorization', `Bearer ${sv(a.token)}`]);
  else if (a.type === 'basic') headers.push(['Authorization', `Basic <base64(${a.username}:${sv(a.password)})>`]);
  else if (a.type === 'api_key' && a.key) {
    if (a.in === 'header') headers.push([a.key, sv(a.value)]);
    else url += (url.includes('?') ? '&' : '?') + `${encodeURIComponent(a.key)}=${encodeURIComponent(sv(a.value))}`;
  } else if (a.type === 'oauth2' && a.access_token) {
    headers.push(['Authorization', `${a.token_type || 'Bearer'} ${sv(a.access_token)}`]);
  } else if (a.type === 'jwt') headers.push(signedTokenHeader(a));

  let body: string | null = null;
  let multipart: MultipartRow[] | null = null;
  if (d.body_mode !== 'none' && d.body.trim()) {
    if (d.body_mode === 'graphql') {
      let variables: unknown = {};
      if (d.graphql_variables?.trim()) {
        variables = safeJsonParse<unknown>(d.graphql_variables, {});
      }
      body = JSON.stringify({ query: d.body, variables });
    } else if (d.body_mode === 'multipart') {
      try {
        const parsed = safeJsonParseArray<MultipartRow>(d.body, []);
        if (Array.isArray(parsed)) {
          multipart = parsed.filter((r) => r.key?.trim());
        } else {
          body = d.body;
        }
      } catch {
        body = d.body;
      }
    } else {
      body = d.body;
    }
  }
  const verifySsl = d.settings?.verify_ssl !== false;
  const followRedirects = d.settings?.follow_redirects === true;
  const timeoutSec =
    d.settings?.timeout_ms != null && d.settings.timeout_ms > 0
      ? Math.max(1, Math.round(d.settings.timeout_ms / 1000))
      : null;
  return { method: d.method.toUpperCase(), url, headers, body, multipart, verifySsl, followRedirects, timeoutSec };
}

export function generateCode(d: ApiDraft, lang: CodeLang): string {
  const e = effective(d);
  switch (lang) {
    case 'curl': return genCurl(e);
    case 'javascript': return genFetch(e, false);
    case 'typescript': return genFetch(e, true);
    case 'python': return genPython(e);
    case 'go': return genGo(e);
  }
}

function sh(s: string): string {
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

function genCurl(e: Effective): string {
  const flags: string[] = [];
  if (!e.verifySsl) flags.push('-k');
  if (e.followRedirects) flags.push('-L');
  if (e.timeoutSec != null) flags.push(`--max-time ${e.timeoutSec}`);
  const flagStr = flags.length ? `${flags.join(' ')} ` : '';
  const parts = [`curl ${flagStr}-X ${e.method} ${sh(e.url)}`];
  for (const [k, v] of e.headers) parts.push(`  -H ${sh(`${k}: ${v}`)}`);
  if (e.multipart) {
    for (const r of e.multipart) {
      parts.push(`  -F ${sh(r.type === 'file' ? `${r.key}=@${r.filename || 'file'}` : `${r.key}=${r.value}`)}`);
    }
  } else if (e.body) {
    parts.push(`  --data ${sh(e.body)}`);
  }
  return parts.join(' \\\n');
}

function genFetch(e: Effective, ts: boolean): string {
  const lines: string[] = [];
  if (e.multipart) {
    lines.push('const form = new FormData();');
    for (const r of e.multipart) {
      if (r.type === 'file') lines.push(`// form.append(${JSON.stringify(r.key)}, fileBlob, ${JSON.stringify(r.filename || 'file')});`);
      else lines.push(`form.append(${JSON.stringify(r.key)}, ${JSON.stringify(r.value)});`);
    }
  }
  const headerObj = e.headers.length
    ? `{\n${e.headers.map(([k, v]) => `    ${JSON.stringify(k)}: ${JSON.stringify(v)},`).join('\n')}\n  }`
    : '{}';
  const init = [`  method: ${JSON.stringify(e.method)},`, `  headers: ${headerObj},`];
  if (e.multipart) init.push('  body: form,');
  else if (e.body) init.push(`  body: ${JSON.stringify(e.body)},`);
  const typed = ts ? ': Response' : '';
  lines.push(`const res${typed} = await fetch(${JSON.stringify(e.url)}, {\n${init.join('\n')}\n});`);
  lines.push('const data = await res.json();');
  lines.push('console.log(data);');
  return lines.join('\n');
}

function genPython(e: Effective): string {
  const headers = `{\n${e.headers.map(([k, v]) => `    ${JSON.stringify(k)}: ${JSON.stringify(v)},`).join('\n')}\n}`;
  const lines = ['import requests', ''];
  lines.push(`url = ${JSON.stringify(e.url)}`);
  lines.push(`headers = ${e.headers.length ? headers : '{}'}`);
  const args = ['url', 'headers=headers'];
  if (e.multipart) {
    const dataFields = e.multipart.filter((r) => r.type !== 'file');
    const fileFields = e.multipart.filter((r) => r.type === 'file');
    if (dataFields.length) {
      lines.push(`data = {${dataFields.map((r) => `${JSON.stringify(r.key)}: ${JSON.stringify(r.value)}`).join(', ')}}`);
      args.push('data=data');
    }
    if (fileFields.length) {
      lines.push(`files = {${fileFields.map((r) => `${JSON.stringify(r.key)}: open(${JSON.stringify(r.filename || 'file')}, "rb")`).join(', ')}}`);
      args.push('files=files');
    }
  } else if (e.body) {
    lines.push(`payload = ${JSON.stringify(e.body)}`);
    args.push('data=payload');
  }
  if (!e.verifySsl) args.push('verify=False');
  if (e.timeoutSec != null) args.push(`timeout=${e.timeoutSec}`);
  lines.push(`resp = requests.request(${JSON.stringify(e.method)}, ${args.join(', ')})`);
  lines.push('print(resp.status_code)');
  lines.push('print(resp.text)');
  return lines.join('\n');
}

function genGo(e: Effective): string {
  const lines = [
    'package main',
    '',
    'import (',
    '\t"fmt"',
    '\t"io"',
    e.body ? '\t"strings"' : '',
    '\t"net/http"',
    ')',
    '',
    'func main() {',
  ].filter(Boolean);
  const bodyArg = e.body ? `strings.NewReader(${JSON.stringify(e.body)})` : 'nil';
  lines.push(`\treq, _ := http.NewRequest(${JSON.stringify(e.method)}, ${JSON.stringify(e.url)}, ${bodyArg})`);
  for (const [k, v] of e.headers) lines.push(`\treq.Header.Set(${JSON.stringify(k)}, ${JSON.stringify(v)})`);
  lines.push('\tresp, err := http.DefaultClient.Do(req)');
  lines.push('\tif err != nil { panic(err) }');
  lines.push('\tdefer resp.Body.Close()');
  lines.push('\tbody, _ := io.ReadAll(resp.Body)');
  lines.push('\tfmt.Println(resp.Status)');
  lines.push('\tfmt.Println(string(body))');
  lines.push('}');
  return lines.join('\n');
}
