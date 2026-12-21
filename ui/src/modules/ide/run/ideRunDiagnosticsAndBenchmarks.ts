// Post-run benchmarks, failing scratch fixture capture, and remote-runner
// diagnostics extracted from `ideRunOutcomes.ts` (OT-17.19, OT-17.24, OT-17.25).

import type { RunConfigLike } from '../ideRunDebugEnv.ts';

const SECRET_KEY_PARTS = [
  'SECRET',
  'TOKEN',
  'PASSWORD',
  'PASSWD',
  'API_KEY',
  'APIKEY',
  'PRIVATE_KEY',
  'ACCESS_KEY',
  'AUTH',
  'CREDENTIAL',
  'SIGNING_KEY',
  'CLIENT_KEY',
];

function isSecretKey(key: string): boolean {
  const upper = key.toUpperCase();
  return SECRET_KEY_PARTS.some((part) => upper.includes(part));
}

function hasCredsInUrl(value: string): boolean {
  const idx = value.indexOf('://');
  if (idx < 0) return false;
  const rest = value.slice(idx + 3);
  const slash = rest.indexOf('/');
  const authority = slash >= 0 ? rest.slice(0, slash) : rest;
  return authority.includes('@') && authority.includes(':');
}

/** Build a failing scratch fixture input strictly from the executed source snapshot captured
 *  at launch for `run.id` (OT-17.24). Never substitutes the current editor text or active tab. */
export function buildFailingScratchInputForRun(opts: {
  run: { id: string; title: string; runner: string; status: string; exit_code?: number | null; output?: readonly string[] };
  hasHistorySession: boolean;
  testCount: number;
  memo?: {
    configId?: string;
    adhoc?: { target_path?: string | null };
    executedSource?: { path: string; name: string; language: string; content: string } | null;
  } | null;
  runConfig: RunConfigLike;
  baselineTabSnapshot?: Readonly<Record<string, string>> | null;
}): FailingScratchRunInput | null {
  if (opts.hasHistorySession || opts.run.status !== 'failed') return null;
  const targetPath = opts.memo?.executedSource?.path ?? opts.memo?.adhoc?.target_path ?? opts.runConfig.target_path ?? '';
  const isScratch =
    /scratch/i.test(opts.run.title) ||
    /scratches/i.test(targetPath) ||
    Boolean(opts.memo?.adhoc && !opts.memo?.configId && opts.testCount === 0);
  if (!isScratch) return null;

  // Prefer the exact executed source captured at launch; fall back ONLY to the run's own
  // start-time baseline for `targetPath` — NEVER to live/edited tabs or an unrelated active tab.
  let sourceCode = opts.memo?.executedSource?.content ?? '';
  if (!sourceCode && targetPath && opts.baselineTabSnapshot) {
    const direct = opts.baselineTabSnapshot[targetPath];
    if (typeof direct === 'string') {
      sourceCode = direct;
    } else {
      const suffixHit = Object.entries(opts.baselineTabSnapshot).find(
        ([p]) => p === targetPath || p.endsWith(`/${targetPath}`),
      );
      if (suffixHit) sourceCode = suffixHit[1];
    }
  }
  if (!sourceCode.trim()) return null;

  const lang =
    opts.memo?.executedSource?.language ||
    (opts.run.runner.startsWith('py')
      ? 'python'
      : opts.run.runner.startsWith('go')
        ? 'go'
        : opts.run.runner.startsWith('cargo')
          ? 'rust'
          : 'typescript');
  const scratchName =
    opts.memo?.executedSource?.name ||
    (targetPath ? targetPath.split('/').pop() || opts.run.title : opts.run.title);

  return {
    scratchName,
    language: lang,
    configId: opts.runConfig.id,
    toolchainId: opts.runConfig.toolchain_id ?? null,
    sourceCode,
    args: [...(opts.runConfig.args ?? [])],
    env: { ...(opts.runConfig.env_overrides ?? {}) },
    exitCode: opts.run.exit_code ?? 1,
    stdout: (opts.run.output ?? []).join('\n'),
    stderr: '',
  };
}

// ---------------------------------------------------------------------------
// OT-17.19: Compare benchmark distributions across toolchain versions
// ---------------------------------------------------------------------------

export interface BenchmarkSamplesInput {
  benchmarkName: string;
  configId: string;
  toolchainVersion: string;
  samplesNs: readonly number[];
}

export interface BenchmarkStats {
  count: number;
  minNs: number;
  medianNs: number;
  meanNs: number;
  p95Ns: number;
  maxNs: number;
  stdDevNs: number;
}

