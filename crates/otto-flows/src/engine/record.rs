//! The Record step: before anything changes, an agent writes cases for the
//! behaviour that must not change and runs `ottod cases record` on them in a
//! checkout of the baseline. The daemon keeps the recording with the run and
//! adds the standing replay checks (source `record`), so the recording, not
//! an agent's word, decides whether behaviour is unchanged.

use std::path::{Path, PathBuf};

use chrono::Utc;
use otto_core::cancel_signal::CancelSignal;
use otto_core::{Id, Result};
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

/// Whether the Record step runs beside the scan the run is at.
pub(super) fn beside(snap: &FlowRunSnapshot) -> bool {
    let at = |id: &Id| snap.steps.iter().position(|s| &s.id == id);
    (snap.run.current_step_id.as_ref().and_then(at))
        .and_then(|scan| snap.steps.get(scan + 1))
        .is_some_and(|next| {
            next.step_key == RECORD_STEP
                && matches!(next.status, StepStatus::Running | StepStatus::WaitingInput)
        })
}

/// The Record step while it runs beside the scan before it. It reads the
/// request and the code, not what the scan finds, so it need not wait for it.
#[derive(Default)]
pub(super) struct Recorder {
    turn: tokio::task::JoinSet<()>,
    cancel: CancelSignal,
}

impl Recorder {
    /// Start recording when `scan` is a scan with the Record step right after
    /// it. A step that follows a plan waits for the plan it records for.
    pub(super) async fn start_beside(&mut self, scan: &Stage<'_>) -> Result<()> {
        let next = scan.step.step_order + 1;
        if scan.spec.kind != StepKind::Scan
            || scan.spec.key == RECORD_STEP
            || (scan.run.config.steps.get(next)).is_none_or(|s| s.key != RECORD_STEP)
        {
            return Ok(());
        }
        let step = (scan.service.store)
            .change(&scan.run.id, |snap, _| {
                if !scan.live(snap) || snap.run.status != RunStatus::Running {
                    return Ok(None);
                }
                let planned = (snap.steps.iter())
                    .zip(&snap.run.config.steps)
                    .any(|(s, spec)| {
                        spec.kind == StepKind::Plan && s.status == StepStatus::Completed
                    });
                let step = &mut snap.steps[next];
                if planned || matches!(step.status, StepStatus::Completed | StepStatus::Skipped) {
                    return Ok(None);
                }
                step.status = StepStatus::Running;
                step.started_at.get_or_insert_with(Utc::now);
                Ok(Some(step.clone()))
            })
            .await?;
        let Some(step) = step else {
            return Ok(());
        };
        let (service, run) = (scan.service.clone(), scan.run.clone());
        let (repo, cancel) = (scan.repo.clone(), self.cancel.clone());
        let run_cancel = scan.cancel.clone();
        self.turn.spawn(async move {
            let stage = Stage {
                service: &service,
                run: &run,
                step: &step,
                spec: &run.config.steps[next],
                repo: &repo,
                cancel: &cancel,
                deciding: otto_core::keyed_lock::KeyedLocks::new(),
            };
            let recording = Box::pin(stage.record());
            tokio::pin!(recording);
            let recorded = tokio::select! {
                recorded = &mut recording => recorded,
                () = run_cancel.cancelled() => {
                    cancel.cancel();
                    recording.await
                }
            };
            // The step itself tries again after the scan and reports.
            if let Err(error) = recorded {
                tracing::warn!(run_id = %run.id, %error, "recording behaviour beside the scan");
            }
        });
        Ok(())
    }

    pub(super) fn busy(&self) -> bool {
        !self.turn.is_empty()
    }

    pub(super) async fn finished(&mut self) {
        while self.turn.join_next().await.is_some() {}
    }

    pub(super) async fn stop(&mut self) {
        self.cancel.cancel();
        self.finished().await;
    }
}

/// The recorder's folder in its checkout: `cases.jsonl` and `recording/`.
const FOLDER: &str = ".otto-flow-recording";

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
        let prompt = format!(
            "{}\n{}\n{}",
            record_prompt(&ottod, bench),
            match bench && self.knows_settings().await? == Some(true) {
                true =>
                    "Record each hot-path case with the code defaults and, where the program takes the setting, once more with the production value the fact sheet gives.",
                false => "",
            },
            self.prior_summaries().await?
        );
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
            Ok((cases, digest)) => {
                (self.keep(&cwd, &digest).await).map(|listed| (cases, digest, listed))
            }
            Err(why) => Err(why),
        };
        let mut checks = Vec::new();
        let note = match kept {
            Err(why) => format!("No replay check: {why}. The flow goes on without one."),
            Ok((cases, digest, listed)) => {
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
                format!(
                    "Recorded {cases} cases: {listed}. Standing checks every change must pass: {}.",
                    (checks.iter())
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

    /// Whether the original's checkout is gone or its tracked files differ
    /// from the starting tree, so a speedup against it proves nothing.
    pub(super) async fn original_changed(&self) -> bool {
        let Some(stamp) = self.repo.baseline() else {
            return true;
        };
        (self.tracked_changed(&self.original(), &stamp).await).unwrap_or(true)
    }

    /// How many cases the record command the daemon saw recorded and the
    /// digest it printed, or why there is no recording to keep.
    fn recorded(
        &self,
        cwd: &Path,
        commands: &[ObservedCommand],
    ) -> std::result::Result<(u64, String), String> {
        let ottod = self.service.ottod.to_string_lossy();
        let out = cwd.join(FOLDER).join("recording");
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
                "the record command ({} cases record --out {FOLDER}/recording …) was not run",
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

    /// Copy the recorder's folder out of the checkout into run storage when
    /// its manifest is the one the record command printed `digest` for, and
    /// list the cases it replays. Nothing stays kept on failure.
    async fn keep(&self, cwd: &Path, digest: &str) -> std::result::Result<String, String> {
        use sha2::{Digest, Sha256};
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
            let sha: String = (Sha256::digest(&manifest).iter())
                .map(|b| format!("{b:02x}"))
                .collect();
            if sha != digest {
                return Err("the recording changed after the record command ran".into());
            }
            Ok(listed(&manifest))
        }
        .await;
        if kept.is_err() {
            let _ = tokio::fs::remove_dir_all(&target).await;
        }
        kept
    }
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
         1. From the request and the plan below, if there is one, choose the entry points whose behaviour must not change.{timing}\n\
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
