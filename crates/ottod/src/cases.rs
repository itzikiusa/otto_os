//! `ottod cases`: record what a program does on a list of shell cases, then
//! replay every case against the changed (or ported) program — done only when
//! every recorded case matches, optionally timed against the recording
//! (`--bench`). Language-neutral: a case is one process (`/bin/sh -c <cmd>`),
//! so its exit code and output are the whole contract. A Thread Flows check
//! runs it as a command: the exit code is the verdict and the last lines
//! (`OTTO_METRIC …`) are the evidence the daemon keeps (its last 2 KiB).
//!
//! ```text
//! ottod cases record --out <dir> [--subject <command>] [--runs <n, default 2>] <cases.jsonl>
//! ottod cases replay --from <dir> [--subject <command>] [--digest <sha256>]
//!                    [--bench [--runs <n, default 5>] [--min-speedup <x, default 1.0>]
//!                             [--baseline <checkout>]]
//! ```
//!
//! `--baseline` names a folder holding the original code (exit 2 when it is
//! not one): after a discarded warm-up round, the bench times it (with the
//! recorded subject, outputs re-checked) and the current directory in
//! alternating rounds instead of trusting timings taken at record time.
//! `--subject` on replay needs every stable case to use `{subject}` (exit 2),
//! else those cases would replay the original. Cases run with
//! `PYTHONDONTWRITEBYTECODE=1`, so a Python helper leaves harness/ untouched.
//!
//! cases.jsonl: one `{"name", "cmd", "stdin"?, "timeout_secs"?, "compare_stderr"?}`
//! per line. In `cmd`, `{subject}` is the subject command (spliced as written)
//! and `{recording}` the recording directory (absolute, shell-quoted when it
//! needs it — do not wrap it in quotes). A `harness/` directory next to the
//! cases file is copied into `<dir>/harness/`, so helpers travel with the
//! recording. The digest is the sha256 of `<dir>/manifest.json`; the manifest
//! holds the sha256 of every stored output and harness file.
//!
//! Exit codes: 0 recorded / matched (and fast enough); 1 the verdict failed (no
//! stable case, a mismatch, a modified recording, not faster); 2 bad arguments,
//! cases file or recording.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::process::{kill_process_group, Pid, Signal};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Stored output per stream per case. A run over it is reported as capped and
/// never compared, so a truncation cannot turn into a match.
const OUTPUT_CAP: usize = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: f64 = 120.0;
/// Problem lines printed before "… and N more", and the clip of a quoted
/// output line: the summary must stay inside the 2 KiB the daemon keeps.
const MAX_LISTED: usize = 6;
const CLIP: usize = 60;

const USAGE: &str = "usage: ottod cases record --out <dir> [--subject <command>] [--runs <n>] <cases.jsonl>
       ottod cases replay --from <dir> [--subject <command>] [--digest <sha256>] [--bench [--runs <n>] [--min-speedup <x>] [--baseline <checkout>]]";

/// One line of cases.jsonl.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseSpec {
    name: String,
    cmd: String,
    stdin: Option<String>,
    timeout_secs: Option<f64>,
    #[serde(default)]
    compare_stderr: bool,
}

/// `<dir>/manifest.json`.
#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    subject: Option<String>,
    /// `harness/` file (relative path) → sha256.
    harness: BTreeMap<String, String>,
    cases: Vec<Recorded>,
}

#[derive(Serialize, Deserialize)]
struct Recorded {
    name: String,
    cmd: String,
    stdin: Option<String>,
    timeout_secs: f64,
    compare_stderr: bool,
    /// First run's result; `stdout` / `stderr` are files under the recording.
    exit_code: i32,
    stdout: String,
    stdout_sha256: String,
    stderr: String,
    stderr_sha256: String,
    /// Every run agreed (exit code, stdout, stderr when compared); only stable
    /// cases are replayed.
    stable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unstable_reason: Option<String>,
    wall_ms: Vec<f64>,
}

/// One run of a case.
struct Run {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// Why the run cannot be compared: it timed out or overflowed the cap.
    broken: Option<String>,
    ms: f64,
}

#[derive(Default)]
struct Args {
    out: Option<String>,
    from: Option<String>,
    subject: Option<String>,
    digest: Option<String>,
    baseline: Option<String>,
    runs: Option<usize>,
    min_speedup: Option<f64>,
    bench: bool,
    files: Vec<String>,
}

/// `ottod cases …` (`args` = what follows `cases`). Returns the exit code.
pub fn run(args: &[String]) -> u8 {
    let mut out = String::new();
    let code = cases(args, &mut out, &mut run_case);
    print!("{out}");
    code
}

type CaseRunner<'a> = dyn FnMut(&str, Option<&str>, f64, &Path) -> Result<Run, String> + 'a;

fn cases(args: &[String], out: &mut String, run_case: &mut CaseRunner<'_>) -> u8 {
    let (verb, rest) = args
        .split_first()
        .map_or(("", &[][..]), |(v, r)| (v.as_str(), r));
    let result = parse(rest).and_then(|a| match verb {
        "record" => record(&a, out, run_case),
        "replay" => replay(&a, out, run_case),
        _ => Err(format!("unknown command {verb:?}")),
    });
    result.unwrap_or_else(|e| {
        let _ = writeln!(out, "ottod cases: {e}\n{USAGE}");
        2
    })
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--out" => a.out = Some(value()?),
            "--from" => a.from = Some(value()?),
            "--subject" => a.subject = Some(value()?),
            "--digest" => a.digest = Some(value()?),
            "--baseline" => a.baseline = Some(value()?),
            "--runs" => {
                let n = value()?.parse().ok().filter(|n| *n > 0);
                a.runs = Some(n.ok_or("--runs takes a whole number above 0")?);
            }
            "--min-speedup" => {
                let x = value()?.parse().ok().filter(|x: &f64| *x > 0.0);
                a.min_speedup = Some(x.ok_or("--min-speedup takes a number above 0")?);
            }
            "--bench" => a.bench = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}")),
            _ => a.files.push(arg.clone()),
        }
    }
    Ok(a)
}

