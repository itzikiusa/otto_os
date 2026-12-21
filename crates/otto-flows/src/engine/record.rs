//! The Record step: before anything changes, an agent writes cases for the
//! behaviour that must not change and runs `ottod cases record` on them in a
//! checkout of the baseline. The daemon keeps the recording with the run and
//! adds the standing replay checks (source `record`), so the recording, not
//! an agent's word, decides whether behaviour is unchanged.

use std::path::{Path, PathBuf};

use otto_core::Result;
use serde_json::Value;

use super::Stage;
use super::agents::Call;
use super::review::command_argv;
use super::verify::metric_value;
use crate::executor::ObservedCommand;
use crate::service::checkpoint;
use crate::token_opt::clip;
use crate::types::*;

/// The Record step's key: a Scan step the engine runs as [`Stage::record`].
pub(crate) const RECORD_STEP: &str = "record_cases";
/// Checkpoint key holding the [`ReplayBaselineFingerprint`] locked by Record.
pub(crate) const REPLAY_BASELINE_KEY: &str = "record-replay-baseline";
/// Checkpoint key holding the held-out behavioral suite's [`ReplayBaselineFingerprint`].
pub(crate) const HELD_OUT_BASELINE_KEY: &str = "record-held-out-baseline";
/// Subfolder under run recording storage holding the withheld behavioral suite
/// (kept strictly outside worker worktrees and prompts).
pub(crate) const HELD_OUT_SUBDIR: &str = "held-out";
/// The recorder's folder in its checkout: `cases.jsonl` and `recording/`.
const FOLDER: &str = ".otto-flow-recording";

/// Confirm a kept recording directory on disk and the starting Git baseline
/// tree still match `expected` byte-for-byte. Shared by verification and
/// pull-request claim revalidation (OT-06.01).
pub(crate) async fn verify_recording_dir_against_fingerprint(
    target: &Path,
    cases_file: &str,
    current_base: Option<&str>,
    expected: &ReplayBaselineFingerprint,
) -> std::result::Result<(), String> {
    let Some(current_base) = current_base else {
        return Err("the starting Git baseline revision is unavailable".into());
    };
    if current_base != expected.baseline_revision {
        return Err(format!(
            "the starting baseline revision changed (expected {}, got {current_base})",
            expected.baseline_revision
        ));
    }
    let manifest = tokio::fs::read(target.join("recording").join("manifest.json"))
        .await
        .map_err(|_| "the kept replay manifest is missing".to_string())?;
    let manifest_sha = sha256_hex(&manifest);
    if manifest_sha != expected.manifest_digest {
        return Err(format!(
            "the kept replay manifest was modified (expected {}, got {manifest_sha})",
            expected.manifest_digest
        ));
    }
    if let Some(expected_cases) = expected.cases_digest.as_deref() {
        let cases = tokio::fs::read(target.join(cases_file))
            .await
            .map_err(|_| format!("the kept replay {cases_file} file is missing"))?;
        let cases_sha = sha256_hex(&cases);
        if cases_sha != expected_cases {
            return Err(format!(
                "the kept replay {cases_file} was modified (expected {expected_cases}, got {cases_sha})"
            ));
        }
    }
    Ok(())
}

