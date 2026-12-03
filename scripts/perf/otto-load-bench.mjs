#!/usr/bin/env node
// Otto end-to-end load & latency benchmark (isolated throwaway daemon).
// Never touches port 7700 or ~/Library/Application Support/Otto.
//
// Usage:
//   node scripts/perf/otto-load-bench.mjs \
//     --ottod target/dist/ottod \
//     --repo /Users/itziklavon/claude_ade \
//     --out /tmp/bench-0.7.3.json
//   node scripts/perf/otto-load-bench.mjs \
//     --ottod target/dist/ottod \
//     --repo /Users/itziklavon/claude_ade \
//     --out /tmp/bench-0.7.4.json \
//     --compare /tmp/bench-0.7.3.json

import { spawn, execFileSync } from 'node:child_process';
import {
  mkdtempSync,
  mkdirSync,
  writeFileSync,
  readFileSync,
  existsSync,
  rmSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

function parseArgs(argv) {
  const out = {
    ottod: 'target/dist/ottod',
    repo: process.cwd(),
    port: String(7895 + Math.floor(Math.random() * 80)),
    outPath: null,
    comparePath: null,
    skipLsp: false,
  };
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--ottod') out.ottod = argv[++i];
    else if (a === '--repo') out.repo = argv[++i];
    else if (a === '--port') out.port = argv[++i];
    else if (a === '--out') out.outPath = argv[++i];
    else if (a === '--compare') out.comparePath = argv[++i];
    else if (a === '--skip-lsp') out.skipLsp = true;
  }
  return out;
}