fn record(a: &Args, out: &mut String, run_case: &mut CaseRunner<'_>) -> Result<u8, String> {
    let [cases_file] = a.files.as_slice() else {
        return Err("record takes exactly one cases file".into());
    };
    let dir = a.out.as_deref().ok_or("record needs --out <dir>")?;
    let specs = load_cases(Path::new(cases_file), a.subject.is_some())?;
    let io = |e: std::io::Error| format!("{dir}: {e}");
    std::fs::create_dir_all(Path::new(dir).join("outputs")).map_err(io)?;
    let dir = std::fs::canonicalize(dir).map_err(io)?;
    // Helpers written next to the cases file travel with the recording.
    let harness = dir.join("harness");
    let source = Path::new(cases_file).with_file_name("harness");
    if source.is_dir()
        && std::fs::canonicalize(&source).ok() != std::fs::canonicalize(&harness).ok()
    {
        for rel in files_under(&source)? {
            let to = harness.join(&rel);
            std::fs::create_dir_all(to.parent().unwrap_or(&harness)).map_err(io)?;
            std::fs::copy(source.join(&rel), &to).map_err(io)?;
        }
    }

    // Whole-set rounds, the shape `replay --bench` times, so the recorded
    // timings are a like-for-like baseline.
    let cmds: Vec<String> = specs
        .iter()
        .map(|s| expand(&s.cmd, a.subject.as_deref(), &dir))
        .collect();
    let mut firsts: Vec<Option<Run>> = specs.iter().map(|_| None).collect();
    let mut reasons: Vec<Option<String>> = vec![None; specs.len()];
    let mut walls: Vec<Vec<f64>> = vec![Vec::new(); specs.len()];
    for _ in 0..a.runs.unwrap_or(2) {
        for (i, spec) in specs.iter().enumerate() {
            let timeout = spec.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
            let run = run_case(&cmds[i], spec.stdin.as_deref(), timeout, Path::new("."))?;
            walls[i].push(run.ms);
            if reasons[i].is_none() {
                reasons[i] = match &firsts[i] {
                    None => run.broken.clone(),
                    Some(f) => differs(
                        f.code,
                        &f.stdout,
                        spec.compare_stderr.then_some(&f.stderr),
                        &run,
                    ),
                };
            }
            firsts[i].get_or_insert(run);
        }
    }

    let mut cases = Vec::new();
    let mut problems = Vec::new();
    let rows = specs.into_iter().zip(firsts).zip(reasons).zip(walls);
    for (i, (((spec, first), reason), wall_ms)) in rows.enumerate() {
        let first = first.ok_or("no run")?;
        let (stdout, stderr) = (
            format!("outputs/{i:03}.stdout"),
            format!("outputs/{i:03}.stderr"),
        );
        otto_core::fs_atomic::write_atomic(&dir.join(&stdout), &first.stdout).map_err(io)?;
        otto_core::fs_atomic::write_atomic(&dir.join(&stderr), &first.stderr).map_err(io)?;
        if let Some(r) = &reason {
            problems.push(format!("unstable {}: {r}", spec.name));
        }
        cases.push(Recorded {
            name: spec.name,
            cmd: spec.cmd,
            stdin: spec.stdin,
            timeout_secs: spec.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS),
            compare_stderr: spec.compare_stderr,
            exit_code: first.code,
            stdout,
            stdout_sha256: sha256_hex(&first.stdout),
            stderr,
            stderr_sha256: sha256_hex(&first.stderr),
            stable: reason.is_none(),
            unstable_reason: reason,
            wall_ms,
        });
    }
    let manifest = Manifest {
        version: 1,
        subject: a.subject.clone(),
        harness: hash_files(&harness)?,
        cases,
    };
    let mut hasher = Sha256::new();
    otto_core::fs_atomic::write_atomic_with(&dir.join("manifest.json"), None, |file| {
        struct HashingWriter<'a, W> {
            inner: W,
            hasher: &'a mut Sha256,
        }
        impl<W: Write> Write for HashingWriter<'_, W> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let n = self.inner.write(buf)?;
                self.hasher.update(&buf[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.inner.flush()
            }
        }
        let mut writer = HashingWriter {
            inner: std::io::BufWriter::new(&*file),
            hasher: &mut hasher,
        };
        serde_json::to_writer_pretty(&mut writer, &manifest)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        writer.flush()
    })
    .map_err(io)?;
    let manifest_digest = digest_to_hex(hasher.finalize());

    let stable = manifest.cases.iter().filter(|c| c.stable).count();
    list(out, &problems);
    if stable == 0 {
        let _ = writeln!(out, "no stable case: nothing to replay");
    }
    let _ = writeln!(out, "recording {}", dir.display());
    let _ = writeln!(out, "digest {manifest_digest}");
    let _ = writeln!(out, "recorded {stable} cases ({} unstable)", problems.len());
    let _ = writeln!(out, "OTTO_METRIC cases_recorded={stable}");
    Ok(if stable == 0 { 1 } else { 0 })
}

