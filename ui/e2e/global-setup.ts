import { request, type FullConfig } from '@playwright/test';
import { execFileSync, execSync, spawn } from 'node:child_process';
import { orphanHolders } from './holders.ts';
import { checkFixturePort } from './fixture-port.ts';
import { fixtureAgentEnv, fixtureDataParent, fixtureHomeFor } from './fixture-agent-env.ts';
import { fileURLToPath } from 'node:url';
import { chmodSync, existsSync, mkdtempSync, mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir, homedir } from 'node:os';
import { dirname, join } from 'node:path';
import type { TelemetryConfig, TelemetryStatus } from '../src/lib/api/types';
import globalTeardown, { ownFixture } from './global-teardown.ts';
import { SIDEBAR_MODULES } from '../src/plugins/builtins.ts';

// Stand up an ISOLATED ottod for the whole E2E run:
//   - fresh temp data dir  -> fresh SQLite, no real sessions/DBs touched
//   - dedicated port 7799  -> never collides with the real daemon on 7700
// Then onboard a known root user and write a Playwright storageState that
// injects the resulting token (+ otto_base pointing at the test daemon) into
// localStorage for the Vite origin. global-teardown kills it and removes the dir.

const PORT = process.env.OTTO_E2E_PORT ?? '7799';
const API = `http://127.0.0.1:${PORT}/api/v1`;
const OTTOD =
  process.env.OTTO_E2E_BIN ??
  join(homedir(), 'Library', 'Application Support', 'Otto', 'bin', 'ottod');
const SLOT = process.env.OTTO_E2E_SLOT ?? '0';
const PW_PORT = process.env.OTTO_E2E_PW_PORT ?? '5173';
const UI_ORIGIN = process.env.OTTO_E2E_UI ?? `http://localhost:${PW_PORT}`;
const STATE_DIR = join(process.cwd(), 'e2e', `.auth-${SLOT}`);
const STATE_FILE = join(STATE_DIR, 'state.json');
const META_FILE = join(STATE_DIR, 'daemon.json');
const PASSWORD = 'otto-e2e-password';

// A route that only exists on a daemon built from this tree — used to detect a
// STALE installed binary (new UI against an old daemon → every new-feature spec
// fails with 404s that look like UI bugs). Axum's bare fallback answers a
// missing route with an EMPTY 404; the app's own not-found is a JSON problem.
const NEW_ROUTE_PROBE = '/sessions/e2e-probe/transcript';