export type BenchmarkVerdict = 'improved' | 'regressed' | 'no_significant_change' | 'insufficient_samples';

export interface BenchmarkDistributionComparison {
  benchmarkName: string;
  baselineConfigId: string;
  baselineToolchain: string;
  candidateConfigId: string;
  candidateToolchain: string;
  baseline: BenchmarkStats;
  candidate: BenchmarkStats;
  medianDeltaPct: number;
  welchT: number;
  verdict: BenchmarkVerdict;
}

function computeStats(raw: readonly number[]): BenchmarkStats {
  const vals = raw.filter((v) => Number.isFinite(v)).sort((a, b) => a - b);
  const n = vals.length;
  if (n === 0) return { count: 0, minNs: 0, medianNs: 0, meanNs: 0, p95Ns: 0, maxNs: 0, stdDevNs: 0 };
  const meanNs = vals.reduce((acc, v) => acc + v, 0) / n;
  const medianNs = n % 2 === 1 ? vals[Math.floor(n / 2)] : (vals[n / 2 - 1] + vals[n / 2]) / 2;
  const p95Ns = vals[Math.min(n - 1, Math.round((n - 1) * 0.95))];
  const variance = n > 1 ? vals.reduce((acc, v) => acc + (v - meanNs) ** 2, 0) / (n - 1) : 0;
  return { count: n, minNs: vals[0], medianNs, meanNs, p95Ns, maxNs: vals[n - 1], stdDevNs: Math.sqrt(variance) };
}

export function compareBenchmarkDistributions(
  baselineRuns: readonly BenchmarkSamplesInput[],
  candidateRuns: readonly BenchmarkSamplesInput[],
): BenchmarkDistributionComparison[] {
  const baseByName = new Map(baselineRuns.map((b) => [b.benchmarkName, b]));
  const out: BenchmarkDistributionComparison[] = [];

  for (const cand of candidateRuns) {
    const base = baseByName.get(cand.benchmarkName);
    if (!base) continue;
    const bStats = computeStats(base.samplesNs);
    const cStats = computeStats(cand.samplesNs);
    const medianDeltaPct = bStats.medianNs > 0 ? ((cStats.medianNs - bStats.medianNs) / bStats.medianNs) * 100 : 0;

    let welchT = 0;
    if (bStats.count >= 2 && cStats.count >= 2) {
      const se = Math.sqrt(bStats.stdDevNs ** 2 / bStats.count + cStats.stdDevNs ** 2 / cStats.count);
      welchT = se <= 1e-12 ? (cStats.meanNs === bStats.meanNs ? 0 : cStats.meanNs > bStats.meanNs ? 100 : -100) : (cStats.meanNs - bStats.meanNs) / se;
    }

    let verdict: BenchmarkVerdict = 'no_significant_change';
    if (bStats.count < 3 || cStats.count < 3) verdict = 'insufficient_samples';
    else if (Math.abs(welchT) >= 2.0 && Math.abs(medianDeltaPct) >= 3.0) {
      verdict = medianDeltaPct < 0 ? 'improved' : 'regressed';
    }

    out.push({
      benchmarkName: cand.benchmarkName,
      baselineConfigId: base.configId,
      baselineToolchain: base.toolchainVersion,
      candidateConfigId: cand.configId,
      candidateToolchain: cand.toolchainVersion,
      baseline: bStats,
      candidate: cStats,
      medianDeltaPct,
      welchT,
      verdict,
    });
  }
  return out;
}

/** Parse benchmark timing samples from raw run console output (Go `testing.B`, Rust `cargo bench`, Node/Vitest) (OT-17.19). */
export function parseBenchmarkSamplesFromOutput(
  output: readonly string[],
  meta: { configId: string; toolchainVersion: string },
): BenchmarkSamplesInput[] {
  const byName = new Map<string, number[]>();
  const push = (name: string, ns: number): void => {
    if (!Number.isFinite(ns) || ns <= 0) return;
    const arr = byName.get(name);
    if (arr) arr.push(ns);
    else byName.set(name, [ns]);
  };

  for (const raw of output) {
    const line = raw.trim();
    if (!line) continue;
    // Go: "BenchmarkMarshal-8   100000   1234 ns/op" or "BenchMarshal 5000 12.5 us/op"
    const goMatch = /^(Bench\S+?)(?:-\d+)?\s+\d+\s+([\d.,]+)\s*(ns|µs|us|ms|s)\/op\b/.exec(line);
    if (goMatch) {
      const val = Number(goMatch[2].replace(/,/g, ''));
      const unit = goMatch[3];
      const mult = unit === 'ns' ? 1 : unit === 'ms' ? 1_000_000 : unit === 's' ? 1_000_000_000 : 1_000;
      push(goMatch[1], val * mult);
      continue;
    }
    // Rust cargo bench: "test bench_parse ... bench:       1,020 ns/iter (+/- 15)"
    const rustMatch = /^test\s+(\S+)\s+\.\.\.\s+bench:\s+([\d,]+(?:\.\d+)?)\s*ns\/iter/.exec(line);
    if (rustMatch) {
      push(rustMatch[1], Number(rustMatch[2].replace(/,/g, '')));
      continue;
    }
  }

  return [...byName.entries()].map(([benchmarkName, samplesNs]) => ({
    benchmarkName,
    configId: meta.configId,
    toolchainVersion: meta.toolchainVersion,
    samplesNs,
  }));
}

