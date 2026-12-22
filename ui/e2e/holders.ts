import { execSync } from 'node:child_process';
import { realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';

// Detached `runtime-holder` processes (and the agent CLI each one runs)
// outlive the test daemon by design — that is how threads survive a daemon
// restart. The daemon keeps their sockets in `<data dir>/runtime-holders`,
// or, when that path is too long for a Unix socket (a macOS temp dir is),
// in `/tmp/otto-rth-<fnv1a64 of that dir>` (crates/otto-agent-protocol
// src/holder/paths.rs). A holder is the test daemon's when its `--socket`
// is in one of those two directories — matched by path, never by name.

function fnv1a64(s: string): string {
  let h = 0xcbf29ce484222325n;
  for (const b of Buffer.from(s)) {
    h ^= BigInt(b);
    h = (h * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return h.toString(16).padStart(16, '0');
}

/** The socket directories holders of `dataDir` can use (as written and as resolved). */
export function holderSocketDirs(dataDir: string): string[] {
  const roots = new Set([dataDir]);
  try {
    roots.add(realpathSync(dataDir));
  } catch {
    /* already gone */
  }
  const dirs: string[] = [];
  for (const r of roots) {
    const holders = `${r.replace(/\/+$/, '')}/runtime-holders`;
    dirs.push(holders, `/tmp/otto-rth-${fnv1a64(holders)}`);
  }
  return dirs;
}

/** The daemon's terminals: each PTY has a detached `ottod pty-holder` whose
 *  socket is in `<data dir>/pty-holders`, or in `$TMPDIR/otto-ptyh-<fnv1a32 of
 *  the data dir>` when that path is too long (crates/otto-pty/src/holder.rs). */
export function ptyHolderSocketDirs(dataDir: string): string[] {
  const own = dataDir.replace(/\/+$/, '');
  const roots = new Set([own]);
  const temps = new Set([tmpdir()]);
  for (const set of [roots, temps]) {
    for (const d of [...set]) {
      try {
        set.add(realpathSync(d));
      } catch {
        /* already gone */
      }
    }
  }
  return [...roots].flatMap((r) => {
    let h = 0x811c9dc5;
    for (const b of Buffer.from(r)) h = Math.imul(h ^ b, 0x01000193) >>> 0;
    return [`${r}/pty-holders`, ...[...temps].map((t) => `${t}/otto-ptyh-${h.toString(16).padStart(8, '0')}`)];
  });
}

/** Which of `pids` listens on a socket in `dirs`. A PTY holder gets its
 *  config on stdin, so only its open socket says whose it is. */
function listeningIn(pids: number[], dirs: string[]): Set<number> {
  const found = new Set<number>();
  if (!pids.length) return found;
  let out = '';
  try {
    out = execSync(`lsof -a -p ${pids.join(',')} -U -Fpn`, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });
  } catch (e) {
    // lsof exits 1 when one of the pids is gone; what it did list still counts.
    out = String((e as { stdout?: unknown }).stdout ?? '');
  }
  let pid = 0;
  for (const line of out.split('\n')) {
    if (line.startsWith('p')) pid = Number(line.slice(1));
    else if (line.startsWith('n') && dirs.some((d) => line.slice(1).startsWith(`${d}/`))) found.add(pid);
  }
  return found;
}

type Proc = { pid: number; ppid: number; command: string };
function processes(): Proc[] {
  const out = execSync('ps -axo pid=,ppid=,command=', { encoding: 'utf8' });
  return out.split('\n').flatMap((line) => {
    const m = line.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/);
    return m ? [{ pid: Number(m[1]), ppid: Number(m[2]), command: m[3] }] : [];
  });
}
const socketOf = (command: string): string | null => / runtime-holder .*--socket[ =](\S+)/.exec(command)?.[1] ?? null;

/** SIGKILL the holders of `dataDir` and the agent CLIs they run (children
 *  first, so none is left reparented), then remove the fallback socket dirs.
 *  Returns how many processes were stopped. Never throws. */
export function killHoldersFor(dataDir: string): number {
  let killed = 0;
  try {
    const dirs = holderSocketDirs(dataDir);
    const ptyDirs = ptyHolderSocketDirs(dataDir);
    const procs = processes();
    const ptys = listeningIn(procs.filter((p) => / pty-holder$/.test(p.command)).map((p) => p.pid), ptyDirs);
    for (const h of procs) {
      const sock = socketOf(h.command);
      if (!ptys.has(h.pid) && !(sock && dirs.some((d) => sock.startsWith(`${d}/`)))) continue;
      for (const p of [...procs.filter((c) => c.ppid === h.pid).map((c) => c.pid), h.pid]) {
        if (p <= 1) continue;
        try {
          process.kill(p, 'SIGKILL');
          killed++;
        } catch {
          /* gone */
        }
      }
    }
    for (const d of [...dirs, ...ptyDirs]) if (/\/otto-(?:rth|ptyh)-[0-9a-f]+$/.test(d)) rmSync(d, { recursive: true, force: true });
  } catch {
    /* best effort */
  }
  return killed;
}

/** Holders started by `ottod` (this run's binary) that nobody owns any more
 *  (reparented to launchd): what an earlier run left behind. Reported, not
 *  killed — another slot's daemon may be running from the same binary. */
export function orphanHolders(ottod: string): Proc[] {
  try {
    return processes().filter((p) => p.ppid === 1 && p.command.startsWith(`${ottod} runtime-holder `));
  } catch {
    return [];
  }
}