const args = parseArgs(process.argv);
if (args.port === '7700') {
  console.error('Refusing to use live daemon port 7700');
  process.exit(2);
}
const binPath = resolve(args.ottod);
const repoPath = resolve(args.repo);
if (!existsSync(binPath)) {
  console.error(`ottod binary not found: ${binPath}`);
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const pct = (arr, p) => {
  if (!arr.length) return 0;
  const s = [...arr].sort((a, b) => a - b);
  const idx = Math.min(s.length - 1, Math.max(0, Math.ceil((p / 100) * s.length) - 1));
  return Number(s[idx].toFixed(2));
};
const stats = (samples) => ({
  n: samples.length,
  min: Number(Math.min(...samples).toFixed(2)),
  p50: pct(samples, 50),
  p95: pct(samples, 95),
  p99: pct(samples, 99),
  max: Number(Math.max(...samples).toFixed(2)),
});

function rssMb(pid) {
  try {
    const kb = Number(execFileSync('ps', ['-o', 'rss=', '-p', String(pid)]).toString().trim());
    return Number((kb / 1024).toFixed(1));
  } catch {
    return 0;
  }
}

function threadCount(pid) {
  try {
    return execFileSync('ps', ['-M', '-p', String(pid)]).toString().trim().split('\n').length - 1;
  } catch {
    return 0;
  }
}

// Create a realistic synthetic Go module with parameter-name inlay hints (`timeoutInSeconds:`).
function createGoFixture(baseDir) {
  const dir = join(baseDir, 'go-fixture');
  mkdirSync(join(dir, 'proxy'), { recursive: true });
  mkdirSync(join(dir, 'service'), { recursive: true });
  writeFileSync(join(dir, 'go.mod'), 'module example.com/bench\n\ngo 1.22\n');
  writeFileSync(
    join(dir, 'proxy', 'client.go'),
    `package proxy

import (
	"context"
	"fmt"
)

type Response struct {
	Body   string
	Status int
}

// RouteViaProxyWithRetry forwards a request with an explicit timeout in seconds.
func RouteViaProxyWithRetry(ctx context.Context, timeoutInSeconds int, maxRetries int, endpoint string) (*Response, error) {
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	return &Response{Body: fmt.Sprintf("%s:%d:%d", endpoint, timeoutInSeconds, maxRetries), Status: 200}, nil
}
`,
  );
  // Generate a 350-line service file with many calls so inlays + semanticTokens do real work.
  const lines = [
    'package service',
    '',
    'import (',
    '\t"context"',
    '\t"example.com/bench/proxy"',
    ')',
    '',
    'const defaultTimeout = 30',
    '',
  ];
  for (let i = 0; i < 40; i++) {
    lines.push(
      `func CallEndpoint${i}(ctx context.Context, path string) (*proxy.Response, error) {`,
      `\treturn proxy.RouteViaProxyWithRetry(ctx, defaultTimeout, ${i % 4 + 1}, path)`,
      '}',
      '',
    );
  }
  const mainGo = join(dir, 'service', 'handler.go');
  writeFileSync(mainGo, lines.join('\n'));
  return { dir, mainGo };
}

// Create a synthetic Vault directory with 80 interlinked markdown notes.
function createVaultFixture(baseDir) {
  const dir = join(baseDir, 'vault-fixture');
  mkdirSync(join(dir, 'services'), { recursive: true });
  mkdirSync(join(dir, 'guides'), { recursive: true });
  for (let i = 0; i < 80; i++) {
    const folder = i % 2 === 0 ? 'services' : 'guides';
    const next = (i + 1) % 80;
    const prev = (i + 79) % 80;
    const body = `---
title: Note ${i}
tags: [perf, group-${i % 8}, bench]
---

# Note ${i}

Links to [[note-${next}]] and [[note-${prev}]].
Service latency benchmark payload ${'alpha beta gamma '.repeat(40)}
`;
    writeFileSync(join(dir, folder, `note-${i}.md`), body);
  }
  return dir;
}

const dataDir = mkdtempSync(join(tmpdir(), 'otto-load-bench-'));
const fixtureDir = mkdtempSync(join(tmpdir(), 'otto-bench-fixtures-'));
const API = `http://127.0.0.1:${args.port}/api/v1`;
const WS_BASE = `ws://127.0.0.1:${args.port}`;

let child = null;
let peakRss = 0;
function sampleRss() {
  if (child?.pid) {
    const cur = rssMb(child.pid);
    if (cur > peakRss) peakRss = cur;
    return cur;
  }
  return 0;
}

async function api(token, method, path, body = undefined) {
  const t0 = performance.now();
  const res = await fetch(`${API}${path}`, {
    method,
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(30_000),
  });
  const text = await res.text();
  const ms = performance.now() - t0;
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  return { ok: res.ok, status: res.status, ms, json, bytes: text.length };
}

async function bench(name, runs, fn) {
  const samples = [];
  let bytes = 0;
  let okCount = 0;
  for (let i = 0; i < runs; i++) {
    const r = await fn(i);
    if (r.ok) okCount++;
    samples.push(r.ms);
    bytes = r.bytes ?? bytes;
  }
  sampleRss();
  return { name, ok: `${okCount}/${runs}`, bytes, ...stats(samples) };
}

// Direct LSP WebSocket benchmark (initialize -> didOpen -> inlayHint -> semanticTokens).
async function benchGoplsLsp(token, goDir, goFile) {
  const url = `${WS_BASE}/ws/lsp?lang=go&root=${encodeURIComponent(goDir)}&file=${encodeURIComponent(goFile)}`;
  const tConnect0 = performance.now();
  const ws = new WebSocket(url, ['otto-bearer', token]);

  await new Promise((resolveOpen, rejectOpen) => {
    const timer = setTimeout(() => rejectOpen(new Error('WS connect timeout')), 15_000);
    ws.addEventListener('open', () => {
      clearTimeout(timer);
      resolveOpen();
    });
    ws.addEventListener('error', (e) => {
      clearTimeout(timer);
      rejectOpen(new Error(`WS error: ${e.message ?? 'failed'}`));
    });
  });
  const wsOpenMs = performance.now() - tConnect0;

  let nextId = 1;
  const pending = new Map();
  ws.addEventListener('message', (ev) => {
    try {
      const msg = JSON.parse(String(ev.data));
      if (msg.id !== undefined && pending.has(msg.id)) {
        const entry = pending.get(msg.id);
        pending.delete(msg.id);
        entry.resolve(msg);
      }
    } catch {
      /* ignore */
    }
  });

  const rpc = (method, params, timeoutMs = 20_000) => {
    const id = nextId++;
    const t0 = performance.now();
    return new Promise((res, rej) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        rej(new Error(`LSP ${method} timeout`));
      }, timeoutMs);
      pending.set(id, {
        resolve: (msg) => {
          clearTimeout(timer);
          res({ msg, ms: performance.now() - t0 });
        },
      });
      ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
    });
  };
  const notify = (method, params) => {
    ws.send(JSON.stringify({ jsonrpc: '2.0', method, params }));
  };

  const rootUri = `file://${goDir}`;
  const fileUri = `file://${goFile}`;
  const text = readFileSync(goFile, 'utf8');
  const lineCount = text.split('\n').length;

  const initRes = await rpc('initialize', {
    processId: null,
    rootUri,
    capabilities: {
      textDocument: {
        inlayHint: { dynamicRegistration: false },
        semanticTokens: {
          requests: { range: true, full: { delta: true } },
          tokenTypes: ['namespace', 'type', 'class', 'enum', 'interface', 'struct', 'typeParameter', 'parameter', 'variable', 'property', 'function', 'method', 'keyword', 'comment', 'string', 'number', 'operator'],
          tokenModifiers: ['declaration', 'definition', 'readonly', 'static', 'deprecated'],
          formats: ['relative'],
        },
      },
    },
    workspaceFolders: [{ uri: rootUri, name: 'bench' }],
  });
  notify('initialized', {});

  const tDidOpen = performance.now();
  notify('textDocument/didOpen', {
    textDocument: { uri: fileUri, languageId: 'go', version: 1, text },
  });

  // Cold inlayHint (viewport lines 0..40) — retry quickly if gopls is still loading workspace
  let coldInlayMs = 0;
  let coldHintsCount = 0;
  let sawTimeoutInSeconds = false;
  for (let attempt = 0; attempt < 25; attempt++) {
    const r = await rpc('textDocument/inlayHint', {
      textDocument: { uri: fileUri },
      range: { start: { line: 0, character: 0 }, end: { line: Math.min(40, lineCount - 1), character: 0 } },
    });
    const hints = Array.isArray(r.msg.result) ? r.msg.result : [];
    if (hints.length > 0) {
      coldInlayMs = performance.now() - tDidOpen;
      coldHintsCount = hints.length;
      sawTimeoutInSeconds = hints.some((h) => JSON.stringify(h.label).includes('timeoutInSeconds'));
      break;
    }
    await sleep(40);
  }

  // Warm viewport inlayHint x15
  const warmInlaySamples = [];
  for (let i = 0; i < 15; i++) {
    const r = await rpc('textDocument/inlayHint', {
      textDocument: { uri: fileUri },
      range: { start: { line: 0, character: 0 }, end: { line: Math.min(40, lineCount - 1), character: 0 } },
    });
    warmInlaySamples.push(r.ms);
  }

  // Semantic tokens full vs range
  const semFull = await rpc('textDocument/semanticTokens/full', { textDocument: { uri: fileUri } });
  const semRange = await rpc('textDocument/semanticTokens/range', {
    textDocument: { uri: fileUri },
    range: { start: { line: 0, character: 0 }, end: { line: Math.min(40, lineCount - 1), character: 0 } },
  });

  ws.close();
  sampleRss();
  return {
    ws_open_ms: Number(wsOpenMs.toFixed(2)),
    initialize_ms: Number(initRes.ms.toFixed(2)),
    cold_inlay_ms: Number(coldInlayMs.toFixed(2)),
    cold_hints_count: coldHintsCount,
    saw_timeoutInSeconds: sawTimeoutInSeconds,
    warm_inlay: stats(warmInlaySamples),
    semantic_tokens_full_ms: Number(semFull.ms.toFixed(2)),
    semantic_tokens_full_len: semFull.msg.result?.data?.length ?? 0,
    semantic_tokens_range_ms: Number(semRange.ms.toFixed(2)),
    semantic_tokens_range_len: semRange.msg.result?.data?.length ?? 0,
  };
}