// ---------------------------------------------------------------------------
// OT-17.24: Capture a failing scratch run as an isolated test fixture
// ---------------------------------------------------------------------------

export interface FailingScratchRunInput {
  scratchName: string;
  language: string;
  configId: string;
  toolchainId?: string | null;
  sourceCode: string;
  args?: readonly string[];
  env?: Readonly<Record<string, string>>;
  stdin?: string | null;
  exitCode: number;
  stdout: string;
  stderr: string;
}

export interface CapturedScratchFixture {
  fixtureId: string;
  suggestedTestPath: string;
  language: string;
  configId: string;
  reproducesExitCode: number;
  testSource: string;
  safeEnv: Record<string, string>;
  redactedEnvKeys: string[];
  manifestJson: string;
}

export function captureFailingScratchFixture(input: FailingScratchRunInput): CapturedScratchFixture {
  const slug =
    input.scratchName
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '_')
      .replace(/^_+|_+$/g, '') || 'scratch';
  const fixtureId = `scratch_fixture_${slug}`;
  const safeEnv: Record<string, string> = {};
  const redactedEnvKeys: string[] = [];

  for (const [k, v] of Object.entries(input.env ?? {})) {
    if (isSecretKey(k) || hasCredsInUrl(v)) redactedEnvKeys.push(k);
    else safeEnv[k] = v;
  }
  redactedEnvKeys.sort();

  const lang = input.language.trim().toLowerCase();
  const argsJson = JSON.stringify(input.args ?? []);
  const envJson = JSON.stringify(safeEnv);
  const stdinJson = JSON.stringify(input.stdin ?? null);
  let suggestedTestPath: string;
  let testSource: string;

  if (lang === 'python' || lang === 'py') {
    suggestedTestPath = `tests/fixtures/test_${slug}_repro.py`;
    testSource = [
      `# Captured failing scratch fixture: ${input.scratchName}`,
      `# Config: ${input.configId} | Prior failing exit code: ${input.exitCode}`,
      'import json',
      'import os',
      'import subprocess',
      'import sys',
      'import tempfile',
      'from pathlib import Path',
      '',
      `SCRATCH_SOURCE = ${JSON.stringify(input.sourceCode)}`,
      `SCRATCH_ARGS = json.loads(${JSON.stringify(argsJson)})`,
      `SAFE_ENV = json.loads(${JSON.stringify(envJson)})`,
      `SCRATCH_STDIN = json.loads(${JSON.stringify(stdinJson)})`,
      '',
      '',
      `def test_${slug}_repro():`,
      '    with tempfile.TemporaryDirectory(prefix="otto_scratch_") as tmp:',
      `        script = Path(tmp) / ${JSON.stringify(`${slug}.py`)}`,
      '        script.write_text(SCRATCH_SOURCE, encoding="utf-8")',
      '        env = {k: v for k, v in os.environ.items() if k in ("PATH", "HOME", "TMPDIR", "SYSTEMROOT")}',
      '        env.update(SAFE_ENV)',
      '        proc = subprocess.run(',
      '            [sys.executable, str(script), *SCRATCH_ARGS],',
      '            input=SCRATCH_STDIN,',
      '            env=env,',
      '            capture_output=True,',
      '            text=True,',
      '        )',
      '        assert proc.returncode == 0, f"scratch exited {proc.returncode}:\\nstdout={proc.stdout}\\nstderr={proc.stderr}"',
      '',
    ].join('\n');
  } else if (lang === 'go') {
    suggestedTestPath = `fixtures/${slug}_repro_test.go`;
    const envLines = Object.entries(safeEnv)
      .map(([k, v]) => `\tcmd.Env = append(cmd.Env, ${JSON.stringify(`${k}=${v}`)})`)
      .join('\n');
    const argsLiteral = (input.args ?? []).map((a) => JSON.stringify(a)).join(', ');
    const stdinLine = input.stdin != null ? `\tcmd.Stdin = strings.NewReader(${JSON.stringify(input.stdin)})\n` : '';
    testSource = [
      'package fixtures',
      '',
      'import (',
      '\t"os"',
      '\t"os/exec"',
      '\t"path/filepath"',
      '\t"strings"',
      '\t"testing"',
      ')',
      '',
      `// Captured failing scratch fixture: ${input.scratchName} (config ${input.configId}, prior exit ${input.exitCode})`,
      `func TestRepro_${slug}(t *testing.T) {`,
      `\tscratchSource := ${JSON.stringify(input.sourceCode)}`,
      '\tscript := filepath.Join(t.TempDir(), "main.go")',
      '\tif err := os.WriteFile(script, []byte(scratchSource), 0o600); err != nil {',
      '\t\tt.Fatalf("write scratch: %v", err)',
      '\t}',
      `\tcmdArgs := append([]string{"run", script}, []string{${argsLiteral}}...)`,
      '\tcmd := exec.Command("go", cmdArgs...)',
      '\tcmd.Env = []string{"PATH=" + os.Getenv("PATH"), "HOME=" + os.Getenv("HOME")}',
      ...(envLines ? [envLines] : []),
      ...(stdinLine ? [stdinLine.trimEnd()] : []),
      '\tout, err := cmd.CombinedOutput()',
      '\tif err != nil {',
      '\t\tt.Fatalf("scratch repro failed: %v\\n%s", err, string(out))',
      '\t}',
      '}',
      '',
    ].join('\n');
  } else if (lang === 'rust' || lang === 'rs') {
    suggestedTestPath = `tests/${slug}_repro.rs`;
    const envLines = Object.entries(safeEnv)
      .map(([k, v]) => `    run_cmd.env(${JSON.stringify(k)}, ${JSON.stringify(v)});`)
      .join('\n');
    const argLines = (input.args ?? []).map((a) => `    run_cmd.arg(${JSON.stringify(a)});`).join('\n');
    testSource = [
      `// Captured failing scratch fixture: ${input.scratchName} (config ${input.configId}, prior exit ${input.exitCode})`,
      '#[test]',
      `fn repro_${slug}() {`,
      `    let dir = std::env::temp_dir().join(format!("otto_scratch_${slug}_{}", std::process::id()));`,
      '    let _ = std::fs::create_dir_all(&dir);',
      '    let src_path = dir.join("main.rs");',
      '    let bin_path = dir.join("scratch_bin");',
      `    std::fs::write(&src_path, ${JSON.stringify(input.sourceCode)}).expect("write scratch source");`,
      '    let build = std::process::Command::new("rustc").arg(&src_path).arg("-o").arg(&bin_path).output().expect("run rustc");',
      '    assert!(build.status.success(), "rustc failed: {}", String::from_utf8_lossy(&build.stderr));',
      '    let mut run_cmd = std::process::Command::new(&bin_path);',
      '    run_cmd.env_clear();',
      '    if let Ok(path) = std::env::var("PATH") { run_cmd.env("PATH", path); }',
      ...(envLines ? [envLines] : []),
      ...(argLines ? [argLines] : []),
      '    let out = run_cmd.output().expect("execute scratch binary");',
      '    let _ = std::fs::remove_dir_all(&dir);',
      '    assert!(out.status.success(), "scratch exited {:?}\\nstdout={}\\nstderr={}", out.status.code(), String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));',
      '}',
      '',
    ].join('\n');
  } else {
    suggestedTestPath = `tests/fixtures/${slug}.repro.test.ts`;
    testSource = [
      `// Captured failing scratch fixture: ${input.scratchName} (config ${input.configId}, prior exit ${input.exitCode})`,
      "import assert from 'node:assert/strict';",
      "import { spawnSync } from 'node:child_process';",
      "import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';",
      "import { tmpdir } from 'node:os';",
      "import { join } from 'node:path';",
      "import { test } from 'node:test';",
      '',
      `const SCRATCH_SOURCE = ${JSON.stringify(input.sourceCode)};`,
      `const SCRATCH_ARGS: string[] = ${argsJson};`,
      `const SAFE_ENV: Record<string, string> = ${envJson};`,
      `const SCRATCH_STDIN: string | null = ${stdinJson};`,
      '',
      `test('repro ${slug}', () => {`,
      "  const dir = mkdtempSync(join(tmpdir(), 'otto-scratch-'));",
      '  try {',
      `    const script = join(dir, ${JSON.stringify(`${slug}.mjs`)});`,
      "    writeFileSync(script, SCRATCH_SOURCE, 'utf8');",
      '    const res = spawnSync(process.execPath, [script, ...SCRATCH_ARGS], {',
      '      input: SCRATCH_STDIN ?? undefined,',
      "      env: { PATH: process.env.PATH ?? '', ...SAFE_ENV },",
      "      encoding: 'utf8',",
      '    });',
      '    assert.equal(res.status, 0, `scratch exited ${res.status}:\\nstdout=${res.stdout}\\nstderr=${res.stderr}`);',
      '  } finally {',
      '    rmSync(dir, { recursive: true, force: true });',
      '  }',
      '});',
      '',
    ].join('\n');
  }

  const manifestJson = JSON.stringify(
    {
      fixture_id: fixtureId,
      scratch_name: input.scratchName,
      language: input.language,
      config_id: input.configId,
      toolchain_id: input.toolchainId ?? null,
      args: input.args ?? [],
      safe_env: safeEnv,
      redacted_env_keys: redactedEnvKeys,
      stdin: input.stdin ?? null,
      exit_code: input.exitCode,
      stdout: input.stdout,
      stderr: input.stderr,
    },
    null,
    2,
  );

  return {
    fixtureId,
    suggestedTestPath,
    language: input.language,
    configId: input.configId,
    reproducesExitCode: input.exitCode,
    testSource,
    safeEnv,
    redactedEnvKeys,
    manifestJson,
  };
}

