import type { Page, TestInfo } from '@playwright/test';
import { cpus, release, totalmem } from 'node:os';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { distribution } from './perfPolicy';

export const PERF_DIR = process.env.OTTO_E2E_PERF_DIR;

// Do not write hostnames, command lines, absolute paths, environment,
// request details, page text or exception messages to performance reports.
function powerMode(): string | null {
  if (process.platform !== 'darwin') return null;
  try {
    return execFileSync('pmset', ['-g'], { encoding: 'utf8', timeout: 1500 })
      .match(/(?:low)?powermode\s+\d+/)?.[0].replace(/\s+/, '=') ?? null;
  } catch { return null; }
}

export function daemonMetadata() {
  const slot = process.env.OTTO_E2E_SLOT ?? '0';
  const { pid, firstHealthMs } = JSON.parse(readFileSync(join(process.cwd(), 'e2e', '.auth-' + slot, 'daemon.json'), 'utf8'));
  if (!Number.isSafeInteger(pid) || pid <= 1) throw new Error('Missing test daemon metadata');
  return { pid: Number(pid), firstHealthMs: Number(firstHealthMs) || null };
}

export function daemonSample() {
  const { pid } = daemonMetadata();
  const [rss, cpu] = execFileSync('ps', ['-p', String(pid), '-o', 'rss=,%cpu='], {
    encoding: 'utf8', timeout: 2000, env: { ...process.env, LC_ALL: 'C' },
  }).trim().split(/\s+/).map(Number);
  if (!Number.isFinite(rss) || !Number.isFinite(cpu)) throw new Error('Unavailable test daemon metrics');
  return { rssMiB: Math.round(rss / 1024), cpuPct: cpu };
}

export async function environment(page: Page, info: TestInfo) {
  const browser = page.context().browser()!;
  const engine = browser.browserType().name();
  const ui = process.env.OTTO_E2E_PREVIEW === '1' ? 'preview' : 'dev';
  const daemon = process.env.OTTO_E2E_BIN?.match(/\/(debug|release)\/ottod$/)?.[1] ?? 'unknown';
  const cpu = cpus();
  const declaredVersion = readFileSync(new URL('../../crates/ottod/Cargo.toml', import.meta.url), 'utf8')
    .match(/^version\s*=\s*"([^"]+)"/m)?.[1] ?? null;
  const gaps = await page.evaluate(async () => {
    const readings: number[] = [];
    for (let i = 0; i < 21; i++) readings.push(await new Promise<number>(resolve => requestAnimationFrame(resolve)));
    return readings.slice(1).map((n, i) => n - readings[i]);
  });
  const revision = execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
  const dirty = execFileSync('git', ['status', '--porcelain'], { encoding: 'utf8' }).length > 0;
  return {
    profile: [process.platform, process.arch, engine, ui, daemon].join('-'),
    runner: 'Playwright', ui, daemon, declaredVersion, revision, dirty, engine, browserVersion: browser.version(),
    cpuModel: cpu[0]?.model, logicalCpus: cpu.length, os: process.platform, release: release(),
    arch: process.arch, ramGiB: Math.round(totalmem() / 2 ** 30), powerMode: powerMode(),
    viewport: page.viewportSize(), pages: page.context().pages().length,
    headless: info.project.use.headless ?? true, frameIntervalMs: distribution(gaps),
    firstHealthMs: daemonMetadata().firstHealthMs, sampledAt: new Date().toISOString(),
  };
}

export function saveEvidence(info: TestInfo, name: string, data: unknown) {
  if (!PERF_DIR) return;
  mkdirSync(PERF_DIR, { recursive: true });
  const key = [info.project.name, name, info.repeatEachIndex, info.retry].join('-');
  writeFileSync(join(PERF_DIR, key + '.json'), JSON.stringify(data, null, 2) + '\n');
}