export default async function globalSetup(_config: FullConfig): Promise<void> {
  // Parallel local runs can opt out of global cleanup; teardown still owns its fixture.
  if (process.env.OTTO_E2E_SWEEP_ORPHANS !== '0') sweepOrphanedClickhouse();
  if (!process.env.OTTO_E2E_BIN) {
    // eslint-disable-next-line no-console
    console.warn(
      `[e2e] WARNING: OTTO_E2E_BIN is unset — running the INSTALLED daemon (${OTTOD}). ` +
        'Specs for routes added in this tree will 404. Set OTTO_E2E_BIN=<repo>/target/debug/ottod.',
    );
  }
  if (!existsSync(OTTOD)) {
    throw new Error(`[e2e] ottod binary not found at ${OTTOD} (set OTTO_E2E_BIN or install Otto)`);
  }
  await checkFixturePort(PORT);
  // Holders an earlier run left behind (its teardown never ran): say so.
  const leftovers = orphanHolders(OTTOD);
  if (leftovers.length) {
    // eslint-disable-next-line no-console
    console.warn(`[e2e] WARNING: ${leftovers.length} orphaned runtime-holder process(es) from an earlier run (pids ${leftovers.map((p) => p.pid).join(', ')}). They run agent CLIs until killed.`);
  }
  const dataDir = mkdtempSync(join(fixtureDataParent(tmpdir()), 'otto-e2e-'));
  // Harmless stand-ins for the agent CLIs, first on the test daemon's PATH.
  // Sessions launch providers by bare name, so without these a spec that opens
  // (or reviews through) a claude/codex session would start the user's REAL
  // CLI — on their account, in their HOME. The stand-in prints one line and
  // echoes input, so a session still looks alive to the UI.
  const fakeBin = join(dataDir, 'fake-agent-bin');
  mkdirSync(fakeBin, { recursive: true });
  const fakeReviewDir = join(dataDir, 'fake-review');
  mkdirSync(fakeReviewDir, { recursive: true });
  // A structured-runtime codex thread (`codex … app-server`) gets the
  // daemon build's fake app-server instead (otto-agent-protocol's
  // `otto-fake-codex`, built next to ottod), so Threads specs can drive a
  // real runtime session: echo, `ask` (an approval) and `hang` (Stop).
  // A packaged daemon has no test binaries in its .app. Read them from a
  // separate build directory without modifying the bundle under test.
  const fixtures = process.env.OTTO_E2E_FAKE_DIR ?? dirname(OTTOD);
  const fakeCodex = join(fixtures, 'otto-fake-codex');
  // Likewise a structured-runtime Claude thread (`claude … --input-format
  // stream-json`) gets `otto-fake-claude`: echo, `bg <s>` (background work
  // and the agent's own follow-up turn), `agent <s>` (a background subagent),
  // `slow <s>` and `silent`.
  const fakeClaude = join(fixtures, 'otto-fake-claude');
  // The ACP agents with a stand-in here (`agy acp`, `grok …
  // agent stdio`, `opencode acp`, `muse acp`) get `otto-fake-agent`: echo,
  // `ask` (a permission request), `hang` (Stop), `plan`, and two slash
  // commands. It has no steer, like every ACP agent but Grok's interject.
  const fakeAcp = join(fixtures, 'otto-fake-agent');
  const fakePi = fileURLToPath(new URL('./fake-pi.mjs', import.meta.url));
  const inputFixture = fileURLToPath(new URL('./fake-provider-input.mjs', import.meta.url));
  const ACP = ['agy', 'grok', 'opencode', 'muse'];
  // Workflow steps run on the THREAD runner — the product's runner — with
  // the fakes below acting out each step's `OTTO_FAKE:` script (test-plan §1:
  // the e2e short-circuit stays on the PTY fallback only). Set explicitly, so
  // the specs never depend on the daemon's default for OTTO_E2E;
  // OTTO_WF_STEP_RUNNER=pty in this process runs the PTY-only specs instead.
  const stepRunner = process.env.OTTO_WF_STEP_RUNNER ?? 'threads';
  // Every fake also acts out the `OTTO_FAKE:` step scripts
  // (crates/otto-agent-protocol/src/fake_script.rs); the daemon inherits this
  // process's env, so `OTTO_FAKE_*` reach them. CI sets
  // OTTO_E2E_REQUIRE_FAKES=1: a missing fake fails here instead of every
  // runtime spec hanging on the `exec cat` stand-in.
  const missing = [fakeCodex, fakeClaude, fakeAcp, fakePi, inputFixture].filter((f) => !existsSync(f));
  if (process.env.OTTO_E2E_REQUIRE_FAKES === '1' && missing.length) {
    throw new Error(`[e2e] OTTO_E2E_REQUIRE_FAKES=1 but the fake agents are missing: ${missing.join(', ')} (build them with cargo build -p otto-agent-protocol --bins)`);
  }
  for (const cli of ['claude', 'codex', 'pi', ...ACP]) {
    const shim = join(fakeBin, cli);
    // Only the paired-input spec creates these throwaway checkouts. Its
    // receipt contains fixture matches, never the raw arguments or env.
    const pairRoot = join(fixtureHomeFor(dataDir), 'provider-input', cli);
    const pair = `if [ "$PWD" = '${pairRoot}' ]; then exec '${process.execPath}' '${inputFixture}' '${cli}' '${join(dataDir, 'context')}' "$@"; fi\n`;
    const runtime =
      cli === 'codex' && existsSync(fakeCodex)
        ? `for a in "$@"; do [ "$a" = app-server ] && exec '${fakeCodex}' "$@"; done\n`
        : cli === 'claude' && existsSync(fakeClaude)
          ? `for a in "$@"; do [ "$a" = stream-json ] && exec '${fakeClaude}' "$@"; done\n`
          : cli === 'pi'
            ? `for a in "$@"; do [ "$a" = rpc ] && exec '${process.execPath}' '${fakePi}' "$@"; done\n`
          : ACP.includes(cli) && existsSync(fakeAcp)
            ? `for a in "$@"; do case "$a" in acp|stdio) exec '${fakeAcp}' "$@";; esac; done\n`
            : '';
    writeFileSync(
      shim,
      `#!/bin/sh\n${pair}${runtime}echo "otto e2e: the real ${cli} CLI is disabled in tests"\nexec cat\n`,
    );
    chmodSync(shim, 0o755);
  }
  // eslint-disable-next-line no-console
  console.log(`[e2e] launching test daemon: ${OTTOD}\n[e2e]   OTTO_DATA_DIR=${dataDir} OTTO_PORT=${PORT}`);

  const launchAt = performance.now();
  // Outside dataDir so the IDE can use @~/ and create scratch sessions.
  const fixtureHome = fixtureHomeFor(dataDir);
  mkdirSync(fixtureHome, { mode: 0o700 });
  const child = spawn(OTTOD, [], {
    env: {
      ...fixtureAgentEnv(fixtureHome, fakeBin),
      OTTO_DATA_DIR: dataDir,
      OTTO_PORT: PORT,
      // Keep the throwaway daemon lean / non-networked.
      OTTO_SELF_IMPROVE: '0',
      OTTO_CLI_UPDATE: '0', // isolated tests never update the host's agent CLIs
      // Phone access: never read or change the host's real tailnet (a path
      // that is not a file reads as "Tailscale not installed").
      OTTO_TAILSCALE_CLI: join(dataDir, 'no-tailscale'),
      OTTO_CLOUDFLARED_CLI: join(dataDir, 'no-cloudflared'),
      // Route agent turns (Discovery Chat, Canvas assist) through the orchestrator's
      // deterministic offline E2E stub instead of spawning a real `claude` PTY, so
      // those feature flows are reproducible + network-free. The stub branches on an
      // `OTTO_TASK:` sentinel embedded in each feature's prompt. See
      // crates/otto-orchestrator/src/e2e_stub.rs.
      OTTO_E2E: '1',
      // Point the agent runner at a binary that does not exist so any agent /
      // planner invocation (e.g. the discovery-swarm planner) fails FAST and
      // falls back to its fixed task set instead of waiting on a real `claude`
      // CLI startup/retry budget. The throwaway daemon never runs agents
      // meaningfully, so this only makes that already-doomed path quick + and
      // deterministic; no other spec exercises agent execution.
      CLAUDE_BIN: '/nonexistent/otto-e2e-no-claude',
      OTTO_WF_STEP_RUNNER: stepRunner,
      // A workflow step without a script acts as the step persona: it reads
      // the context files its preamble names, writes its handoff and answers.
      OTTO_FAKE_DEFAULT: process.env.OTTO_FAKE_DEFAULT ?? 'step',
      // `remember` / `fail-attempts` state per run, never the shared $TMPDIR one.
      OTTO_FAKE_STATE_DIR: join(dataDir, 'fake-state'),
      // The review engine's prompts (scope, reviewer, summarizer) get the
      // review persona: each writes its result file — `<role>[-<lens>-<provider>].json`
      // from this dir, or an empty valid one. Without it a fake reviewer acts
      // as the step persona, exits without findings and every review is
      // incomplete (which fails a review step).
      OTTO_FAKE_REVIEW_DIR: fakeReviewDir,
      // Isolate runtime plugins: without this, a spec that installs a plugin
      // would write into the user's REAL ~/otto-plugins.
      OTTO_PLUGINS_HOME: join(dataDir, 'plugins-home'),
      // Never the real `~/Otto/Scratches` — and outside the data dir, which the
      // IDE treats as protected.
      OTTO_SCRATCHES_HOME: `${dataDir}-scratches`,
      // Agent context bundles and IDE build output (Go/Java/Rust debug
      // builds, jdtls -data) stay in the temp dir, not the real
      // ~/.otto/context and ~/Library/Caches/Otto.
      OTTO_CONTEXT_ROOT: join(dataDir, 'context'),
      OTTO_IDE_BUILD_CACHE_DIR: join(dataDir, 'ide-builds'),
    },
    stdio: ['ignore', 'inherit', 'inherit'],
    detached: false,
  });
  child.on('error', (e: Error) => {
    throw new Error(`[e2e] failed to spawn test daemon (${OTTOD}): ${e.message}`);
  });

  const ctx = await request.newContext();

  // Wait for health.
  const deadline = Date.now() + 90_000;
  let healthy = false;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) break;
    try {
      const r = await ctx.get(`${API}/health`, { timeout: 2_000 });
      if (r.ok()) {
        healthy = true;
        break;
      }
    } catch {
      /* not up yet */
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  if (!healthy || child.exitCode !== null || child.signalCode !== null) {
    await ctx.dispose();
    try {
      child.kill('SIGKILL');
    } catch {
      /* ignore */
    }
    throw new Error(`[e2e] test daemon never became healthy at ${API}/health`);
  }

  // Upper bound including the existing 500 ms polling interval, not a native
  // app launch time. Used only in the opt-in performance fixture.
  const timing = process.env.OTTO_E2E_PERF_DIR ? { firstHealthMs: performance.now() - launchAt } : {};
  // Onboard root (valid only while 0 users — always true on a fresh data dir).
  const onb = await ctx.post(`${API}/onboarding/root`, {
    data: { password: PASSWORD, display_name: 'E2E Root' },
  });
  if (!onb.ok()) {
    child.kill('SIGKILL');
    throw new Error(`[e2e] onboarding failed: ${onb.status()} ${await onb.text()}`);
  }
  const { token } = (await onb.json()) as { token: string };

  // Stale-daemon probe: a route from this tree must be ROUTED (any status but a
  // bare 404). 404 with a JSON problem body = routed, session just doesn't exist.
  const probe = await ctx.get(`${API}${NEW_ROUTE_PROBE}`, {
    headers: { Authorization: `Bearer ${token}` },
  });
  if (probe.status() === 404) {
    let routed = false;
    try {
      routed = typeof ((await probe.json()) as { code?: unknown }).code === 'string';
    } catch {
      routed = false;
    }
    if (!routed) {
      child.kill('SIGKILL');
      throw new Error(
        `[e2e] stale daemon: ${OTTOD} does not serve ${NEW_ROUTE_PROBE} (bare 404). ` +
          'Rebuild with `cargo build -p ottod` and set OTTO_E2E_BIN=<repo>/target/debug/ottod.',
      );
    }
  }

  // Persist storageState (token + base) for the UI origin, and daemon meta for
  // teardown.
  mkdirSync(STATE_DIR, { recursive: true });
  writeFileSync(
    STATE_FILE,
    JSON.stringify(
      {
        cookies: [],
        origins: [
          {
            origin: UI_ORIGIN,
            localStorage: [
              { name: 'otto_token', value: token },
              { name: 'otto_base', value: `http://127.0.0.1:${PORT}` },
              // Functional specs read terminal text from xterm's DOM rows
              // (`.xterm-rows`). Since 3027df89 terminals render on WebGL
              // wherever the engine has it — headless Chromium and WebKit
              // here included — and a WebGL terminal has no text DOM, so pin
              // the DOM renderer (Terminal.svelte's escape hatch). The perf
              // gates that must measure the real renderer clear it
              // (`useDefaultTerminalRenderer` in perf.ts).
              { name: 'otto.term.renderer', value: 'dom' },
              // Agents folds the app navigator to its icon rail while open
              // (foldNavWhileMounted). Specs written against the expanded
              // navigator keep it; the fold itself, and specs that need the
              // terminal's full width, set this to '1'.
              { name: 'otto_agents_fold_nav', value: '0' },
              // The sidebar lists only what was used lately (lib/sidebarMore.ts);
              // specs predate that and reach every module by its row, so the
              // throwaway profile has "used" all of them. The More-row spec
              // (desktop-sidebar-more / sidebar-more-mobile) clears this.
              { name: 'otto_sidebar_used', value: JSON.stringify(SIDEBAR_MODULES.map(({ id }) => id)) },
            ],
          },
        ],
      },
      null,
      2,
    ),
  );
  const telemetry = process.env.OTTO_E2E_TELEMETRY === '1';
  const identity = telemetry ? {
    command: execFileSync('ps', ['-p', String(child.pid), '-o', 'command='], { encoding: 'utf8' }).trim(),
    startedAt: execFileSync('ps', ['-p', String(child.pid), '-o', 'lstart='], { encoding: 'utf8' }).trim(),
  } : undefined;
  writeFileSync(META_FILE, JSON.stringify({ pid: child.pid, dataDir, port: PORT, ...timing, ...(telemetry ? { telemetry, ...identity } : {}) }));
  ownFixture(child.pid, dataDir, fixtureHome);
  if (telemetry) {
    try {
      const headers = { Authorization: `Bearer ${token}` };
      const original = await ctx.get(`${API}/telemetry/config`, { headers, timeout: 10_000 });
      if (!original.ok()) throw new Error(`[e2e] telemetry config unavailable: HTTP ${original.status()}`);
      const config = await original.json() as TelemetryConfig;
      await original.dispose();
      const enabled = await ctx.put(`${API}/telemetry/config`, { headers, data: { ...config, enabled: true }, timeout: 15_000 });
      if (!enabled.ok()) throw new Error(`[e2e] enabling telemetry failed: HTTP ${enabled.status()}`);
      await enabled.dispose();
      const collectorDeadline = Date.now() + 360_000;
      let ready = false;
      let lastError: string | null = null;
      while (Date.now() < collectorDeadline) {
        const response = await ctx.get(`${API}/telemetry/status`, { headers, timeout: 10_000 });
        if (!response.ok()) throw new Error(`[e2e] telemetry status failed: HTTP ${response.status()}`);
        const status = await response.json() as TelemetryStatus;
        await response.dispose();
        lastError = status.last_error;
        if (status.enabled && status.collector_ready) { ready = true; break; }
        await new Promise((resolve) => setTimeout(resolve, 500));
      }
      if (!ready) throw new Error(`[e2e] collector readiness timed out: ${lastError ?? 'no collector status error'}`);
      // eslint-disable-next-line no-console
      console.log('[e2e] application telemetry enabled; managed collector ready.');
    } catch (error) {
      // Metadata/state already exist: use the same exact-owned-process cleanup
      // as normal teardown if installation or readiness fails after opt-in.
      await ctx.dispose();
      await globalTeardown();
      throw error;
    }
  }
  await ctx.dispose();
  // eslint-disable-next-line no-console
  console.log(`[e2e] test daemon ready (pid ${child.pid}); root onboarded.`);
}