fn replay(a: &Args, out: &mut String, run_case: &mut CaseRunner<'_>) -> Result<u8, String> {
    if let Some(extra) = a.files.first() {
        return Err(format!("replay takes no file argument ({extra})"));
    }
    let from = a.from.as_deref().ok_or("replay needs --from <dir>")?;
    let dir = std::fs::canonicalize(from).map_err(|e| format!("{from}: {e}"))?;
    let bytes = std::fs::read(dir.join("manifest.json"))
        .map_err(|e| format!("{from}/manifest.json: {e}"))?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("{from}/manifest.json: {e}"))?;
    let stable: Vec<&Recorded> = manifest.cases.iter().filter(|c| c.stable).collect();
    if a.subject.is_some() {
        if let Some(case) = stable.iter().find(|c| !c.cmd.contains("{subject}")) {
            return Err(format!(
                "--subject was given but case {} does not use {{subject}}: it would replay the original",
                case.name
            ));
        }
    }
    let checkout = a.baseline.as_deref().map(Path::new);
    if let Some(p) = checkout.filter(|p| !p.is_dir()) {
        return Err(format!(
            "--baseline {} is not a folder: pass the original checkout to time against",
            p.display()
        ));
    }

    // Integrity before anything runs: the digest, every stored output, every helper.
    let mut intact = a
        .digest
        .as_deref()
        .is_none_or(|d| d.eq_ignore_ascii_case(&sha256_hex(&bytes)))
        && hash_files(&dir.join("harness"))? == manifest.harness;
    let mut expected = Vec::new();
    for case in &stable {
        let read = |f: &str| std::fs::read(dir.join(f)).unwrap_or_default();
        let (stdout, stderr) = (read(&case.stdout), read(&case.stderr));
        intact &=
            sha256_hex(&stdout) == case.stdout_sha256 && sha256_hex(&stderr) == case.stderr_sha256;
        expected.push((stdout, stderr));
    }
    if !intact {
        let _ = writeln!(
            out,
            "the recording was modified: re-record it instead of editing it"
        );
        return Ok(1);
    }
    if stable.is_empty() {
        let _ = writeln!(out, "the recording has no stable case: nothing to replay");
        return Ok(1);
    }

    let subject = a.subject.as_deref().or(manifest.subject.as_deref());
    let cmds: Vec<String> = stable
        .iter()
        .map(|c| expand(&c.cmd, subject, &dir))
        .collect();
    let mut problems = Vec::new();
    let mut candidate_warmup = 0.0;
    for ((case, cmd), (stdout, stderr)) in stable.iter().zip(&cmds).zip(&expected) {
        let run = run_case(
            cmd,
            case.stdin.as_deref(),
            case.timeout_secs,
            Path::new("."),
        )?;
        candidate_warmup += run.ms;
        if let Some(d) = differs(
            case.exit_code,
            stdout,
            case.compare_stderr.then_some(stderr),
            &run,
        ) {
            problems.push(format!("mismatch {}: {d}", case.name));
        }
    }
    list(out, &problems);
    let matched = stable.len() - problems.len();
    let _ = writeln!(out, "matched {matched} of {} cases", stable.len());
    let _ = writeln!(out, "OTTO_METRIC cases_matched={matched}");
    if !problems.is_empty() {
        if a.bench {
            let _ = writeln!(out, "bench skipped: the cases do not match");
        }
        return Ok(1);
    }
    if !a.bench {
        return Ok(0);
    }

    // With --baseline, a same-session A/B: one discarded warm-up round of the
    // original, then alternating whole-set rounds, original (recorded subject,
    // outputs re-checked) then now; the now side was warmed by the match pass.
    // Without it (by hand), the recording's own runs, the cold first left out
    // when there are 3 or more. Either way the noise band is the wider spread
    // of the two sides (a loaded machine must not read as a speedup).
    let runs = a.runs.unwrap_or(5);
    let base_cmds: Vec<String> = stable
        .iter()
        .map(|c| expand(&c.cmd, manifest.subject.as_deref(), &dir))
        .collect();
    let (mut base, mut now) = (Vec::new(), Vec::new());
    let mut baseline_warmup = None;
    for r in 0..=runs {
        if let Some(checkout) = checkout {
            let (ms, mismatch) = round(&stable, &base_cmds, checkout, Some(&expected), run_case)?;
            if let Some(name) = mismatch {
                let _ = writeln!(out, "the baseline no longer matches the recording: {name}");
                return Ok(1);
            }
            if r == 0 {
                baseline_warmup = Some(ms);
            } else {
                base.push(ms);
            }
        }
        if r > 0 {
            now.push(round(&stable, &cmds, Path::new("."), None, run_case)?.0);
        }
    }
    let source = if checkout.is_some() {
        format!("median of {runs} rounds in the baseline checkout, alternated")
    } else {
        let recorded_runs = stable.iter().map(|c| c.wall_ms.len()).min().unwrap_or(0);
        let first = usize::from(recorded_runs >= 3);
        base = (first..recorded_runs)
            .map(|r| stable.iter().map(|c| c.wall_ms[r]).sum())
            .collect();
        format!("median of {} recorded runs", base.len())
    };
    // Use the match pass as the candidate warm-up. Do not execute user
    // commands again for diagnostics. Leave mixed recordings to the flow
    // collector since their unstable cases are absent from the match pass.
    if let Some(cold) = baseline_warmup.filter(|_| stable.len() == manifest.cases.len()) {
        let samples = serde_json::json!({
            "baseline_ms": std::iter::once(cold).chain(base.iter().copied()).collect::<Vec<_>>(),
            "candidate_ms": std::iter::once(candidate_warmup).chain(now.iter().copied()).collect::<Vec<_>>(),
            "excluded": [[0, "Warm-up round before the timed comparison"]],
            "target_speedup": a.min_speedup,
        });
        let _ = writeln!(out, "OTTO_REPLAY_EXCLUSIONS={samples}");
    }
    let (baseline, after) = (median(&base), median(&now));
    let noise_pct = spread_pct(&base).max(spread_pct(&now));
    let speedup = (baseline / after.max(0.001) * 100.0).round() / 100.0;
    let _ = writeln!(
        out,
        "baseline {baseline:.1} ms ({source}), now {after:.1} ms (median of {runs})"
    );
    let (ok, why) = verdict(speedup, noise_pct, a.min_speedup.unwrap_or(1.0));
    let _ = writeln!(out, "{why}");
    let _ = writeln!(out, "OTTO_METRIC speedup={speedup:.2}");
    let _ = writeln!(out, "OTTO_METRIC noise_pct={noise_pct:.1}");
    Ok(if ok { 0 } else { 1 })
}

/// One whole-set round in `cwd`: total wall ms, and the first case whose
/// result differs from `expected` (when given).
fn round(
    cases: &[&Recorded],
    cmds: &[String],
    cwd: &Path,
    expected: Option<&[(Vec<u8>, Vec<u8>)]>,
    run_case: &mut CaseRunner<'_>,
) -> Result<(f64, Option<String>), String> {
    let mut total = 0.0;
    for (i, (case, cmd)) in cases.iter().zip(cmds).enumerate() {
        let run = run_case(cmd, case.stdin.as_deref(), case.timeout_secs, cwd)?;
        total += run.ms;
        if let Some((stdout, stderr)) = expected.map(|e| &e[i]) {
            if differs(
                case.exit_code,
                stdout,
                case.compare_stderr.then_some(stderr),
                &run,
            )
            .is_some()
            {
                return Ok((total, Some(case.name.clone())));
            }
        }
    }
    Ok((total, None))
}

/// Pass at or above both the required speedup and the noise band.
fn verdict(speedup: f64, noise_pct: f64, min_speedup: f64) -> (bool, String) {
    let band = noise_pct / 100.0;
    let need = min_speedup.max(1.0 + band);
    if speedup >= need {
        (
            true,
            format!("passed: {speedup:.2}x, needed {need:.2}x (noise band ±{noise_pct:.1}%)"),
        )
    } else if speedup < 1.0 - band {
        (false, format!("slower: {speedup:.2}x of the recording"))
    } else if speedup < 1.0 + band {
        (
            false,
            format!("inconclusive: inside the noise band (±{noise_pct:.1}%), {speedup:.2}x"),
        )
    } else {
        (
            false,
            format!("faster, but {speedup:.2}x is below the required {min_speedup:.2}x"),
        )
    }
}