async function main() {
  const goFix = createGoFixture(fixtureDir);
  const vaultDir = createVaultFixture(fixtureDir);

  const env = {
    ...process.env,
    OTTO_DATA_DIR: dataDir,
    OTTO_PORT: args.port,
    OTTO_SELF_IMPROVE: '0',
    OTTO_CLI_UPDATE: '0',
    OTTO_E2E: '1',
    CLAUDE_BIN: '/nonexistent/otto-bench-no-claude',
    OTTO_PLUGINS_HOME: join(dataDir, 'plugins-home'),
    OTTO_SECRETS: 'file',
    OTTO_SECRETS_ALLOW_PLAINTEXT: '1',
    RUST_LOG: 'error',
  };

  const tBoot0 = performance.now();
  child = spawn(binPath, [], { env, stdio: ['ignore', 'ignore', 'pipe'] });
  let stderrTail = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (d) => {
    stderrTail = (stderrTail + d).slice(-4000);
  });

  // Wait for /health
  let bootMs = 0;
  for (let i = 0; i < 600; i++) {
    if (child.exitCode !== null) throw new Error(`ottod exited early (${child.exitCode}): ${stderrTail}`);
    try {
      const r = await fetch(`${API}/health`, { signal: AbortSignal.timeout(1000) });
      if (r.ok) {
        bootMs = Number((performance.now() - tBoot0).toFixed(2));
        break;
      }
    } catch {
      /* waiting */
    }
    await sleep(20);
  }
  if (!bootMs) throw new Error('ottod health timeout');
  const rssAfterBoot = sampleRss();

  // Onboard root
  const onb = await api(null, 'POST', '/onboarding/root', {
    password: 'bench-password-123!',
    display_name: 'Bench Root',
  });
  if (!onb.ok) throw new Error(`onboarding failed: ${onb.status} ${JSON.stringify(onb.json)}`);
  const token = onb.json.token;

  // Create workspace
  const wsRes = await api(token, 'POST', '/workspaces', {
    name: 'Bench Workspace',
    root_path: repoPath,
  });
  if (!wsRes.ok) throw new Error(`create workspace failed: ${wsRes.status} ${JSON.stringify(wsRes.json)}`);
  const wsId = wsRes.json.id;

  // Register Git repo
  const repoRes = await api(token, 'POST', `/workspaces/${wsId}/repos`, {
    path: repoPath,
    name: 'claude_ade',
  });
  const repoId = repoRes.ok ? repoRes.json.id : null;

  // Register Vault
  const vaultRes = await api(token, 'POST', `/workspaces/${wsId}/vault/vaults`, {
    name: 'Bench Vault',
    root_path: vaultDir,
  });
  const vaultId = vaultRes.ok ? vaultRes.json.id : null;

  const targetLocal = { kind: 'local', root: repoPath };
  const qTarget = `kind=local&root=${encodeURIComponent(repoPath)}`;

  const metrics = {};

  // --- IDE benchmarks ---
  metrics.ide_tree_cold = await bench('ide_tree_cold', 1, () =>
    api(token, 'GET', `/ide/fs/tree?${qTarget}&path=`),
  );
  metrics.ide_tree_subdirs_cold = await bench('ide_tree_subdirs_cold', 1, () =>
    api(
      token,
      'GET',
      `/ide/fs/tree?${qTarget}&path=&paths=${encodeURIComponent(JSON.stringify(['crates', 'ui', 'ui/src', 'ui/src/modules']))}`,
    ),
  );
  metrics.ide_tree_warm = await bench('ide_tree_warm', 10, () =>
    api(token, 'GET', `/ide/fs/tree?${qTarget}&path=crates`),
  );

  const sampleFile = 'crates/otto-ide/src/http.rs';
  metrics.ide_file_bare_cold = await bench('ide_file_bare_cold', 1, () =>
    api(token, 'GET', `/ide/fs/file?${qTarget}&path=${encodeURIComponent(sampleFile)}`),
  );
  metrics.ide_file_with_meta_cold = await bench('ide_file_with_meta_cold', 1, () =>
    api(
      token,
      'GET',
      `/ide/fs/file?${qTarget}&path=${encodeURIComponent('crates/otto-ide/src/lsp_host/pool.rs')}&include=gutter,symbols`,
    ),
  );
  metrics.ide_file_with_meta_warm = await bench('ide_file_with_meta_warm', 10, () =>
    api(token, 'GET', `/ide/fs/file?${qTarget}&path=${encodeURIComponent(sampleFile)}&include=gutter,symbols`),
  );

  const gitBaseFiles = [
    'Cargo.toml',
    'README.md',
    'crates/otto-ide/src/http.rs',
    'crates/otto-ide/src/lsp_host/pool.rs',
    'crates/otto-git/src/http.rs',
    'crates/otto-vault/src/engine.rs',
    'ui/src/App.svelte',
    'ui/src/lib/components/CodeEditor.svelte',
  ];
  metrics.ide_git_base_cold = await bench('ide_git_base_cold', gitBaseFiles.length, (i) =>
    api(token, 'GET', `/ide/fs/git-base?${qTarget}&path=${encodeURIComponent(gitBaseFiles[i])}`),
  );

  metrics.ide_search_files_cold = await bench('ide_search_files_cold', 1, () =>
    api(token, 'POST', '/ide/search', {
      target: targetLocal,
      mode: 'files',
      query: 'CodeEditor',
      limit: 50,
    }),
  );
  metrics.ide_search_files_warm = await bench('ide_search_files_warm', 10, () =>
    api(token, 'POST', '/ide/search', {
      target: targetLocal,
      mode: 'files',
      query: 'lsp_host',
      limit: 50,
    }),
  );
  metrics.ide_search_content = await bench('ide_search_content', 5, () =>
    api(token, 'POST', '/ide/search', {
      target: targetLocal,
      mode: 'text',
      query: 'POST_DOC_IDLE_GRACE',
      limit: 50,
    }),
  );

  // --- LSP gopls benchmark (including timeoutInSeconds: inlay hints!) ---
  let lsp = null;
  if (!args.skipLsp) {
    try {
      lsp = await benchGoplsLsp(token, goFix.dir, goFix.mainGo);
    } catch (e) {
      lsp = { error: String(e.message ?? e) };
    }
  }

  // --- Git benchmarks ---
  if (repoId) {
    metrics.git_overview_cold = await bench('git_overview_cold', 1, () =>
      api(token, 'GET', `/repos/${repoId}/overview`),
    );
    metrics.git_overview_warm = await bench('git_overview_warm', 5, () =>
      api(token, 'GET', `/repos/${repoId}/overview`),
    );
    metrics.git_status = await bench('git_status', 5, () =>
      api(token, 'GET', `/repos/${repoId}/status`),
    );
    metrics.git_history_p1 = await bench('git_history_p1', 5, () =>
      api(token, 'GET', `/repos/${repoId}/log?limit=100`),
    );
    metrics.git_history_deep = await bench('git_history_deep', 3, () =>
      api(token, 'GET', `/repos/${repoId}/log?limit=100&skip=500`),
    );
    metrics.git_worktrees = await bench('git_worktrees', 5, () =>
      api(token, 'GET', `/repos/${repoId}/worktrees`),
    );
  }

  // --- Vault benchmarks ---
  if (vaultId) {
    metrics.vault_dir_cold = await bench('vault_dir_cold', 1, () =>
      api(token, 'GET', `/workspaces/${wsId}/vault/vaults/${vaultId}/dir`),
    );
    metrics.vault_dir_warm = await bench('vault_dir_warm', 10, () =>
      api(token, 'GET', `/workspaces/${wsId}/vault/vaults/${vaultId}/dir`),
    );
    metrics.vault_graph = await bench('vault_graph', 5, () =>
      api(token, 'GET', `/workspaces/${wsId}/vault/vaults/${vaultId}/graph`),
    );
    metrics.vault_search = await bench('vault_search', 10, () =>
      api(token, 'POST', `/workspaces/${wsId}/vault/vaults/${vaultId}/search`, { query: 'alpha', limit: 50 }),
    );
  }

  // --- Connections / Workflows / Runtime Threads / API Client / Rest of Otto ---
  metrics.connections_list = await bench('connections_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/connections`),
  );
  metrics.workflows_list = await bench('workflows_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/workflows`),
  );
  metrics.workflow_runs_list = await bench('workflow_runs_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/workflow-runs`),
  );
  metrics.runtime_sessions_list = await bench('runtime_sessions_list', 10, () =>
    api(token, 'GET', `/runtime-sessions`),
  );
  metrics.sessions_list = await bench('sessions_list', 10, () =>
    api(token, 'GET', `/sessions`),
  );
  metrics.api_collections_list = await bench('api_collections_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/api-client/collections`),
  );
  metrics.api_environments_list = await bench('api_environments_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/api-client/environments`),
  );
  metrics.api_history_list = await bench('api_history_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/api-client/history`),
  );
  metrics.fs_resolve_batch = await bench('fs_resolve_batch', 10, () =>
    api(token, 'POST', '/fs/resolve', {
      cwd: repoPath,
      candidates: [
        'Cargo.toml',
        'README.md',
        'crates/otto-server/src/lib.rs',
        'ui/src/App.svelte',
        'Icon.svelte/VirtualList/Modal',
        'PRAGMA/WAL/statement-cache',
        'a/crates/otto-git/src/local.rs',
        'nonexistent/file.rs',
      ],
    }),
  );
  metrics.workspace_search = await bench('workspace_search', 5, () =>
    api(token, 'GET', `/workspaces/${wsId}/search?q=alpha`),
  );
  metrics.product_stories_list = await bench('product_stories_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/product/stories`),
  );
  metrics.design_projects_list = await bench('design_projects_list', 10, () =>
    api(token, 'GET', `/design/projects`),
  );
  metrics.scheduled_tasks_list = await bench('scheduled_tasks_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/scheduled-tasks`),
  );
  metrics.personal_agents_list = await bench('personal_agents_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/personal-agents`),
  );
  metrics.brokers_clusters_list = await bench('brokers_clusters_list', 10, () =>
    api(token, 'GET', `/workspaces/${wsId}/brokers/clusters`),
  );
  metrics.k8s_clusters_list = await bench('k8s_clusters_list', 10, () =>
    api(token, 'GET', `/k8s/clusters`),
  );
  metrics.aws_accounts_list = await bench('aws_accounts_list', 10, () =>
    api(token, 'GET', `/aws/accounts`),
  );
  metrics.skills_bundled_list = await bench('skills_bundled_list', 10, () =>
    api(token, 'GET', `/library/bundled`),
  );
  metrics.security_posture = await bench('security_posture', 5, () =>
    api(token, 'GET', `/security-posture`),
  );
  metrics.capabilities = await bench('capabilities', 5, () =>
    api(token, 'GET', `/capabilities`),
  );

  // --- Concurrent mixed burst (32 parallel requests across all domains) ---
  const tBurst0 = performance.now();
  const burstTasks = [];
  for (let i = 0; i < 4; i++) {
    burstTasks.push(api(token, 'GET', `/ide/fs/file?${qTarget}&path=${encodeURIComponent(sampleFile)}`));
    burstTasks.push(api(token, 'POST', '/ide/search', { target: targetLocal, mode: 'files', query: 'Ide', limit: 30 }));
    if (repoId) burstTasks.push(api(token, 'GET', `/repos/${repoId}/log?limit=50`));
    if (vaultId) burstTasks.push(api(token, 'GET', `/workspaces/${wsId}/vault/vaults/${vaultId}/graph`));
    burstTasks.push(api(token, 'GET', `/workspaces/${wsId}/api-client/collections`));
    burstTasks.push(api(token, 'GET', `/workspaces/${wsId}/connections`));
    burstTasks.push(api(token, 'GET', `/workspaces/${wsId}/workflows`));
    burstTasks.push(api(token, 'GET', `/runtime-sessions`));
  }
  const burstRes = await Promise.all(burstTasks);
  const burstWallMs = Number((performance.now() - tBurst0).toFixed(2));
  metrics.concurrent_burst_32 = {
    name: 'concurrent_burst_32',
    ok: `${burstRes.filter((r) => r.ok).length}/${burstRes.length}`,
    wall_ms: burstWallMs,
    ...stats(burstRes.map((r) => r.ms)),
  };

  const rssEnd = sampleRss();
  const threadsEnd = child?.pid ? threadCount(child.pid) : 0;

  const report = {
    timestamp: new Date().toISOString(),
    ottod: binPath,
    repo: repoPath,
    boot_ms: bootMs,
    rss_after_boot_mb: rssAfterBoot,
    rss_peak_mb: peakRss,
    rss_end_mb: rssEnd,
    threads_end: threadsEnd,
    lsp,
    metrics,
  };

  if (args.outPath) {
    writeFileSync(args.outPath, JSON.stringify(report, null, 2));
  }

  // Print concise table
  console.log(`\n=== Otto Load Benchmark (${binPath}) ===`);
  console.log(
    `boot=${bootMs}ms | rss_boot=${rssAfterBoot}MB | rss_peak=${peakRss}MB | rss_end=${rssEnd}MB | threads=${threadsEnd}`,
  );
  if (lsp) {
    console.log('LSP (gopls):', JSON.stringify(lsp));
  }
  console.log('\nMetric                      | OK    |   p50 ms |   p95 ms |   max ms');
  console.log('----------------------------+-------+----------+----------+---------');
  for (const [k, v] of Object.entries(metrics)) {
    console.log(
      `${k.padEnd(27)} | ${String(v.ok).padEnd(5)} | ${String(v.p50).padStart(8)} | ${String(v.p95).padStart(8)} | ${String(v.max).padStart(8)}`,
    );
  }

  if (args.comparePath && existsSync(args.comparePath)) {
    const base = JSON.parse(readFileSync(args.comparePath, 'utf8'));
    console.log(`\n=== BEFORE (${args.comparePath}) vs AFTER ===`);
    console.log('Metric                      |  BEFORE p50 |   AFTER p50 | Speedup');
    console.log('----------------------------+-------------+-------------+--------');
    const row = (label, a, b) => {
      if (typeof a !== 'number' || typeof b !== 'number' || b <= 0) return;
      const ratio = a / b;
      console.log(
        `${label.padEnd(27)} | ${a.toFixed(2).padStart(11)} | ${b.toFixed(2).padStart(11)} | ${ratio.toFixed(2)}x`,
      );
    };
    row('boot_ms', base.boot_ms, report.boot_ms);
    row('rss_peak_mb', base.rss_peak_mb, report.rss_peak_mb);
    if (base.lsp && report.lsp && !base.lsp.error && !report.lsp.error) {
      row('lsp.ws_open_ms', base.lsp.ws_open_ms, report.lsp.ws_open_ms);
      row('lsp.initialize_ms', base.lsp.initialize_ms, report.lsp.initialize_ms);
      row('lsp.cold_inlay_ms', base.lsp.cold_inlay_ms, report.lsp.cold_inlay_ms);
      row('lsp.warm_inlay.p50', base.lsp.warm_inlay?.p50, report.lsp.warm_inlay?.p50);
      row('lsp.semantic_full_ms', base.lsp.semantic_tokens_full_ms, report.lsp.semantic_tokens_full_ms);
      row('lsp.semantic_range_ms', base.lsp.semantic_tokens_range_ms, report.lsp.semantic_tokens_range_ms);
    }
    for (const k of Object.keys(metrics)) {
      if (base.metrics?.[k]) row(k, base.metrics[k].p50, metrics[k].p50);
    }
  }
}

try {
  await main();
} finally {
  if (child) {
    child.kill('SIGTERM');
    for (let i = 0; i < 40 && child.exitCode === null; i++) await sleep(50);
    if (child.exitCode === null) child.kill('SIGKILL');
  }
  try {
    rmSync(dataDir, { recursive: true, force: true });
    rmSync(fixtureDir, { recursive: true, force: true });
  } catch {
    /* ignore */
  }
}