/** Self-heal: kill clickhouse servers leaked by INTERRUPTED past runs (teardown
 *  never fired — Ctrl+C, crash). A leaked server's config path points into a
 *  temp `otto-*` data dir; if that dir is GONE the server is a zombie. Live
 *  parallel slots keep their dirs, so they are never touched. Watchdog (parent)
 *  dies first so it can't respawn the child. */
function sweepOrphanedClickhouse(): void {
  try {
    const out = execSync('ps -axo pid=,ppid=,command=', { encoding: 'utf8' });
    for (const line of out.split('\n')) {
      const cfg = / (--config-file=)(.*\/otto-[^/]+)\/clickhouse\/server\/config\.xml/.exec(line);
      if (!cfg || !line.includes('clickhouse')) continue;
      if (existsSync(cfg[2])) continue; // data dir alive → possibly a live run
      const m = line.trim().match(/^(\d+)\s+(\d+)/);
      if (!m) continue;
      for (const p of [Number(m[2]), Number(m[1])]) {
        if (p > 1) {
          try {
            process.kill(p, 'SIGKILL');
          } catch {
            /* gone */
          }
        }
      }
      // eslint-disable-next-line no-console
      console.log(`[e2e] reaped orphaned clickhouse (data dir gone): ${cfg[2]}`);
    }
  } catch {
    /* ps unavailable — skip */
  }
}