/// Parse and check cases.jsonl: valid JSON per line, unique names, not empty.
fn load_cases(path: &Path, has_subject: bool) -> Result<Vec<CaseSpec>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut names = HashSet::new();
    let mut specs = Vec::new();
    for (n, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let bad = |why: String| format!("{} line {}: {why}", path.display(), n + 1);
        let spec: CaseSpec = serde_json::from_str(line).map_err(|e| bad(e.to_string()))?;
        if spec.name.trim().is_empty() || spec.cmd.trim().is_empty() {
            return Err(bad("name and cmd must not be empty".into()));
        }
        if !names.insert(spec.name.clone()) {
            return Err(bad(format!("duplicate case name {:?}", spec.name)));
        }
        if spec
            .timeout_secs
            .is_some_and(|t| !(t > 0.0 && t <= 86_400.0 && Duration::try_from_secs_f64(t).is_ok()))
        {
            return Err(bad(
                "timeout_secs must be a finite number in (0, 86400]".into()
            ));
        }
        if spec.cmd.contains("{subject}") && !has_subject {
            return Err(bad("cmd uses {subject}: pass --subject <command>".into()));
        }
        specs.push(spec);
    }
    if specs.is_empty() {
        return Err(format!("{}: no cases", path.display()));
    }
    Ok(specs)
}

fn expand(cmd: &str, subject: Option<&str>, recording: &Path) -> String {
    cmd.replace("{recording}", &shell_quote(&recording.to_string_lossy()))
        .replace("{subject}", subject.unwrap_or_default())
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Run one case in its own process group; on a timeout, and after it exits,
/// the whole group is killed so nothing it started outlives it.
fn run_case(cmd: &str, stdin: Option<&str>, timeout_secs: f64, cwd: &Path) -> Result<Run, String> {
    let start = Instant::now();
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        // A Python helper must not write caches into the pinned harness/.
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run /bin/sh: {e}"))?;
    if let (Some(mut pipe), Some(input)) = (child.stdin.take(), stdin) {
        let input = input.to_owned();
        std::thread::spawn(move || pipe.write_all(input.as_bytes()));
    }
    let stdout = child.stdout.take().map(read_capped);
    let stderr = child.stderr.take().map(read_capped);
    let pid = Pid::from_raw(child.id() as i32);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait()));
    let timeout = Duration::try_from_secs_f64(timeout_secs)
        .unwrap_or_else(|_| Duration::from_secs(86_400))
        .min(Duration::from_secs(86_400));
    let status = rx.recv_timeout(timeout);
    let ms = (start.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0;
    if let Some(pid) = pid {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    // A detached descendant (its own session) can hold the pipes open past the
    // group kill: the readers get until the timeout (at least 1 s), no longer.
    let deadline = start
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(1))
        .max(Instant::now() + Duration::from_secs(1));
    let mut held = false;
    let mut take = |rx: Option<mpsc::Receiver<(Vec<u8>, bool)>>| {
        let got = rx.and_then(|rx| {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok()
        });
        held |= got.is_none();
        got.unwrap_or_default()
    };
    let ((stdout, out_capped), (stderr, err_capped)) = (take(stdout), take(stderr));
    let (code, mut broken) = match status {
        Ok(status) => {
            let status = status.map_err(|e| format!("waiting for /bin/sh: {e}"))?;
            (
                status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
                None,
            )
        }
        Err(_) => (-1, Some(format!("timed out after {timeout_secs}s"))),
    };
    if broken.is_none() && held {
        broken = Some(format!(
            "timed out after {timeout_secs}s: a process it started kept its output open"
        ));
    }
    if broken.is_none() && (out_capped || err_capped) {
        broken = Some(format!("output over {} MiB (capped)", OUTPUT_CAP >> 20));
    }
    Ok(Run {
        code,
        stdout,
        stderr,
        broken,
        ms,
    })
}

/// Drain a pipe on a thread, keeping at most [`OUTPUT_CAP`] bytes; true when it had more.
fn read_capped(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe
            .by_ref()
            .take(OUTPUT_CAP as u64 + 1)
            .read_to_end(&mut buf);
        let capped = buf.len() > OUTPUT_CAP;
        buf.truncate(OUTPUT_CAP);
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        let _ = tx.send((buf, capped));
    });
    rx
}

/// Why `got` does not match the expected result, or None when it does.
fn differs(code: i32, stdout: &[u8], stderr: Option<&[u8]>, got: &Run) -> Option<String> {
    if let Some(broken) = &got.broken {
        return Some(broken.clone());
    }
    let diffs: Vec<String> = [
        first_diff("stdout", stdout, &got.stdout),
        stderr.and_then(|e| first_diff("stderr", e, &got.stderr)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if code == got.code && diffs.is_empty() {
        return None;
    }
    let mut why = format!("exit {} (expected {code})", got.code);
    for d in diffs {
        why.push_str("; ");
        why.push_str(&d);
    }
    Some(why)
}

fn first_diff(stream: &str, expected: &[u8], got: &[u8]) -> Option<String> {
    if expected == got {
        return None;
    }
    let (e, g) = (
        String::from_utf8_lossy(expected),
        String::from_utf8_lossy(got),
    );
    let shown =
        |l: Option<&str>| l.map_or("end of output".to_string(), |l| format!("{:?}", clip(l)));
    let (mut el, mut gl) = (e.split('\n'), g.split('\n'));
    for n in 1.. {
        match (el.next(), gl.next()) {
            (None, None) => break,
            (a, b) if a == b => continue,
            (a, b) => {
                return Some(format!(
                    "{stream} line {n}: expected {}, got {}",
                    shown(a),
                    shown(b)
                ))
            }
        }
    }
    Some(format!("{stream} differs in bytes that are not UTF-8"))
}

fn clip(s: &str) -> String {
    match s.char_indices().nth(CLIP) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

fn list(out: &mut String, lines: &[String]) {
    for line in lines.iter().take(MAX_LISTED) {
        let _ = writeln!(out, "{line}");
    }
    if lines.len() > MAX_LISTED {
        let _ = writeln!(out, "… and {} more", lines.len() - MAX_LISTED);
    }
}

/// Every file under `dir` (relative, sorted); none when it does not exist.
// A CLI subcommand: no async runtime runs here.
#[allow(clippy::disallowed_methods)]
fn files_under(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(rel) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&rel)) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = rel.join(entry.file_name());
            let is_dir = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", path.display()))?
                .is_dir();
            if is_dir {
                pending.push(path)
            } else {
                files.push(path)
            }
        }
    }
    files.sort();
    Ok(files)
}

fn hash_files(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    files_under(dir)?
        .into_iter()
        .map(|rel| {
            let bytes =
                std::fs::read(dir.join(&rel)).map_err(|e| format!("{}: {e}", rel.display()))?;
            Ok((rel.to_string_lossy().into_owned(), sha256_hex(&bytes)))
        })
        .collect()
}