impl Stage<'_> {
    /// Record, keep the recording and add its checks; the summary says what
    /// was recorded or why the run goes on without a replay check.
    pub(super) async fn record(&self) -> Result<Option<String>> {
        if let Some(done) = self.prior("record-result").await? {
            return Ok(Some(serde_json::from_value(done)?));
        }
        let Some(stamp) = self.repo.baseline().filter(|_| !self.run.config.read_only) else {
            return Ok(Some(
                "No replay check: recording needs a Git checkout of the starting tree and a flow that may run commands.".into(),
            ));
        };
        let path = self.original();
        self.ready_checkout(&path, self.workspace(&path, &stamp))
            .await?;
        let cwd = self.subdir(&path);
        let bench = self.run.config.speedup_target.is_some()
            || crate::presets::category(&self.run.preset_id) == PresetCategory::Performance;
        let ottod = self.service.ottod.to_string_lossy();
        let prompt = record_prompt(&ottod, bench);
        let call = Call::new(AgentRole::Scanner, "record", &prompt)
            .gate(Some(&cwd))
            .write()
            .heavy(bench);
        let Some(receipt) = self.call(call).await? else {
            return Ok(None);
        };
        let report = &receipt.report;
        let subject = (report.replay_subject.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let kept = match self.recorded(&cwd, &receipt.commands) {
            // Without it the replay would run the original, which a port keeps.
            Ok(_) if self.run.preset_id == crate::presets::PORT_PRESET && subject.is_none() => {
                Err("a port needs the command that will run it (replay_subject)".into())
            }
            Ok((cases, digest)) => (self.keep(&cwd, &digest).await)
                .map(|(listed, cases_digest)| (cases, digest, listed, cases_digest)),
            Err(why) => Err(why),
        };
        let mut checks = Vec::new();
        let mut baseline_fp: Option<ReplayBaselineFingerprint> = None;
        let mut held_out_fp: Option<ReplayBaselineFingerprint> = None;
        let note = match kept {
            Err(why) => format!("No replay check: {why}. The flow goes on without one."),
            Ok((cases, digest, listed, cases_digest)) => {
                let from = self.service.recording(&self.run.id).join("recording");
                let replay = replay_command(&ottod, &from, &digest, subject);
                checks.push(replay_check(cases, &replay));
                if bench {
                    checks.push(speedup_check(
                        &replay,
                        &cwd,
                        self.run
                            .config
                            .speedup_target
                            .or_else(|| speedup_target(report.speedup_target.as_ref())),
                    ));
                }
                baseline_fp = Some(ReplayBaselineFingerprint {
                    manifest_digest: digest,
                    baseline_revision: stamp.clone(),
                    cases_digest,
                });
                // Optional withheld behavioral suite: kept outside worker
                // worktrees and reserved for the final integrated revision.
                if let Ok((ho_cases, ho_digest)) =
                    self.recorded_at(&cwd, &receipt.commands, "held-out-recording")
                    && let Ok((_, ho_cases_digest)) = self.keep_held_out(&cwd, &ho_digest).await
                {
                    let ho_from = self
                        .service
                        .recording(&self.run.id)
                        .join(HELD_OUT_SUBDIR)
                        .join("recording");
                    let ho_replay = replay_command(&ottod, &ho_from, &ho_digest, subject);
                    checks.push(held_out_replay_check(ho_cases, &ho_replay));
                    held_out_fp = Some(ReplayBaselineFingerprint {
                        manifest_digest: ho_digest,
                        baseline_revision: stamp.clone(),
                        cases_digest: ho_cases_digest,
                    });
                }
                format!(
                    "Recorded {cases} cases: {listed}. Standing checks every change must pass: {}.",
                    (checks.iter())
                        .filter(|c| !c.held_out)
                        .map(|c| format!(
                            "{} (`{}`)",
                            c.title,
                            c.command.as_deref().unwrap_or_default()
                        ))
                        .collect::<Vec<_>>()
                        .join("; ")
                )
            }
        };
        let summary = format!("{}\n\n{note}", report.summary.trim())
            .trim()
            .to_string();
        // The speedup check times the original in this checkout, so a timed
        // run keeps it; the run's worktree cleanup removes it when the run ends.
        let timed = checks.iter().any(|c| c.kind == CheckKind::Metric);
        let key = self.key("record-result");
        let saved = (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                for mut check in checks {
                    check.seq = snap.checks.iter().map(|c| c.seq).max().unwrap_or(0) + 1;
                    check.run_id.clone_from(&snap.run.id);
                    check.rounds_allowed = snap.run.config.verify_fix_rounds;
                    snap.checks.push(check);
                }
                if let Some(fp) = &baseline_fp {
                    checkpoint(out, REPLAY_BASELINE_KEY, fp);
                }
                if let Some(fp) = &held_out_fp {
                    checkpoint(out, HELD_OUT_BASELINE_KEY, fp);
                }
                checkpoint(out, &key, &summary);
                Ok(true)
            })
            .await?;
        if !saved {
            return Ok(None);
        }
        if !timed {
            self.remove_workspace(&path).await;
        }
        Ok(Some(summary))
    }

    /// The recorder's checkout of the starting tree, which the speedup check
    /// times as the original.
    fn original(&self) -> PathBuf {
        (self.service.worktrees.join(&self.run.id)).join(format!("scan-{RECORD_STEP}-0"))
    }

    /// Whether the recorder's original baseline checkout currently exists on disk.
    pub(super) fn original_exists(&self) -> bool {
        self.original().exists()
    }

    /// Whether the original's checkout is gone or its tracked files differ
    /// from the starting tree, so a speedup against it proves nothing.
    pub(super) async fn original_changed(&self) -> bool {
        let Some(stamp) = self.repo.baseline() else {
            return true;
        };
        (self.tracked_changed(&self.original(), &stamp).await).unwrap_or(true)
    }

    /// The locked replay baseline fingerprint for this run, if Record kept a recording.
    pub(super) async fn replay_baseline_fingerprint(
        &self,
    ) -> Result<Option<ReplayBaselineFingerprint>> {
        if let Some(value) = self
            .service
            .store
            .checkpoint(&self.run.id, REPLAY_BASELINE_KEY)
            .await?
        {
            return Ok(Some(serde_json::from_value(value)?));
        }
        // Fallback for recordings created before `REPLAY_BASELINE_KEY` was persisted.
        let target = self.service.recording(&self.run.id);
        let Ok(manifest) = tokio::fs::read(target.join("recording").join("manifest.json")).await
        else {
            return Ok(None);
        };
        let Some(baseline_revision) = self.repo.baseline() else {
            return Ok(None);
        };
        let cases_digest = tokio::fs::read(target.join("cases.jsonl"))
            .await
            .ok()
            .map(|b| sha256_hex(&b));
        Ok(Some(ReplayBaselineFingerprint {
            manifest_digest: sha256_hex(&manifest),
            baseline_revision,
            cases_digest,
        }))
    }

    /// Confirm the kept recording on disk and the starting baseline tree still
    /// match `expected` byte-for-byte.
    pub(super) async fn verify_replay_baseline(
        &self,
        expected: &ReplayBaselineFingerprint,
    ) -> std::result::Result<(), String> {
        let current_base = self.repo.baseline();
        let target = self.service.recording(&self.run.id);
        verify_recording_dir_against_fingerprint(
            &target,
            "cases.jsonl",
            current_base.as_deref(),
            expected,
        )
        .await
    }

    /// The locked held-out replay baseline fingerprint for this run, if kept.
    pub(super) async fn held_out_baseline_fingerprint(
        &self,
    ) -> Result<Option<ReplayBaselineFingerprint>> {
        if let Some(value) = self
            .service
            .store
            .checkpoint(&self.run.id, HELD_OUT_BASELINE_KEY)
            .await?
        {
            return Ok(Some(serde_json::from_value(value)?));
        }
        let target = self.service.recording(&self.run.id).join(HELD_OUT_SUBDIR);
        let Ok(manifest) = tokio::fs::read(target.join("recording").join("manifest.json")).await
        else {
            return Ok(None);
        };
        let Some(baseline_revision) = self.repo.baseline() else {
            return Ok(None);
        };
        let cases_digest = tokio::fs::read(target.join("held-out.jsonl"))
            .await
            .ok()
            .map(|b| sha256_hex(&b));
        Ok(Some(ReplayBaselineFingerprint {
            manifest_digest: sha256_hex(&manifest),
            baseline_revision,
            cases_digest,
        }))
    }

    /// Confirm the kept held-out recording on disk and starting baseline tree
    /// still match `expected` byte-for-byte.
    pub(super) async fn verify_held_out_baseline(
        &self,
        expected: &ReplayBaselineFingerprint,
    ) -> std::result::Result<(), String> {
        let Some(current_base) = self.repo.baseline() else {
            return Err("the starting Git baseline revision is unavailable".into());
        };
        if current_base != expected.baseline_revision {
            return Err(format!(
                "the starting baseline revision changed (expected {}, got {current_base})",
                expected.baseline_revision
            ));
        }
        let target = self.service.recording(&self.run.id).join(HELD_OUT_SUBDIR);
        let manifest = tokio::fs::read(target.join("recording").join("manifest.json"))
            .await
            .map_err(|_| "the kept held-out manifest is missing".to_string())?;
        let manifest_sha = sha256_hex(&manifest);
        if manifest_sha != expected.manifest_digest {
            return Err(format!(
                "the kept held-out manifest was modified (expected {}, got {manifest_sha})",
                expected.manifest_digest
            ));
        }
        if let Some(expected_cases) = expected.cases_digest.as_deref() {
            let cases = tokio::fs::read(target.join("held-out.jsonl"))
                .await
                .map_err(|_| "the kept held-out.jsonl file is missing".to_string())?;
            let cases_sha = sha256_hex(&cases);
            if cases_sha != expected_cases {
                return Err(format!(
                    "the kept held-out.jsonl was modified (expected {expected_cases}, got {cases_sha})"
                ));
            }
        }
        Ok(())
    }

    /// How many cases the record command the daemon saw recorded and the
    /// digest it printed, or why there is no recording to keep.
    fn recorded(
        &self,
        cwd: &Path,
        commands: &[ObservedCommand],
    ) -> std::result::Result<(u64, String), String> {
        self.recorded_at(cwd, commands, "recording")
    }

    fn recorded_at(
        &self,
        cwd: &Path,
        commands: &[ObservedCommand],
        out_subdir: &str,
    ) -> std::result::Result<(u64, String), String> {
        let ottod = self.service.ottod.to_string_lossy();
        let out = cwd.join(FOLDER).join(out_subdir);
        let ran = commands.iter().rev().find(|c| {
            command_argv(&c.command).is_some_and(|argv| {
                argv.get(..3) == Some(&[ottod.to_string(), "cases".into(), "record".into()])
                    && argv
                        .windows(2)
                        .any(|w| w[0] == "--out" && cwd.join(&w[1]) == out)
            })
        });
        let Some(ran) = ran else {
            return Err(format!(
                "the record command ({} cases record --out {FOLDER}/{out_subdir} …) was not run",
                shell_word(&ottod)
            ));
        };
        if !ran.passed {
            return Err(match ran.exit_code {
                Some(code) => format!("the record command failed (exit {code})"),
                None => "the record command failed".into(),
            });
        }
        let tail = ran.output_tail.as_deref().unwrap_or_default();
        let Some(cases) = metric_value(tail, "cases_recorded").filter(|n| *n >= 1.0) else {
            return Err("the record command reported no recorded cases".into());
        };
        let Some(digest) = tail.lines().find_map(|l| l.strip_prefix("digest ")) else {
            return Err("the record command printed no digest".into());
        };
        Ok((cases as u64, digest.trim().to_string()))
    }

    async fn keep_held_out(
        &self,
        cwd: &Path,
        digest: &str,
    ) -> std::result::Result<(String, Option<String>), String> {
        let src_dir = cwd.join(FOLDER).join("held-out-recording");
        if !(tokio::fs::symlink_metadata(&src_dir).await).is_ok_and(|m| m.is_dir()) {
            return Err(format!("{FOLDER}/held-out-recording is not a folder"));
        }
        let target = self.service.recording(&self.run.id).join(HELD_OUT_SUBDIR);
        let _ = tokio::fs::remove_dir_all(&target).await;
        let kept = async {
            copy_tree(&src_dir, &target.join("recording"))
                .await
                .map_err(|e| format!("the held-out recording could not be kept ({e})"))?;
            let src_cases = cwd.join(FOLDER).join("held-out.jsonl");
            if tokio::fs::symlink_metadata(&src_cases)
                .await
                .is_ok_and(|m| m.is_file())
            {
                let _ = tokio::fs::copy(&src_cases, target.join("held-out.jsonl")).await;
            }
            let manifest = tokio::fs::read(target.join("recording").join("manifest.json"))
                .await
                .map_err(|_| {
                    format!("{FOLDER}/held-out-recording/manifest.json was not written")
                })?;
            let sha = sha256_hex(&manifest);
            if sha != digest {
                return Err("the held-out recording changed after the record command ran".into());
            }
            let cases_digest = tokio::fs::read(target.join("held-out.jsonl"))
                .await
                .ok()
                .map(|b| sha256_hex(&b));
            Ok((listed(&manifest), cases_digest))
        }
        .await;
        if kept.is_err() {
            let _ = tokio::fs::remove_dir_all(&target).await;
        }
        kept
    }

    /// Copy the recorder's folder out of the checkout into run storage when
    /// its manifest is the one the record command printed `digest` for, and
    /// list the cases it replays along with the cases.jsonl digest. Nothing
    /// stays kept on failure.
    async fn keep(
        &self,
        cwd: &Path,
        digest: &str,
    ) -> std::result::Result<(String, Option<String>), String> {
        let folder = cwd.join(FOLDER);
        // The daemon would copy what a symlink points at, such as folders
        // the sandbox hides from agents, into storage they can read.
        if !(tokio::fs::symlink_metadata(&folder).await).is_ok_and(|m| m.is_dir()) {
            return Err(format!("{FOLDER} is not a folder"));
        }
        let target = self.service.recording(&self.run.id);
        let _ = tokio::fs::remove_dir_all(&target).await;
        let kept = async {
            copy_tree(&folder, &target)
                .await
                .map_err(|e| format!("the recording could not be kept ({e})"))?;
            let manifest = tokio::fs::read(target.join("recording").join("manifest.json"))
                .await
                .map_err(|_| format!("{FOLDER}/recording/manifest.json was not written"))?;
            let sha = sha256_hex(&manifest);
            if sha != digest {
                return Err("the recording changed after the record command ran".into());
            }
            let cases_digest = tokio::fs::read(target.join("cases.jsonl"))
                .await
                .ok()
                .map(|b| sha256_hex(&b));
            Ok((listed(&manifest), cases_digest))
        }
        .await;
        if kept.is_err() {
            let _ = tokio::fs::remove_dir_all(&target).await;
        }
        kept
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The recorder's instructions, with the exact command it runs.
fn record_prompt(ottod: &str, bench: bool) -> String {
    let (runs, timing) = if bench {
        (
            " --runs 5",
            " Include the hot paths the change must speed up, with inputs large enough to time; the recording is benched against the change. The whole case set is timed, so cases that merely start the program dilute the measured speedup: the hot-path cases must dominate the total time.",
        )
    } else {
        ("", "")
    };
    format!(
        "RECORD BEHAVIOUR BEFORE THE CHANGE. Write your files only inside {FOLDER}/ in your working directory and change no tracked source file; building the program is fine.\n\
         1. From the plan above, choose the entry points whose behaviour must not change.{timing}\n\
         2. Write {FOLDER}/cases.jsonl, one JSON object per line: {{\"name\": unique, \"cmd\": shell command, \"stdin\"?: string, \"timeout_secs\"?: number, \"compare_stderr\"?: bool}}. Cover normal, edge and error inputs. Each case runs as sh -c <cmd> in the working directory (the checkout root), not in {FOLDER}/, and must be deterministic (no clocks, random values, absolute temporary paths or network) and fast, and exercise the code through a process boundary: the program's CLI, a test runner invocation, a small harness script that calls the unit on listed inputs and prints the results, or an HTTP call to a service the case starts. Record results that stay the same when tests are added (a test runner's exit code and the failures it prints), never output that lists the tests themselves: a verbose listing breaks the replay as soon as a test is added. Every case must work from a fresh checkout of the tree with nothing built: when the program has to be built, the subject or the case builds it, e.g. `go run .`, `cargo run -q --release --` or a launcher script that builds first. Write `{{subject}}` in cmd where the program under test is invoked; it stands for the --subject value. Helper scripts go in {FOLDER}/harness/ (the record command copies them into the recording) and cases call them as {{recording}}/harness/<file>, unquoted: Otto quotes the folder.\n\
         3. Run exactly: {} cases record --out {FOLDER}/recording{runs} {FOLDER}/cases.jsonl (add --subject '<the command that runs the program now>' after --out when cases use {{subject}}). Run it on its own, as one command with nothing before or after it (no &&, ;, cd, heredoc or script around it): Otto accepts the recording only from a record command it sees run alone. It must exit 0 and print OTTO_METRIC cases_recorded=<n>; fix the cases until it does. A case it reports unstable is left out of replay: make it deterministic or drop it.\n\
         Return {{summary, cases: the number recorded, subject: the command that runs the original, replay_subject: only when the result will be run by a different command than the original (a port to another language) the command that will run it, else null, speedup_target: the speedup the request asks for as a number, else null}}. \
         When nothing can be recorded through a process boundary, run nothing and say why in summary; the flow goes on without a replay check.",
        shell_word(ottod)
    )
}

/// What builders and fixers are told with a replay command.
const OTTOS: &str = "The recording belongs to Otto: never edit or re-record it; a case that is wrong or missing is reported, not changed.";

/// The command that replays the recording at `from` (locked to `digest`)
/// against the current tree, or against `subject` (a port's command).
pub(crate) fn replay_command(
    ottod: &str,
    from: &Path,
    digest: &str,
    subject: Option<&str>,
) -> String {
    let mut command = format!(
        "{} cases replay --from {} --digest {digest}",
        shell_word(ottod),
        shell_word(&from.to_string_lossy())
    );
    if let Some(subject) = subject.map(str::trim).filter(|s| !s.is_empty()) {
        use std::fmt::Write as _;
        let _ = write!(command, " --subject {}", shell_word(subject));
    }
    command
}

/// `value` as one single-quoted shell word.
pub(crate) fn shell_word(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn replay_check(cases: u64, command: &str) -> ThreadFlowCheck {
    row(PresetCheck {
        title: format!("Behaviour matches the recording ({cases} cases)"),
        detail: "Every stable case recorded from the code before the change gives the same exit code and output now. The recording is locked by its digest.".into(),
        kind: CheckKind::Command,
        priority: CheckPriority::High,
        command: Some(command.into()),
        how: format!("Run the command verbatim from the flow folder; it prints each mismatch and exits 0 only when every case matches. {OTTOS}"),
        expect: format!("matched {cases} of {cases} cases"),
        metric: None,
        requests: Vec::new(),
        method: Some(CheckMethod::Runtime),
        held_out: false,
    })
}

/// An independent held-out behavioral replay check, kept strictly outside
/// builder prompts and worktrees and executed only on the final integrated revision.
pub(crate) fn held_out_replay_check(cases: u64, command: &str) -> ThreadFlowCheck {
    row(PresetCheck {
        title: format!("Held-out behavioural suite matches ({cases} cases)"),
        detail: "Independent behavioral checks withheld from workers and verified only on the final integrated revision.".into(),
        kind: CheckKind::Command,
        priority: CheckPriority::High,
        command: Some(command.into()),
        how: format!("Run the command verbatim on the final integrated revision only. {OTTOS}"),
        expect: format!("matched {cases} of {cases} cases"),
        metric: None,
        requests: Vec::new(),
        method: Some(CheckMethod::Runtime),
        held_out: true,
    })
}

/// The speedup check: the replay timed against the original in `baseline`,
/// the recorder's checkout of the starting tree.
pub(super) fn speedup_check(replay: &str, baseline: &Path, target: Option<f64>) -> ThreadFlowCheck {
    let (title, flag) = match target {
        Some(t) => (
            format!("At least {t}x faster than the recording"),
            format!(" --min-speedup {t}"),
        ),
        None => (
            "Faster than the recording, beyond its noise".to_string(),
            String::new(),
        ),
    };
    row(PresetCheck {
        title,
        detail: "The recorded cases still match, and timed in the same session against the original in its checkout of the starting tree, the change's median beats the original's by more than the noise between the original's own runs.".into(),
        kind: CheckKind::Metric,
        priority: CheckPriority::High,
        command: Some(format!(
            "{replay} --bench{flag} --baseline {}",
            shell_word(&baseline.to_string_lossy())
        )),
        how: format!("Run the command verbatim from the flow folder on a quiet machine. {OTTOS}"),
        expect: "OTTO_METRIC speedup above the target and the noise band".into(),
        metric: Some(CheckMetric {
            name: "speedup".into(),
            baseline: Some(1.0),
            target: target.unwrap_or(1.0),
            unit: "x".into(),
            direction: MetricDirection::Higher,
            best: None,
        }),
        requests: Vec::new(),
        method: Some(CheckMethod::Runtime),
        held_out: false,
    })
}

/// A record check; its run, order and rounds are set when it is stored.
fn row(check: PresetCheck) -> ThreadFlowCheck {
    let mut row = check.row("", 0, 0);
    row.source = "record".into();
    row
}

/// The speedup the request asks for, when it names one above 1.
fn speedup_target(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let n = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().trim_end_matches('x').parse().ok())?;
    (n.is_finite() && n > 1.0).then_some(n)
}

/// The cases the replay runs (the stable ones), clipped: names and commands.
fn listed(manifest: &[u8]) -> String {
    use std::fmt::Write as _;
    const SHOWN: usize = 20;
    let manifest: Value = serde_json::from_slice(manifest).unwrap_or_default();
    let mut list = String::with_capacity(256);
    let mut total_stable = 0usize;
    for c in manifest["cases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["stable"] == true)
    {
        if total_stable < SHOWN {
            if total_stable > 0 {
                list.push_str("; ");
            }
            let (name, cmd) = (c["name"].as_str(), c["cmd"].as_str());
            let _ = write!(
                list,
                "{} (`{}`)",
                clip(name.unwrap_or_default(), 60),
                clip(cmd.unwrap_or_default(), 120)
            );
        }
        total_stable += 1;
    }
    if total_stable > SHOWN {
        let _ = write!(list, "; and {} more", total_stable - SHOWN);
    }
    list
}

/// Copy the regular files and folders under `from` (never a symlink).
async fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(to).await?;
    let mut entries = tokio::fs::read_dir(from).await?;
    while let Some(entry) = entries.next_entry().await? {
        let kind = entry.file_type().await?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            Box::pin(copy_tree(&entry.path(), &target)).await?;
        } else if kind.is_file() {
            tokio::fs::copy(entry.path(), target).await?;
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct ReplayManifest {
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    cases: Vec<ReplayManifestCase>,
}

#[derive(serde::Deserialize)]
struct ReplayManifestCase {
    name: String,
    cmd: String,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    timeout_secs: Option<f64>,
    #[serde(default)]
    stable: bool,
    #[serde(default)]
    unstable_reason: Option<String>,
    #[serde(default)]
    wall_ms: Vec<f64>,
}

fn expand_replay_cmd(cmd: &str, subject: Option<&str>, recording_dir: &Path) -> String {
    let rec = shell_word(&recording_dir.to_string_lossy());
    let s = cmd.replace("{recording}", &rec);
    match subject {
        Some(sub) => s.replace("{subject}", sub),
        None => s,
    }
}

fn flag_value_in_cmd(cmd: &str, flag: &str) -> Option<String> {
    let argv = command_argv(cmd)?;
    for pair in argv.windows(2) {
        if pair[0] == flag {
            return Some(pair[1].clone());
        }
    }
    let eq = format!("{flag}=");
    argv.into_iter()
        .find_map(|tok| tok.strip_prefix(&eq).map(str::to_string))
}

async fn time_case_cmd(
    cmd: &str,
    stdin_data: Option<&str>,
    cwd: &Path,
    timeout_secs: f64,
) -> Option<f64> {
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    let started = std::time::Instant::now();
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(if stdin_data.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    if let Some(input) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(input.as_bytes()).await;
    }
    let dur = std::time::Duration::from_secs_f64(timeout_secs.clamp(0.5, 15.0));
    let status = tokio::time::timeout(dur, child.wait()).await.ok()?.ok()?;
    let _ = status;
    Some(started.elapsed().as_secs_f64() * 1000.0)
}

async fn time_round(cases: &[&ReplayManifestCase], cmds: &[String], cwd: &Path) -> Option<f64> {
    let mut total_ms = 0.0;
    for (case, cmd) in cases.iter().zip(cmds.iter()) {
        let timeout = case.timeout_secs.unwrap_or(10.0);
        total_ms += time_case_cmd(cmd, case.stdin.as_deref(), cwd, timeout).await?;
    }
    Some(total_ms.max(0.01))
}

impl Stage<'_> {
    /// OT-06.15: Collect real included and excluded replay timings and reasons
    /// for a `record` speedup check (`engine/record.rs:589`). Uses structured
    /// `OTTO_REPLAY_EXCLUSIONS=` from command output when the replay producer
    /// emits it directly, and otherwise executes the recorded manifest rounds
    /// (including discarded warmup round 0 and any excluded unstable cases) so
    /// the report always receives real exclusion impact data.
    pub(super) async fn collect_replay_exclusion_impact(
        &self,
        candidate_dir: &Path,
        check: &ThreadFlowCheck,
        output_tail: &str,
        target_speedup: Option<f64>,
    ) -> Option<crate::insights::ReplayExclusionImpact> {
        if let Some(parsed) =
            crate::insights::extract_replay_exclusions_from_output(output_tail, target_speedup)
        {
            return Some(parsed);
        }
        if check.source != "record" || check.kind != CheckKind::Metric {
            return None;
        }
        let rec_dir = self.service.recording(&self.run.id).join("recording");
        let manifest_bytes = tokio::fs::read(rec_dir.join("manifest.json")).await.ok()?;
        let manifest: ReplayManifest = serde_json::from_slice(&manifest_bytes).ok()?;
        let stable: Vec<&ReplayManifestCase> = manifest.cases.iter().filter(|c| c.stable).collect();
        if stable.is_empty() {
            return None;
        }
        let unstable: Vec<&ReplayManifestCase> =
            manifest.cases.iter().filter(|c| !c.stable).collect();

        let check_cmd = check.command.as_deref().unwrap_or_default();
        let cand_subject =
            flag_value_in_cmd(check_cmd, "--subject").or_else(|| manifest.subject.clone());
        let runs: usize = flag_value_in_cmd(check_cmd, "--runs")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(3)
            .clamp(2, 5);

        let base_cmds: Vec<String> = stable
            .iter()
            .map(|c| expand_replay_cmd(&c.cmd, manifest.subject.as_deref(), &rec_dir))
            .collect();
        let cand_cmds: Vec<String> = stable
            .iter()
            .map(|c| expand_replay_cmd(&c.cmd, cand_subject.as_deref(), &rec_dir))
            .collect();

        let baseline_dir = self
            .original_exists()
            .then(|| self.subdir(&self.original()));
        let mut baseline_ms = Vec::new();
        let mut candidate_ms = Vec::new();
        let mut excluded: Vec<(usize, String)> = Vec::new();

        if let Some(base_dir) = baseline_dir.as_deref() {
            // Same-session A/B mirroring `ottod cases replay --bench --baseline`:
            // round 0 is the discarded warm-up round; rounds 1..=runs are included.
            for r in 0..=runs {
                let b_ms = time_round(&stable, &base_cmds, base_dir).await?;
                let c_ms = time_round(&stable, &cand_cmds, candidate_dir).await?;
                let idx = baseline_ms.len();
                baseline_ms.push(b_ms);
                candidate_ms.push(c_ms);
                if r == 0 {
                    excluded.push((idx, "warmup round 0 discarded by replay bench".into()));
                }
            }
        } else {
            // Recorded-runs mode mirroring `ottod cases replay --bench` without `--baseline`:
            // cold first recorded run is excluded when 3+ recorded runs exist.
            let recorded_runs = stable.iter().map(|c| c.wall_ms.len()).min().unwrap_or(0);
            if recorded_runs == 0 {
                return None;
            }
            let drop_first = recorded_runs >= 3;
            for r in 0..recorded_runs {
                let b_ms: f64 = stable.iter().map(|c| c.wall_ms[r]).sum::<f64>().max(0.01);
                let c_ms = time_round(&stable, &cand_cmds, candidate_dir).await?;
                let idx = baseline_ms.len();
                baseline_ms.push(b_ms);
                candidate_ms.push(c_ms);
                if drop_first && r == 0 {
                    excluded.push((
                        idx,
                        "cold first recorded run excluded (recorded_runs >= 3)".into(),
                    ));
                }
            }
        }

        // Also capture any unstable cases excluded by replay so their impact is quantified.
        for u in unstable {
            let b_ms = if let Some(base_dir) = baseline_dir.as_deref() {
                let b_cmd = expand_replay_cmd(&u.cmd, manifest.subject.as_deref(), &rec_dir);
                time_case_cmd(
                    &b_cmd,
                    u.stdin.as_deref(),
                    base_dir,
                    u.timeout_secs.unwrap_or(10.0),
                )
                .await
                .unwrap_or_else(|| u.wall_ms.first().copied().unwrap_or(1.0).max(0.01))
            } else {
                u.wall_ms.first().copied().unwrap_or(1.0).max(0.01)
            };
            let c_cmd = expand_replay_cmd(&u.cmd, cand_subject.as_deref(), &rec_dir);
            if let Some(c_ms) = time_case_cmd(
                &c_cmd,
                u.stdin.as_deref(),
                candidate_dir,
                u.timeout_secs.unwrap_or(10.0),
            )
            .await
            {
                let idx = baseline_ms.len();
                baseline_ms.push(b_ms.max(0.01));
                candidate_ms.push(c_ms.max(0.01));
                let why = u
                    .unstable_reason
                    .as_deref()
                    .unwrap_or("nondeterministic output");
                excluded.push((
                    idx,
                    format!("unstable case '{}' excluded from replay ({why})", u.name),
                ));
            }
        }

        if baseline_ms.is_empty() {
            return None;
        }
        Some(crate::insights::quantify_replay_exclusions(
            &baseline_ms,
            &candidate_ms,
            &excluded,
            target_speedup,
        ))
    }
}