// ---------------------------------------------------------------------------
// OT-17.25: Explain why a remote target cannot use a local runner
// ---------------------------------------------------------------------------

export interface RemoteRunnerExplanation {
  configId: string;
  configName: string;
  incompatible: boolean;
  reasonCode: string;
  headline: string;
  explanation: string;
  alternatives: string[];
}

export function explainRemoteLocalRunnerIncompatibility(
  target: { kind: 'local' | 'ssh'; root: string },
  config: RunConfigLike,
): RemoteRunnerExplanation {
  if (target.kind !== 'ssh') {
    return {
      configId: config.id,
      configName: config.name,
      incompatible: false,
      reasonCode: 'compatible',
      headline: 'Runner is compatible with local target',
      explanation: 'The selected workspace target runs locally on this machine.',
      alternatives: [],
    };
  }

  const runner = config.runner.toLowerCase();
  if (runner === 'unity_attach') {
    return {
      configId: config.id,
      configName: config.name,
      incompatible: true,
      reasonCode: 'unity_editor_local_only',
      headline: 'Unity Editor attach requires a local desktop target',
      explanation: `Configuration “${config.name}” uses UnityAttach, which reads Library/EditorInstance.json and attaches to the local Unity Editor loopback socket (56000 + pid % 1000). Remote SSH target “${target.root}” cannot access a local Unity Editor.`,
      alternatives: [
        'Switch to a Local workspace target pointing at your Unity project.',
        'Use a remote .NET build or test configuration on the SSH host.',
      ],
    };
  }

  if (runner === 'xcode') {
    return {
      configId: config.id,
      configName: config.name,
      incompatible: true,
      reasonCode: 'xcode_local_macos_only',
      headline: 'Xcode runner requires local macOS Xcode and iOS Simulators',
      explanation: `Configuration “${config.name}” uses Xcode (xcrun/simctl), which is only available on a local macOS target, not remote SSH target “${target.root}”.`,
      alternatives: [
        'Switch to a Local macOS target for Xcode and Simulator runs.',
        'Run SwiftPM tests via a Custom runner on the Linux SSH host.',
      ],
    };
  }

  const sdk = (config.sdk_path ?? '').trim();
  if (sdk.startsWith('/Applications/') || sdk.startsWith('/Users/') || sdk.startsWith('/opt/homebrew/')) {
    return {
      configId: config.id,
      configName: config.name,
      incompatible: true,
      reasonCode: 'local_host_sdk_path',
      headline: 'Configuration pins a local macOS SDK path on a remote SSH target',
      explanation: `Configuration “${config.name}” specifies local sdk_path “${sdk}”, which does not exist on remote SSH target “${target.root}”.`,
      alternatives: [
        'Clear sdk_path so Otto uses the remote host’s detected toolchain.',
        'Choose an SDK installed on the SSH host in Toolchains.',
      ],
    };
  }

  return {
    configId: config.id,
    configName: config.name,
    incompatible: false,
    reasonCode: 'compatible',
    headline: 'Runner is compatible with remote SSH target',
    explanation: `Configuration “${config.name}” can execute on remote target “${target.root}”.`,
    alternatives: [],
  };
}