fn digest_to_hex(digest: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = digest.as_ref();
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    digest_to_hex(Sha256::digest(bytes))
}

/// (max - min) / median, as a percentage.
fn spread_pct(values: &[f64]) -> f64 {
    let max = values.iter().copied().fold(f64::MIN, f64::max);
    let min = values.iter().copied().fold(f64::MAX, f64::min);
    let mid = median(values);
    if mid > 0.0 {
        (max - min) / mid * 100.0
    } else {
        0.0
    }
}

fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

// Tests: sync by design, scratch dirs removed with std::fs.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A scratch directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ottod-cases-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, rel: &str) -> String {
            self.0.join(rel).to_string_lossy().into_owned()
        }

        fn cases(&self, cases: &[serde_json::Value]) -> String {
            let lines: Vec<String> = cases.iter().map(|c| c.to_string()).collect();
            let path = self.path("cases.jsonl");
            std::fs::write(&path, lines.join("\n")).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn call(args: &[&str]) -> (u8, String) {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut out = String::new();
        let code = cases(&args, &mut out, &mut run_case);
        (code, out)
    }

    // Run the real shell, comparison and reporting paths. Only the measured
    // durations are scripted, so runner load cannot decide the noise verdict.
    // The sequence includes the match pass and any discarded warm-up.
    fn timed_call(args: &[&str], times: &[f64]) -> (u8, String) {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut out = String::new();
        let baseline = args.windows(2).find(|pair| pair[0] == "--baseline");
        let mut times = times.iter().enumerate();
        let code = cases(&args, &mut out, &mut |cmd, stdin, timeout, cwd| {
            let (i, ms) = times.next().expect("unexpected extra case run");
            if let Some(pair) = baseline {
                // One case per round: match, warm-up, then original and candidate.
                let original = i == 1 || (i >= 2 && i.is_multiple_of(2));
                assert_eq!(
                    cwd,
                    if original {
                        Path::new(&pair[1])
                    } else {
                        Path::new(".")
                    }
                );
            }
            let mut run = run_case(cmd, stdin, timeout, cwd)?;
            run.ms = *ms;
            Ok(run)
        });
        assert_eq!(times.len(), 0, "missing case runs: {out}");
        (code, out)
    }

    fn digest_of(out: &str) -> String {
        out.lines()
            .find_map(|l| l.strip_prefix("digest "))
            .unwrap()
            .to_string()
    }

    #[test]
    fn record_then_replay_matches() {
        let s = Scratch::new("match");
        let cases = s.cases(&[
            json!({"name": "hello", "cmd": "echo hello"}),
            json!({"name": "fails", "cmd": "echo bad >&2; exit 3"}),
            json!({"name": "stdin", "cmd": "tr a-z A-Z", "stdin": "abc\n"}),
        ]);
        let rec = s.path("rec");
        let (code, out) = call(&["record", "--out", &rec, &cases]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.ends_with("recorded 3 cases (0 unstable)\nOTTO_METRIC cases_recorded=3\n"),
            "{out}"
        );
        let manifest: Manifest =
            serde_json::from_slice(&std::fs::read(s.path("rec/manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest.cases[1].exit_code, 3);
        assert_eq!(
            std::fs::read_to_string(s.0.join("rec").join(&manifest.cases[2].stdout)).unwrap(),
            "ABC\n"
        );
        assert_eq!(manifest.cases[0].wall_ms.len(), 2);
        assert!(manifest.cases[0].wall_ms.iter().all(|ms| *ms > 0.0));

        let (code, out) = call(&["replay", "--from", &rec]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.ends_with("matched 3 of 3 cases\nOTTO_METRIC cases_matched=3\n"),
            "{out}"
        );
    }

    #[test]
    fn a_changed_exit_code_or_stdout_is_a_mismatch() {
        let s = Scratch::new("mismatch");
        let cases = s.cases(&[
            json!({"name": "lines", "cmd": "{subject} lines"}),
            json!({"name": "code", "cmd": "{subject} code"}),
        ]);
        let v1 = s.path("v1.sh");
        let v2 = s.path("v2.sh");
        std::fs::write(
            &v1,
            "if [ $1 = lines ]; then printf '1\\n2\\n3\\n'; else exit 0; fi\n",
        )
        .unwrap();
        std::fs::write(
            &v2,
            "if [ $1 = lines ]; then printf '1\\nX\\n3\\n'; else exit 4; fi\n",
        )
        .unwrap();
        let rec = s.path("rec");
        assert_eq!(
            call(&[
                "record",
                "--out",
                &rec,
                "--subject",
                &format!("sh {v1}"),
                &cases
            ])
            .0,
            0
        );

        let (code, out) = call(&["replay", "--from", &rec, "--subject", &format!("sh {v2}")]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains(
                r#"mismatch lines: exit 0 (expected 0); stdout line 2: expected "2", got "X""#
            ),
            "{out}"
        );
        assert!(
            out.contains("mismatch code: exit 4 (expected 0)\n"),
            "{out}"
        );
        assert!(
            out.ends_with("matched 0 of 2 cases\nOTTO_METRIC cases_matched=0\n"),
            "{out}"
        );
    }

    #[test]
    fn stderr_is_compared_only_when_asked() {
        let s = Scratch::new("stderr");
        let cases = s.cases(&[
            json!({"name": "loose", "cmd": "{subject}"}),
            json!({"name": "strict", "cmd": "{subject}", "compare_stderr": true}),
        ]);
        let rec = s.path("rec");
        assert_eq!(
            call(&["record", "--out", &rec, "--subject", "echo a >&2", &cases]).0,
            0
        );
        let (code, out) = call(&["replay", "--from", &rec, "--subject", "echo b >&2"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains(
                r#"mismatch strict: exit 0 (expected 0); stderr line 1: expected "a", got "b""#
            ),
            "{out}"
        );
        assert!(!out.contains("mismatch loose"), "{out}");
        assert!(out.contains("matched 1 of 2 cases"), "{out}");
    }

    #[test]
    fn an_unstable_case_is_listed_and_kept_out_of_replay() {
        let s = Scratch::new("unstable");
        let counter = s.path("counter");
        let cases = s.cases(&[
            json!({"name": "steady", "cmd": "echo same"}),
            json!({"name": "counter", "cmd": format!("n=$(cat {counter} 2>/dev/null || echo 0); echo $((n+1)) > {counter}; echo $n")}),
        ]);
        let rec = s.path("rec");
        let (code, out) = call(&["record", "--out", &rec, &cases]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains(
                r#"unstable counter: exit 0 (expected 0); stdout line 1: expected "0", got "1""#
            ),
            "{out}"
        );
        assert!(
            out.ends_with("recorded 1 cases (1 unstable)\nOTTO_METRIC cases_recorded=1\n"),
            "{out}"
        );
        let (code, out) = call(&["replay", "--from", &rec]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("matched 1 of 1 cases"), "{out}");

        // Nothing stable: the recording is refused.
        let only = s.cases(&[
            json!({"name": "counter", "cmd": format!("echo $$ >> {counter}; cat {counter}")}),
        ]);
        let (code, out) = call(&["record", "--out", &s.path("rec2"), &only]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("no stable case"), "{out}");
    }

    #[test]
    fn a_port_with_another_command_replays_against_the_same_cases() {
        let s = Scratch::new("subject");
        let cases = s.cases(&[json!({"name": "sum", "cmd": "{subject} 2 3"})]);
        let rec = s.path("rec");
        let (code, out) = call(&[
            "record",
            "--out",
            &rec,
            "--subject",
            "sh -c 'echo $(($0 + $1))'",
            &cases,
        ]);
        assert_eq!(code, 0, "{out}");
        // Same behaviour from a different program: matches.
        let (code, out) = call(&[
            "replay",
            "--from",
            &rec,
            "--subject",
            "awk 'BEGIN { print ARGV[1] + ARGV[2] }'",
        ]);
        assert_eq!(code, 0, "{out}");
        // Without --subject the recorded one runs.
        assert_eq!(call(&["replay", "--from", &rec]).0, 0);
        // A wrong port does not.
        let (code, out) = call(&[
            "replay",
            "--from",
            &rec,
            "--subject",
            "sh -c 'echo $(($0 * $1))'",
        ]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains(r#"stdout line 1: expected "5", got "6""#),
            "{out}"
        );
    }

    #[test]
    fn harness_helpers_travel_with_the_recording_and_are_pinned() {
        let s = Scratch::new("harness");
        std::fs::create_dir_all(s.0.join("harness/lib")).unwrap();
        std::fs::write(s.0.join("harness/lib/double.sh"), "echo $(($1 * 2))\n").unwrap();
        let cases =
            s.cases(&[json!({"name": "double", "cmd": "sh {recording}/harness/lib/double.sh 21"})]);
        // A recording path with a space, like ~/Library/Application Support.
        let rec = s.path("the rec");
        let (code, out) = call(&["record", "--out", &rec, &cases]);
        assert_eq!(code, 0, "{out}");
        let manifest: Manifest =
            serde_json::from_slice(&std::fs::read(s.path("the rec/manifest.json")).unwrap())
                .unwrap();
        assert_eq!(
            manifest.harness.keys().collect::<Vec<_>>(),
            ["lib/double.sh"]
        );
        assert_eq!(
            std::fs::read_to_string(s.0.join("the rec/outputs/000.stdout")).unwrap(),
            "42\n"
        );

        // The original helpers can go: replay uses the recording's copy.
        std::fs::remove_dir_all(s.0.join("harness")).unwrap();
        let (code, out) = call(&["replay", "--from", &rec]);
        assert_eq!(code, 0, "{out}");
        // Editing a helper inside the recording is caught.
        std::fs::write(s.0.join("the rec/harness/lib/double.sh"), "echo 42\n").unwrap();
        let (code, out) = call(&["replay", "--from", &rec]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("the recording was modified"), "{out}");
    }

    #[test]
    fn a_timed_out_case_never_matches() {
        let s = Scratch::new("timeout");
        let cases = s.cases(&[json!({"name": "slow", "cmd": "{subject}", "timeout_secs": 0.5})]);
        let rec = s.path("rec");
        // Timed out while recording: unstable, and nothing is left to replay.
        let started = Instant::now();
        let (code, out) = call(&["record", "--out", &rec, "--subject", "sleep 30", &cases]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("unstable slow: timed out after 0.5s"), "{out}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the group was not killed"
        );

        assert_eq!(
            call(&["record", "--out", &rec, "--subject", "true", &cases]).0,
            0
        );
        // A background child holding the pipe open is killed with its group too.
        let (code, out) = call(&["replay", "--from", &rec, "--subject", "sleep 30 & sleep 30"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("mismatch slow: timed out after 0.5s"), "{out}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the group was not killed"
        );
    }

    #[test]
    fn a_digest_or_output_change_is_reported_as_a_modified_recording() {
        let s = Scratch::new("digest");
        let cases = s.cases(&[json!({"name": "a", "cmd": "echo a"})]);
        let rec = s.path("rec");
        let (code, out) = call(&["record", "--out", &rec, &cases]);
        assert_eq!(code, 0, "{out}");
        let digest = digest_of(&out);
        assert_eq!(
            digest,
            sha256_hex(&std::fs::read(s.path("rec/manifest.json")).unwrap())
        );
        assert_eq!(call(&["replay", "--from", &rec, "--digest", &digest]).0, 0);

        let (code, out) = call(&["replay", "--from", &rec, "--digest", &"0".repeat(64)]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("the recording was modified"), "{out}");
        assert!(
            !out.contains("matched"),
            "nothing runs on a modified recording: {out}"
        );

        // A stored answer edited to match a broken change: caught without --digest too.
        std::fs::write(s.path("rec/outputs/000.stdout"), "b\n").unwrap();
        let (code, out) = call(&["replay", "--from", &rec]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("the recording was modified"), "{out}");
    }

    #[test]
    fn bench_passes_only_when_faster_than_the_noise_band() {
        let s = Scratch::new("bench");
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        let (code, out) = timed_call(
            &[
                "record",
                "--out",
                &rec,
                "--runs",
                "3",
                "--subject",
                "true",
                &cases,
            ],
            &[300.0; 3],
        );
        assert_eq!(code, 0, "{out}");
        let bench = |subject: &str, extra: &[&str], times: &[f64]| {
            let mut args = vec![
                "replay",
                "--from",
                &rec,
                "--bench",
                "--runs",
                "3",
                "--subject",
                subject,
            ];
            args.extend_from_slice(extra);
            timed_call(&args, times)
        };
        let metric = |out: &str, name: &str| -> f64 {
            let prefix = format!("OTTO_METRIC {name}=");
            out.lines()
                .find_map(|l| l.strip_prefix(prefix.as_str()))
                .unwrap()
                .parse()
                .unwrap()
        };

        let (code, out) = bench("true", &[], &[50.0; 4]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("passed: "), "{out}");
        assert!(metric(&out, "speedup") > 2.0, "{out}");
        assert!(
            out.ends_with(&format!(
                "OTTO_METRIC noise_pct={:.1}\n",
                metric(&out, "noise_pct")
            )),
            "{out}"
        );

        let (code, out) = bench("true", &["--min-speedup", "100"], &[50.0; 4]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("is below the required 100.00x"), "{out}");

        let (code, out) = bench("true", &[], &[900.0; 4]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("slower: "), "{out}");
        assert!(metric(&out, "speedup") < 0.5, "{out}");

        // Cases that do not match are never timed.
        let (code, out) = bench("echo changed", &[], &[50.0]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("bench skipped") && !out.contains("OTTO_METRIC speedup"),
            "{out}"
        );
    }

    #[test]
    fn bench_is_inconclusive_inside_a_noisy_recording() {
        let s = Scratch::new("noise");
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        assert_eq!(
            call(&[
                "record",
                "--out",
                &rec,
                "--runs",
                "3",
                "--subject",
                "true",
                &cases
            ])
            .0,
            0
        );
        // A recording whose own runs spread from 100 to 400 ms: ±150% noise.
        let path = s.path("rec/manifest.json");
        let mut manifest: Manifest =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        // (the first, cold round is left out of the median and spread).
        manifest.cases[0].wall_ms = vec![5000.0, 100.0, 200.0, 400.0];
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let (code, out) = timed_call(
            &[
                "replay",
                "--from",
                &rec,
                "--bench",
                "--runs",
                "3",
                "--subject",
                "true",
            ],
            &[100.0; 4],
        );
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("inconclusive: inside the noise band"), "{out}");
        assert!(out.contains("OTTO_METRIC noise_pct=150.0"), "{out}");
    }

    #[test]
    fn bench_with_a_baseline_checkout_times_the_original_alongside() {
        let s = Scratch::new("ab");
        let checkout = s.path("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let original = "echo ok";
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        assert_eq!(
            call(&[
                "record",
                "--out",
                &rec,
                "--runs",
                "3",
                "--subject",
                original,
                &cases
            ])
            .0,
            0
        );
        // Recorded timings that would call anything slower: only fresh rounds count.
        let path = s.path("rec/manifest.json");
        let mut manifest: Manifest =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest.cases[0].wall_ms = vec![1.0, 1.0, 1.0];
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        let (code, out) = timed_call(
            &[
                "replay",
                "--from",
                &rec,
                "--bench",
                "--runs",
                "3",
                "--subject",
                "printf 'ok\\n'",
                "--baseline",
                &checkout,
            ],
            &[50.0, 300.0, 300.0, 50.0, 300.0, 50.0, 300.0, 50.0],
        );
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("rounds in the baseline checkout, alternated"),
            "{out}"
        );
        assert!(out.contains("passed: "), "{out}");
    }

    #[test]
    fn bench_with_a_baseline_checkout_is_inconclusive_on_the_same_program() {
        let s = Scratch::new("aa");
        let checkout = s.path("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        // Alternating rounds give both sides the same median and a wide spread.
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        assert_eq!(
            call(&["record", "--out", &rec, "--subject", "true", &cases]).0,
            0
        );
        let (code, out) = timed_call(
            &[
                "replay",
                "--from",
                &rec,
                "--bench",
                "--runs",
                "3",
                "--baseline",
                &checkout,
            ],
            &[100.0, 200.0, 300.0, 100.0, 200.0, 300.0, 100.0, 200.0],
        );
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("inconclusive: inside the noise band"), "{out}");
        assert!(out.contains("rounds in the baseline checkout"), "{out}");
    }

    #[test]
    fn a_baseline_checkout_that_no_longer_matches_is_never_timed() {
        let s = Scratch::new("abmismatch");
        let checkout = s.path("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(s.0.join("checkout/out"), "edited\n").unwrap();
        let cases = s.cases(&[json!({"name": "answer", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        assert_eq!(
            call(&[
                "record",
                "--out",
                &rec,
                "--subject",
                "cat out 2>/dev/null || echo ok",
                &cases
            ])
            .0,
            0
        );
        let (code, out) = call(&[
            "replay",
            "--from",
            &rec,
            "--bench",
            "--runs",
            "2",
            "--subject",
            "echo ok",
            "--baseline",
            &checkout,
        ]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.ends_with("the baseline no longer matches the recording: answer\n"),
            "{out}"
        );
        assert!(!out.contains("OTTO_METRIC speedup"), "{out}");
    }

    #[test]
    fn a_subject_given_to_cases_that_do_not_use_it_is_refused() {
        let s = Scratch::new("subjectless");
        let cases = s.cases(&[
            json!({"name": "via-subject", "cmd": "{subject} 1"}),
            json!({"name": "fixed", "cmd": "echo original"}),
        ]);
        let rec = s.path("rec");
        assert_eq!(
            call(&["record", "--out", &rec, "--subject", "echo", &cases]).0,
            0
        );
        // A port named with --subject would never run for "fixed".
        let (code, out) = call(&["replay", "--from", &rec, "--subject", "false"]);
        assert_eq!(code, 2, "{out}");
        assert!(
            out.contains("--subject was given but case fixed does not use {subject}: it would replay the original"),
            "{out}"
        );
        assert!(!out.contains("matched"), "{out}");
        assert_eq!(call(&["replay", "--from", &rec]).0, 0);
    }

    #[test]
    fn a_missing_baseline_checkout_is_refused() {
        let s = Scratch::new("nobaseline");
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        assert_eq!(
            call(&["record", "--out", &rec, "--subject", "true", &cases]).0,
            0
        );
        let gone = s.path("gone");
        let (code, out) = call(&["replay", "--from", &rec, "--bench", "--baseline", &gone]);
        assert_eq!(code, 2, "{out}");
        assert!(
            out.contains(&format!("--baseline {gone} is not a folder")),
            "{out}"
        );
        assert!(!out.contains("OTTO_METRIC speedup"), "{out}");
    }

    #[test]
    fn a_cold_first_round_is_left_out_of_the_bench() {
        let s = Scratch::new("cold");
        let checkout = s.path("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let cases = s.cases(&[json!({"name": "work", "cmd": "{subject}"})]);
        let rec = s.path("rec");
        let (code, out) = timed_call(
            &[
                "record",
                "--out",
                &rec,
                "--runs",
                "3",
                "--subject",
                "echo ok",
                &cases,
            ],
            &[1800.0, 300.0, 300.0],
        );
        assert_eq!(code, 0, "{out}");
        let bench = |extra: &[&str], times: &[f64]| {
            let mut args = vec![
                "replay",
                "--from",
                &rec,
                "--bench",
                "--runs",
                "3",
                "--subject",
                "echo ok",
            ];
            args.extend_from_slice(extra);
            timed_call(&args, times)
        };
        // The recording's cold first round is left out.
        let (code, out) = bench(&[], &[100.0; 4]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("passed: 3.00x"), "{out}");
        assert!(out.contains("OTTO_METRIC noise_pct=0.0"), "{out}");
        assert!(!out.contains("OTTO_REPLAY_EXCLUSIONS="));
        // A cold baseline checkout is warmed by one discarded round.
        let (code, out) = bench(
            &["--baseline", &checkout],
            &[100.0, 1800.0, 300.0, 100.0, 300.0, 100.0, 300.0, 100.0],
        );
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("passed: 3.00x"), "{out}");
        assert!(out.contains("OTTO_METRIC noise_pct=0.0"), "{out}");
        let data = out
            .lines()
            .find_map(|line| line.strip_prefix("OTTO_REPLAY_EXCLUSIONS="))
            .unwrap();
        let samples: serde_json::Value = serde_json::from_str(data).unwrap();
        assert_eq!(samples["baseline_ms"], json!([1800.0, 300.0, 300.0, 300.0]));
        assert_eq!(samples["candidate_ms"], json!([100.0, 100.0, 100.0, 100.0]));
        assert_eq!(samples["excluded"][0][0], 0);
    }

    #[test]
    fn a_python_harness_leaves_no_bytecode_and_extra_files_are_refused() {
        if Command::new("python3").arg("-c").arg("").status().is_err() {
            eprintln!("skipped: no python3");
            return;
        }
        let s = Scratch::new("pyc");
        std::fs::create_dir_all(s.0.join("harness")).unwrap();
        std::fs::write(
            s.0.join("harness/helper.py"),
            "def f(x): return x.upper()\n",
        )
        .unwrap();
        std::fs::write(
            s.0.join("harness/h.py"),
            "import sys, helper\nprint(helper.f(sys.argv[1]))\n",
        )
        .unwrap();
        let cases =
            s.cases(&[json!({"name": "unit", "cmd": "python3 {recording}/harness/h.py abc"})]);
        let rec = s.path("rec");
        let (code, out) = call(&["record", "--out", &rec, &cases]);
        assert_eq!(code, 0, "{out}");
        // Copied without its mtimes, as the daemon keeps it, then replayed twice.
        let kept = s.path("kept copy");
        assert!(Command::new("cp")
            .args(["-R", &rec, &kept])
            .status()
            .unwrap()
            .success());
        for _ in 0..2 {
            let (code, out) = call(&["replay", "--from", &kept]);
            assert_eq!(code, 0, "{out}");
        }
        assert!(!s.0.join("rec/harness/__pycache__").exists());
        assert!(!s.0.join("kept copy/harness/__pycache__").exists());
        // An extra file (one that would shadow a module) is still refused.
        std::fs::write(s.0.join("kept copy/harness/json.py"), "\n").unwrap();
        let (code, out) = call(&["replay", "--from", &kept]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("the recording was modified"), "{out}");
    }

    #[test]
    fn a_detached_process_holding_the_output_cannot_outlast_the_timeout() {
        if Command::new("perl").arg("-e").arg("1").status().is_err() {
            eprintln!("skipped: no perl");
            return;
        }
        let s = Scratch::new("setsid");
        let cmd = "perl -MPOSIX -e 'fork and exit; POSIX::setsid(); sleep 10'; echo hi";
        let cases = s.cases(&[json!({"name": "detached", "cmd": cmd, "timeout_secs": 1})]);
        let started = Instant::now();
        let (code, out) = call(&["record", "--out", &s.path("rec"), &cases]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("unstable detached: timed out after 1s"),
            "{out}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "waited for the detached process"
        );
    }

    #[test]
    fn verdicts() {
        assert!(verdict(1.5, 10.0, 1.0).0);
        assert!(verdict(1.05, 10.0, 1.0).1.starts_with("inconclusive"));
        assert!(verdict(0.95, 10.0, 1.0).1.starts_with("inconclusive"));
        assert!(verdict(0.8, 10.0, 1.0).1.starts_with("slower"));
        assert!(verdict(1.5, 10.0, 2.0)
            .1
            .contains("below the required 2.00x"));
        assert!(
            verdict(1.0, 0.0, 1.0).0,
            "not slower, no noise: passes the 1.0 default"
        );
        assert!(verdict(0.99, 0.0, 1.0).1.starts_with("slower"));
    }

    #[test]
    fn a_bad_cases_file_or_bad_arguments_are_refused() {
        let s = Scratch::new("bad");
        let rec = s.path("rec");
        let refused = |cases: &str, why: &str| {
            let path = s.path("cases.jsonl");
            std::fs::write(&path, cases).unwrap();
            let (code, out) = call(&["record", "--out", &rec, &path]);
            assert_eq!(code, 2, "{out}");
            assert!(out.contains(why), "{why}: {out}");
        };
        refused("", "no cases");
        refused("\n  \n", "no cases");
        refused(
            "{\"name\": \"a\", \"cmd\": \"true\"}\nnot json\n",
            "line 2:",
        );
        refused(
            "{\"name\": \"a\", \"cmd\": \"true\"}\n{\"name\": \"a\", \"cmd\": \"false\"}\n",
            "duplicate case name \"a\"",
        );
        refused(
            "{\"name\": \"a\", \"cmd\": \"true\", \"timeout\": 3}\n",
            "unknown field",
        );
        refused(
            "{\"name\": \"a\", \"cmd\": \"true\", \"timeout_secs\": 0}\n",
            "timeout_secs must be",
        );
        refused(
            "{\"name\": \"a\", \"cmd\": \"true\", \"timeout_secs\": 1e20}\n",
            "timeout_secs must be",
        );
        refused(
            "{\"name\": \"a\", \"cmd\": \"{subject}\"}\n",
            "pass --subject",
        );
        refused("{\"name\": \"\", \"cmd\": \"true\"}\n", "must not be empty");

        for args in [
            &["record", "--out", &rec][..],
            &["record", &s.path("cases.jsonl")],
            &["replay"],
            &["replay", "--from", &s.path("missing")],
            &["replay", "--from", &rec, "--runs", "0"],
            &["replay", "--from", &rec, "--frobnicate"],
            &["nope"],
            &[],
        ] {
            let (code, out) = call(args);
            assert_eq!(code, 2, "{args:?}: {out}");
            assert!(out.contains("usage: ottod cases"), "{args:?}: {out}");
        }
    }
}
